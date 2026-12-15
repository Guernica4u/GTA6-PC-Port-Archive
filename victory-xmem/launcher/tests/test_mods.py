"""Unit tests for the open-source Mods catalog, dependency/conflict planner, and commands."""

from __future__ import annotations

import json
import tempfile
import unittest
from pathlib import Path

from victory_launcher.core.commands import mod_install_command, mod_uninstall_command
from victory_launcher.core.mods import (
    InstalledModRecord,
    active_frameworks,
    filter_mods,
    is_valid_mod_id,
    load_mods_catalog,
    plan_mod_install,
    plan_mod_uninstall,
    scan_installed_mods,
)

REPO_ROOT = Path(__file__).resolve().parents[2]


class ModsCoreTests(unittest.TestCase):
    def setUp(self) -> None:
        self.catalog = load_mods_catalog(REPO_ROOT)

    def test_catalog_contains_all_23_mods_and_matches_bundled_copy(self) -> None:
        repo_cat = REPO_ROOT / "config" / "mods-catalog.json"
        bundled_cat = REPO_ROOT / "launcher" / "victory_launcher" / "core" / "mods_catalog.json"
        self.assertEqual(repo_cat.read_bytes(), bundled_cat.read_bytes())

        self.assertEqual(len(self.catalog.mods), 23)
        self.assertEqual(len(self.catalog.categories), 4)
        cat_ids = {c.id for c in self.catalog.categories}
        for mod in self.catalog.mods:
            self.assertTrue(is_valid_mod_id(mod.id), f"invalid mod id: {mod.id}")
            self.assertIn(mod.category, cat_ids)
            self.assertTrue(mod.name)
            self.assertTrue(mod.summary)
            self.assertTrue(mod.description)
            self.assertTrue(mod.repo_url.startswith("https://"))
            for dep in mod.dependencies:
                self.assertIsNotNone(self.catalog.mod_by_id(dep), f"unknown dep {dep} on {mod.id}")
            for conf in mod.conflicts:
                self.assertIsNotNone(self.catalog.mod_by_id(conf), f"unknown conflict {conf} on {mod.id}")

    def test_dependency_plan_requires_vise_and_detects_transitive_framework_conflict(self) -> None:
        # Without VISE: Lightbar needs VISE.
        plan = plan_mod_install("lightbar", self.catalog, {})
        self.assertEqual([d.id for d in plan.missing_dependencies], ["vise"])
        self.assertEqual(plan.conflicts, ())
        self.assertTrue(plan.needs_confirmation)

        # With Kerosene installed: installing Lightbar pulls in VISE, which conflicts with Kerosene!
        installed = {"kerosene": InstalledModRecord(id="kerosene", version="v0.12.0-alpha")}
        plan2 = plan_mod_install("lightbar", self.catalog, installed)
        self.assertEqual([d.id for d in plan2.missing_dependencies], ["vise"])
        self.assertEqual([c.id for c in plan2.conflicts], ["kerosene"])

    def test_kerosene_satisfies_vicehook_dependency(self) -> None:
        installed = {"kerosene": InstalledModRecord(id="kerosene", version="v0.12.0-alpha")}
        plan = plan_mod_install("home-sweet-home", self.catalog, installed)
        self.assertEqual(plan.missing_dependencies, ())
        self.assertEqual(plan.conflicts, ())
        self.assertFalse(plan.needs_confirmation)

        # Heavy Weight specifically requires Kerosene, not standalone ViceHook.
        vh_only = {"vicehook": InstalledModRecord(id="vicehook", version="v0.9.1")}
        hw_plan = plan_mod_install("heavy-weight", self.catalog, vh_only)
        self.assertEqual([d.id for d in hw_plan.missing_dependencies], ["kerosene"])
        self.assertEqual([c.id for c in hw_plan.conflicts], ["vicehook"])

    def test_protagonist_mods_conflict_mutually(self) -> None:
        installed = {"protagonist-swap": InstalledModRecord(id="protagonist-swap", version="alpha-2.2")}
        for other in ("vicki-mod", "mandy-love"):
            plan = plan_mod_install(other, self.catalog, installed)
            self.assertEqual([c.id for c in plan.conflicts], ["protagonist-swap"])

    def test_truekeys_blocks_without_valid_game_dir(self) -> None:
        blocked = plan_mod_install("truekeys", self.catalog, {}, game_dir_valid=False)
        self.assertTrue(blocked.has_blockers)
        ready = plan_mod_install("truekeys", self.catalog, {}, game_dir_valid=True)
        self.assertFalse(ready.has_blockers)

    def test_uninstall_plan_reports_dependent_mods(self) -> None:
        installed = {
            "vise": InstalledModRecord(id="vise", version="v0.5.2"),
            "lightbar": InstalledModRecord(id="lightbar", version="v1.1.0"),
            "vicenet": InstalledModRecord(id="vicenet", version="2.1.20"),
            "drivelab": InstalledModRecord(id="drivelab", version="v0.5.1"),
        }
        plan = plan_mod_uninstall("vise", self.catalog, installed)
        self.assertTrue(plan.is_installed)
        self.assertEqual({d.id for d in plan.dependents}, {"lightbar", "vicenet"})

        plan_dl = plan_mod_uninstall("drivelab", self.catalog, installed)
        self.assertEqual(plan_dl.dependents, ())

    def test_scan_installed_mods_reads_manifests_and_manual_frameworks(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            repo = Path(td)
            mdir = repo / "local" / "mods" / "manifests"
            mdir.mkdir(parents=True)
            (mdir / "drivelab.json").write_text(
                json.dumps(
                    {
                        "id": "drivelab",
                        "version": "v0.5.1",
                        "installed_at_utc": "2026-12-14T12:00:00Z",
                        "files": ["DriveLab.dll"],
                    }
                ),
                encoding="utf-8",
            )
            # Simulate manually dropped VISE outside manifests.
            vise_dir = repo / "local" / "mods" / "vise"
            vise_dir.mkdir(parents=True)
            (vise_dir / "vise_core.dll").write_bytes(b"CORE")

            found = scan_installed_mods(repo)
            self.assertIn("drivelab", found)
            self.assertEqual(found["drivelab"].version, "v0.5.1")
            self.assertEqual(found["drivelab"].file_count, 1)
            self.assertFalse(found["drivelab"].manual)

            self.assertIn("vise", found)
            self.assertTrue(found["vise"].manual)
            fws = active_frameworks(self.catalog, found)
            self.assertEqual([f.id for f in fws], ["vise"])

    def test_filter_mods_by_query_category_and_installed(self) -> None:
        installed = {"vise": InstalledModRecord(id="vise", version="v0.5.2")}
        res_q = filter_mods(self.catalog, installed, query="spotify")
        self.assertEqual([m.id for m in res_q], ["gta6-custom-radio", "spotify-radio"])

        res_unique = filter_mods(self.catalog, installed, query="betaflight")
        self.assertEqual([m.id for m in res_unique], ["larpfpv"])

        res_cat = filter_mods(self.catalog, installed, category="frameworks")
        self.assertEqual({m.id for m in res_cat}, {"vise", "kerosene", "vicehook"})

        res_inst = filter_mods(self.catalog, installed, installed_only=True)
        self.assertEqual([m.id for m in res_inst], ["vise"])

    def test_mod_commands_validate_ids_and_build_safe_argv(self) -> None:
        repo = Path("/tmp/repo")
        cmd = mod_install_command(
            repo,
            "lightbar",
            with_deps=True,
            replace_conflicts=True,
            game_dir="/games/gta6",
        )
        self.assertEqual(
            cmd.argv,
            ("bash", "/tmp/repo/tools/mod-install.sh", "lightbar", "--with-deps", "--replace-conflicts"),
        )
        self.assertEqual(cmd.env, {"GAME": "/games/gta6"})

        ucmd = mod_uninstall_command(repo, "vise", force=True)
        self.assertEqual(
            ucmd.argv,
            ("bash", "/tmp/repo/tools/mod-uninstall.sh", "vise", "--force"),
        )

        with self.assertRaises(ValueError):
            mod_install_command(repo, "../evil")
        with self.assertRaises(ValueError):
            mod_uninstall_command(repo, "bad;rm -rf /")


if __name__ == "__main__":
    unittest.main()
