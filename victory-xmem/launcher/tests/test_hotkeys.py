"""Unit tests for dynamic hotkey normalization, scanning, conflict detection, and editing."""

from __future__ import annotations

import json
import shutil
import tempfile
import unittest
from pathlib import Path

from victory_launcher.core.hotkeys import (
    KeyCombo,
    apply_hotkey_edit,
    format_allowed_keys_summary,
    format_key_for_target,
    key_combo_from_gdk,
    parse_key_spec,
    rebind_json_key,
    rebind_kv_file_key,
    scan_hotkeys,
    suggest_free_keys,
    supports_value_format,
)
from victory_launcher.core.launcher_config import LauncherConfig
from victory_launcher.core.mods import InstalledModRecord, load_mods_catalog
from victory_launcher.core.run_conf import RunConfDocument

REPO_ROOT = Path(__file__).resolve().parents[2]


def _make_temp_repo(tmp: Path, *, run_conf: str = "") -> Path:
    repo = tmp / "repo"
    (repo / "config").mkdir(parents=True)
    (repo / "local" / "mods").mkdir(parents=True)
    shutil.copyfile(REPO_ROOT / "run.conf.default", repo / "run.conf.default")
    shutil.copyfile(REPO_ROOT / "config" / "native-keys.default.txt", repo / "config" / "native-keys.default.txt")
    shutil.copyfile(REPO_ROOT / "config" / "mods-catalog.json", repo / "config" / "mods-catalog.json")
    (repo / "run.conf").write_text(run_conf, encoding="utf-8")
    return repo


class KeyNormalizationTests(unittest.TestCase):
    def test_parse_names_vk_hex_and_chords(self) -> None:
        self.assertEqual(parse_key_spec("F4"), KeyCombo((), "F4"))
        self.assertEqual(parse_key_spec("VK_F4"), KeyCombo((), "F4"))
        self.assertEqual(parse_key_spec("0x73"), KeyCombo((), "F4"))
        self.assertEqual(parse_key_spec(115), KeyCombo((), "F4"))
        self.assertEqual(parse_key_spec("45", numeric_vk=True), KeyCombo((), "Insert"))
        self.assertEqual(parse_key_spec("0x2D"), KeyCombo((), "Insert"))
        self.assertEqual(parse_key_spec("PGUP"), KeyCombo((), "PageUp"))
        self.assertEqual(parse_key_spec("PGDN"), KeyCombo((), "PageDown"))
        self.assertEqual(parse_key_spec("="), KeyCombo((), "Equals"))
        self.assertEqual(parse_key_spec("-"), KeyCombo((), "Minus"))
        self.assertEqual(parse_key_spec("`"), KeyCombo((), "Backquote"))
        self.assertEqual(parse_key_spec("shift+ctrl+f8"), KeyCombo(("Ctrl", "Shift"), "F8"))
        self.assertEqual(parse_key_spec("Alt+Control+F11"), KeyCombo(("Ctrl", "Alt"), "F11"))

    def test_unbound_tokens_return_none(self) -> None:
        for raw in ("", "0", "0x0", "none", "OFF", "disabled", 0, None, False):
            self.assertIsNone(parse_key_spec(raw, numeric_vk=True))

    def test_gdk_keyval_conversion(self) -> None:
        self.assertEqual(key_combo_from_gdk("F11"), KeyCombo((), "F11"))
        self.assertEqual(key_combo_from_gdk("Prior"), KeyCombo((), "PageUp"))
        self.assertEqual(key_combo_from_gdk("grave"), KeyCombo((), "Backquote"))
        self.assertEqual(key_combo_from_gdk("F8", ["Shift", "Ctrl"]), KeyCombo(("Ctrl", "Shift"), "F8"))
        self.assertIsNone(key_combo_from_gdk("Control_L", ["Ctrl"]))
        self.assertIsNone(key_combo_from_gdk("Shift_R", ["Shift"]))

    def test_target_formatting_and_compatibility(self) -> None:
        ins = parse_key_spec("Insert")
        assert ins is not None
        self.assertEqual(format_key_for_target(ins, "vk_int"), "45")
        self.assertEqual(format_key_for_target(ins, "vk_hex"), "0x2D")
        self.assertEqual(format_key_for_target(ins, "radio_ini"), "INSERT")
        self.assertEqual(format_key_for_target(ins, "native_keys"), "Insert")
        self.assertEqual(format_key_for_target(None, "vk_int"), "0")
        self.assertEqual(format_key_for_target(None, "radio_ini"), "")

        eq = parse_key_spec("Equals")
        assert eq is not None
        self.assertEqual(format_key_for_target(eq, "radio_ini"), "=")

        chord = parse_key_spec("Ctrl+Shift+F8")
        assert chord is not None
        self.assertFalse(supports_value_format(chord, "vk_int"))
        self.assertFalse(supports_value_format(chord, "native_keys"))
        self.assertFalse(supports_value_format(chord, "radio_ini"))
        self.assertTrue(supports_value_format(chord, "key_name"))

        pause = parse_key_spec("Pause")
        assert pause is not None
        self.assertFalse(supports_value_format(pause, "native_keys"))
        self.assertTrue(supports_value_format(pause, "radio_ini"))
        self.assertTrue(supports_value_format(pause, "vk_int"))


class CatalogHotkeysValidationTests(unittest.TestCase):
    def test_all_catalog_hotkey_defaults_parse_cleanly(self) -> None:
        catalog = load_mods_catalog(REPO_ROOT)
        with_hotkeys = [m for m in catalog.mods if m.hotkeys]
        self.assertGreaterEqual(len(with_hotkeys), 10)
        for mod in with_hotkeys:
            for spec in mod.hotkeys:
                self.assertTrue(spec.action, f"Missing action on {mod.id}")
                self.assertIn(spec.context, ("global", "menu", "modal"))
                if spec.default_key:
                    combo = parse_key_spec(spec.default_key)
                    self.assertIsNotNone(combo, f"Invalid default_key {spec.default_key!r} on {mod.id}")


class DynamicScanAndConflictTests(unittest.TestCase):
    def test_default_victory_and_native_no_conflicts(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            repo = _make_temp_repo(Path(td))
            doc = RunConfDocument.load(repo)
            catalog = load_mods_catalog(repo)
            report = scan_hotkeys(repo, doc, catalog, {})

            self.assertEqual(report.hard_conflict_count, 0)
            self.assertEqual(report.overlap_count, 0)
            self.assertEqual(report.yielded_count, 0)
            self.assertFalse(report.native_keys_is_custom)
            ids = {b.id for b in report.bindings}
            self.assertIn("victory:menu", ids)
            self.assertIn("victory:panel", ids)
            self.assertIn("victory:auto_center", ids)
            self.assertNotIn("victory:fallback_driving", ids)
            self.assertIn("native:F9", ids)
            self.assertIn("native:F10", ids)

    def test_victory_auto_yield_detection(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            repo = _make_temp_repo(
                Path(td),
                run_conf="VICTORY_FREE_CAM=live\nVICTORY_RV_CHEATS=1\nVICTORY_MOD_MENU=1\n",
            )
            doc = RunConfDocument.load(repo)
            catalog = load_mods_catalog(repo)
            report = scan_hotkeys(repo, doc, catalog, {})

            # F8 (auto_center -> rv_cheats) and F9 (native F9 -> free_cam) are auto-yielded;
            # F10 still collides with Native PC Drop Ammo while ReVictory Fly yields to Mod Menu.
            by_key = {c.key.canonical: c for c in report.conflicts}
            self.assertEqual(by_key["F8"].severity, "yielded")
            self.assertEqual(by_key["F9"].severity, "yielded")
            self.assertEqual(by_key["F10"].severity, "conflict")
            self.assertEqual(report.hard_conflict_count, 1)
            # F4 ReVictory Undress active unless VICTORY_RV_UNDRESS=0
            self.assertTrue(any(b.id == "victory:rv_undress" for b in report.bindings))

            # With Native PC input disabled, F10 (rv_fly -> mod_menu) yields cleanly with 0 hard conflicts.
            doc.save_changes({"VICTORY_NATIVE_INPUT": "0"})
            report_fallback = scan_hotkeys(repo, doc, catalog, {})
            by_key_fb = {c.key.canonical: c for c in report_fallback.conflicts}
            self.assertEqual(report_fallback.hard_conflict_count, 0)
            self.assertEqual(by_key_fb["F10"].severity, "yielded")

    def test_mod_hard_conflicts_and_context_overlaps(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            repo = _make_temp_repo(Path(td))
            doc = RunConfDocument.load(repo)
            catalog = load_mods_catalog(repo)
            installed = {
                "vise": InstalledModRecord(id="vise", version="0.6.0"),
                "larpfpv": InstalledModRecord(id="larpfpv", version="1.0"),
                "kerosene": InstalledModRecord(id="kerosene", version="1.0"),
                "gps-hud": InstalledModRecord(id="gps-hud", version="1.0"),
                "drivelab": InstalledModRecord(id="drivelab", version="1.0"),
            }
            # Simulate VISE settings file where user set toggle_vk to F4 (115) -> collides with LarpFPV F4!
            vise_cfg = repo / "local" / "mods" / "vise" / "plugins" / "vise-menu-settings.json"
            vise_cfg.parent.mkdir(parents=True, exist_ok=True)
            vise_cfg.write_text(
                json.dumps(
                    {
                        "ui": {"toggle_vk": 115},
                        "tuning": {"noclip_hotkey_vk": 0, "freecam_hotkey_vk": 0},
                    },
                    indent=2,
                ),
                encoding="utf-8",
            )

            report = scan_hotkeys(repo, doc, catalog, installed)
            by_key = {c.key.canonical: c for c in report.conflicts}
            # F1: VIctory Settings Menu vs LarpFPV camera -> hard conflict
            self.assertEqual(by_key["F1"].severity, "conflict")
            # F4: VISE Menu (from json!) vs LarpFPV Menu -> hard conflict
            self.assertEqual(by_key["F4"].severity, "conflict")
            # F7: Kerosene vs GPS HUD -> hard conflict
            self.assertEqual(by_key["F7"].severity, "conflict")
            # Delete: Native PC menu-only Delete vs DriveLab global Delete -> softer context overlap
            self.assertEqual(by_key["Delete"].severity, "overlap")

            # F4 conflict suggestion for VISE Menu must recommend an allowed key (Insert/F5), never F11.
            self.assertNotIn("F11", by_key["F4"].suggestion)

            # VISE Menu enforces its 4-key allowlist (Insert, F4, F5, Home) and cannot be unbound.
            vise_binding = next(b for b in report.bindings if b.id == "mod:vise:ui.toggle_vk")
            self.assertTrue(vise_binding.can_rebind)
            with self.assertRaises(ValueError):
                apply_hotkey_edit(repo, doc, vise_binding, parse_key_spec("F7"))
            with self.assertRaises(ValueError):
                apply_hotkey_edit(repo, doc, vise_binding, None)

            # Rebind VISE Menu to F5 (allowed) -> resolves F4 conflict cleanly!
            msg = apply_hotkey_edit(repo, doc, vise_binding, parse_key_spec("F5"))
            self.assertIn("F5", msg)
            saved_json = json.loads(vise_cfg.read_text(encoding="utf-8"))
            self.assertEqual(saved_json["ui"]["toggle_vk"], 116)

            report_after = scan_hotkeys(repo, doc, catalog, installed)
            by_key_after = {c.key.canonical: c for c in report_after.conflicts}
            self.assertNotIn("F4", by_key_after)

    def test_unsupported_value_on_disk_is_flagged(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            repo = _make_temp_repo(Path(td))
            doc = RunConfDocument.load(repo)
            catalog = load_mods_catalog(repo)
            installed = {"vise": InstalledModRecord(id="vise", version="0.6.0")}
            vise_cfg = repo / "local" / "mods" / "vise" / "plugins" / "vise-menu-settings.json"
            vise_cfg.parent.mkdir(parents=True, exist_ok=True)
            vise_cfg.write_text(
                json.dumps({"ui": {"toggle_vk": 118}, "tuning": {"noclip_hotkey_vk": 45}}, indent=2),
                encoding="utf-8",
            )

            report = scan_hotkeys(repo, doc, catalog, installed)
            self.assertEqual(report.unsupported_count, 2)
            toggle = next(b for b in report.bindings if b.id == "mod:vise:ui.toggle_vk")
            noclip = next(b for b in report.bindings if b.id == "mod:vise:tuning.noclip_hotkey_vk")
            self.assertIn("resets to Insert", toggle.unsupported_note)
            self.assertIn("Insert, F4, F5, Home", toggle.unsupported_note)
            self.assertIn("resets to Off", noclip.unsupported_note)
            self.assertIn("F5–F12", noclip.unsupported_note)

            self.assertEqual(
                format_allowed_keys_summary(("Insert", "F4", "F5", "Home")),
                "Insert, F4, F5, Home",
            )
            self.assertEqual(
                format_allowed_keys_summary(
                    tuple([*(f"F{n}" for n in range(5, 13)), *(f"Numpad{n}" for n in range(10))])
                ),
                "F5–F12, Num 0–Num 9",
            )

    def test_ignore_single_ignore_all_restore_and_new_participant_realerts(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            repo = _make_temp_repo(Path(td))
            doc = RunConfDocument.load(repo)
            catalog = load_mods_catalog(repo)
            installed = {
                "kerosene": InstalledModRecord(id="kerosene", version="1.0"),
                "gps-hud": InstalledModRecord(id="gps-hud", version="1.0"),
                "larpfpv": InstalledModRecord(id="larpfpv", version="1.0"),
            }
            report = scan_hotkeys(repo, doc, catalog, installed)
            self.assertEqual(report.hard_conflict_count, 2)  # F1 (VIctory/LarpFPV), F7 (Kerosene/GPS HUD)
            self.assertEqual(report.ignored_count, 0)

            f7_conflict = next(c for c in report.conflicts if c.key.canonical == "F7")
            # Ignore F7 only
            report_one = scan_hotkeys(
                repo, doc, catalog, installed, ignored_conflicts=[f7_conflict.fingerprint]
            )
            self.assertEqual(report_one.hard_conflict_count, 1)
            self.assertEqual(report_one.ignored_count, 1)
            self.assertIsNone(report_one.conflict_for_key(f7_conflict.key))
            self.assertEqual(report_one.ignored_conflicts[0].fingerprint, f7_conflict.fingerprint)

            # Ignore all currently active conflicts -> 0 active, 2 ignored
            all_fps = report.ignorable_fingerprints
            report_all = scan_hotkeys(repo, doc, catalog, installed, ignored_conflicts=all_fps)
            self.assertEqual(report_all.hard_conflict_count, 0)
            self.assertEqual(report_all.ignored_count, 2)

            # If a 3rd mod later collides on F7, its fingerprint changes and it resurfaces!
            extra_ini = repo / "local" / "mods" / "third_mod.ini"
            extra_ini.write_text("menu_hotkey = F7\n", encoding="utf-8")
            report_third = scan_hotkeys(repo, doc, catalog, installed, ignored_conflicts=all_fps)
            self.assertEqual(report_third.hard_conflict_count, 1)
            self.assertEqual(report_third.conflicts[0].key.canonical, "F7")

            # LauncherConfig persists ignored_hotkey_conflicts cleanly
            cfg_path = Path(td) / "launcher.json"
            cfg = LauncherConfig(
                repo_path=str(repo),
                ignored_hotkey_conflicts=[f7_conflict.fingerprint, f7_conflict.fingerprint, "B|x"],
            )
            cfg.save(cfg_path)
            loaded = LauncherConfig.load(cfg_path)
            self.assertEqual(loaded.ignored_hotkey_conflicts, sorted({f7_conflict.fingerprint, "B|x"}))

    def test_dynamic_discovery_of_unknown_mod_configs_ignores_non_hotkeys(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            repo = _make_temp_repo(Path(td))
            custom_ini = repo / "local" / "mods" / "my_custom_mod.ini"
            custom_ini.write_text(
                "[Settings]\n"
                "api_key = F4\n"
                "pad_toggle = LB+B\n"
                "menu_hotkey = 0x73 ; opens custom menu\n",
                encoding="utf-8",
            )
            doc = RunConfDocument.load(repo)
            catalog = load_mods_catalog(repo)
            report = scan_hotkeys(repo, doc, catalog, {})

            discovered = [b for b in report.bindings if b.source_kind == "discovered"]
            self.assertEqual(len(discovered), 1)
            self.assertEqual(discovered[0].key, KeyCombo((), "F4"))
            self.assertEqual(discovered[0].edit_target.value_format, "vk_hex")  # type: ignore[union-attr]

            apply_hotkey_edit(repo, doc, discovered[0], parse_key_spec("F12"))
            updated_text = custom_ini.read_text(encoding="utf-8")
            self.assertIn("menu_hotkey = 0x7B ; opens custom menu", updated_text)
            self.assertIn("api_key = F4", updated_text)

    def test_rebind_ini_preserves_crlf_and_radio_format(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            ini = Path(td) / "radio.ini"
            ini.write_bytes(b"; comment\r\nkey_vol_up==\r\nkey_prev_track=HOME\r\n")
            rebind_kv_file_key(ini, "key_vol_up", parse_key_spec("F11"), "radio_ini")
            raw = ini.read_bytes()
            self.assertIn(b"\r\n", raw)
            self.assertIn(b"key_vol_up=F11\r\n", raw)
            self.assertIn(b"; comment\r\n", raw)

            # Unbinding sets empty RHS cleanly
            rebind_kv_file_key(ini, "key_prev_track", None, "radio_ini")
            self.assertIn(b"key_prev_track=\r\n", ini.read_bytes())

    def test_rebind_toml_preserves_quotes(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            toml = Path(td) / "larp_fpv.toml"
            toml.write_text('[hotkeys]\nmenu_key = "F4" # menu\n', encoding="utf-8")
            rebind_kv_file_key(toml, "menu_key", parse_key_spec("F11"), "key_name")
            self.assertEqual(
                toml.read_text(encoding="utf-8"),
                '[hotkeys]\nmenu_key = "F11" # menu\n',
            )

    def test_rebind_native_keys_creates_custom_override_and_updates_run_conf(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            repo = _make_temp_repo(Path(td))
            doc = RunConfDocument.load(repo)
            catalog = load_mods_catalog(repo)
            report = scan_hotkeys(repo, doc, catalog, {})
            f9_binding = next(b for b in report.bindings if b.id == "native:F9")

            # Rebind F9 -> F11
            msg = apply_hotkey_edit(repo, doc, f9_binding, parse_key_spec("F11"))
            self.assertIn("F11", msg)
            custom_path = repo / "local" / "native-keys.txt"
            self.assertTrue(custom_path.is_file())
            self.assertIn("F11 = INPUT_DROP_WEAPON", custom_path.read_text(encoding="utf-8"))

            reloaded_doc = RunConfDocument.load(repo)
            self.assertEqual(reloaded_doc.explicit.get("VICTORY_NATIVE_KEYS"), "local/native-keys.txt")

            # Refuses overwriting an already-bound native key (F10)
            report2 = scan_hotkeys(repo, reloaded_doc, catalog, {})
            self.assertTrue(report2.native_keys_is_custom)
            f11_binding = next(b for b in report2.bindings if b.id == "native:F11")
            with self.assertRaises(ValueError):
                apply_hotkey_edit(repo, reloaded_doc, f11_binding, parse_key_spec("F10"))

            # Unbind comments out the line cleanly
            apply_hotkey_edit(repo, reloaded_doc, f11_binding, None)
            self.assertIn("# F11 = INPUT_DROP_WEAPON", custom_path.read_text(encoding="utf-8"))

    def test_suggest_free_keys_avoids_used_and_incompatible(self) -> None:
        used = {"F11", "F12", "F7"}
        native_sugs = suggest_free_keys(used, value_format="native_keys", limit=8)
        for combo in native_sugs:
            self.assertNotIn(combo.canonical, used)
            self.assertTrue(supports_value_format(combo, "native_keys"))
        self.assertNotIn("Pause", [c.canonical for c in native_sugs])

    def test_rebind_json_key_writes_int_vk(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            path = Path(td) / "settings.json"
            path.write_text('{"ui": {"toggle_vk": 45}}\n', encoding="utf-8")
            rebind_json_key(path, "ui.toggle_vk", parse_key_spec("F12"), "vk_int")
            self.assertEqual(json.loads(path.read_text(encoding="utf-8"))["ui"]["toggle_vk"], 123)
            rebind_json_key(path, "ui.toggle_vk", None, "vk_int")
            self.assertEqual(json.loads(path.read_text(encoding="utf-8"))["ui"]["toggle_vk"], 0)


if __name__ == "__main__":
    unittest.main()
