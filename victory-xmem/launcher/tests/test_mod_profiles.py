"""Unit tests for named Mod Profiles (Vanilla preset, save, apply, framework guard, delete)."""

from __future__ import annotations

import json
import tempfile
import unittest
from pathlib import Path

from victory_launcher.core.mod_profiles import (
    apply_mod_profile,
    delete_mod_profile,
    list_mod_profiles,
    save_mod_profile,
)
from victory_launcher.core.mods import load_mods_catalog, scan_installed_mods, scan_local_mods

REPO_ROOT = Path(__file__).resolve().parents[2]


def _install_fake_catalog_mod(repo: Path, mod_id: str, rel_file: str) -> None:
    mods_dir = repo / "local" / "mods"
    target = mods_dir / rel_file
    target.parent.mkdir(parents=True, exist_ok=True)
    target.write_bytes(b"mod-payload")
    man_dir = mods_dir / "manifests"
    man_dir.mkdir(parents=True, exist_ok=True)
    (man_dir / f"{mod_id}.json").write_text(
        json.dumps(
            {
                "id": mod_id,
                "version": "1.0.0",
                "installed_at_utc": "2026-12-14T00:00:00Z",
                "enabled": True,
                "files": [rel_file],
                "install_mode": "files",
            }
        ),
        encoding="utf-8",
    )


class ModProfilesTests(unittest.TestCase):
    def test_save_apply_vanilla_and_restore_profile(self) -> None:
        catalog = load_mods_catalog(REPO_ROOT)
        with tempfile.TemporaryDirectory() as tmp:
            repo = Path(tmp)
            _install_fake_catalog_mod(repo, "vicehook", "ViceHook.dll")
            _install_fake_catalog_mod(repo, "truekeys", "TrueKeys.asi")
            # Also an unmanaged local mod
            (repo / "local" / "mods" / "CustomHUD.asi").write_bytes(b"local")

            installed = scan_installed_mods(repo)
            local = scan_local_mods(repo, installed, catalog)

            # Save current setup as "QOL Setup"
            ok, msg, prof = save_mod_profile(repo, "QOL Setup", installed, local)
            self.assertTrue(ok, msg)
            assert prof is not None
            self.assertEqual(prof.slug, "qol-setup")

            profiles = list_mod_profiles(repo)
            self.assertEqual([p.slug for p in profiles], ["vanilla", "qol-setup"])

            # Switch to built-in Vanilla (All Mods Off)
            ok_v, msg_v = apply_mod_profile(repo, "vanilla", catalog, installed, local)
            self.assertTrue(ok_v, msg_v)
            inst_after_v = scan_installed_mods(repo)
            loc_after_v = scan_local_mods(repo, inst_after_v, catalog)
            self.assertFalse(inst_after_v["vicehook"].enabled)
            self.assertFalse(inst_after_v["truekeys"].enabled)
            self.assertFalse(loc_after_v[0].enabled)
            self.assertTrue((repo / "local" / "mods" / "ViceHook.dll.disabled").is_file())

            # Switch back to QOL Setup -> everything re-enabled cleanly!
            ok_q, msg_q = apply_mod_profile(repo, "qol-setup", catalog, inst_after_v, loc_after_v)
            self.assertTrue(ok_q, msg_q)
            inst_after_q = scan_installed_mods(repo)
            loc_after_q = scan_local_mods(repo, inst_after_q, catalog)
            self.assertTrue(inst_after_q["vicehook"].enabled)
            self.assertTrue(inst_after_q["truekeys"].enabled)
            self.assertTrue(loc_after_q[0].enabled)

            # Cannot delete built-in vanilla, can delete custom
            self.assertFalse(delete_mod_profile(repo, "vanilla")[0])
            self.assertTrue(delete_mod_profile(repo, "qol-setup")[0])


if __name__ == "__main__":
    unittest.main()
