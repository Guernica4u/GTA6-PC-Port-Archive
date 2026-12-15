"""Unit tests for the open-source Mods catalog, dependency/conflict planner, and commands."""

from __future__ import annotations

import json
import tempfile
import unittest
import urllib.parse
from pathlib import Path

from victory_launcher.core.commands import mod_install_command, mod_uninstall_command
from victory_launcher.core.diagnostics import MAX_ISSUE_URL
from victory_launcher.core.mods import (
    MOD_REQUEST_CATEGORIES,
    MOD_REQUEST_FRAMEWORKS,
    MOD_REQUEST_LABEL,
    MOD_REQUEST_TEMPLATE,
    MOD_REQUEST_TESTED_OPTIONS,
    MOD_STATUS_META,
    VALID_MOD_STATUSES,
    InstalledModRecord,
    ModRequest,
    active_frameworks,
    build_mod_request_issue_url,
    filter_mods,
    find_duplicate_catalog_mod,
    format_mod_request_markdown,
    is_valid_mod_id,
    load_mods_catalog,
    normalize_mod_status,
    plan_mod_install,
    plan_mod_uninstall,
    scan_installed_mods,
    validate_mod_request,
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
            self.assertIn(mod.status, VALID_MOD_STATUSES, f"invalid status {mod.status} on {mod.id}")
            if mod.id == "vise":
                self.assertEqual(mod.status, "verified")
                self.assertEqual(mod.status_label, "Verified")
            else:
                self.assertEqual(mod.status, "untested")
                self.assertEqual(mod.status_label, "Untested")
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

        res_verified = filter_mods(self.catalog, installed, query="verified")
        self.assertEqual([m.id for m in res_verified], ["vise"])

        res_untested = filter_mods(self.catalog, installed, query="untested")
        self.assertEqual(len(res_untested), 22)
        self.assertNotIn("vise", {m.id for m in res_untested})

    def test_status_normalization_and_labels(self) -> None:
        self.assertEqual(VALID_MOD_STATUSES, ("verified", "tested", "untested"))
        self.assertEqual(normalize_mod_status("verified"), "verified")
        self.assertEqual(normalize_mod_status("TESTED"), "tested")
        self.assertEqual(normalize_mod_status("untested"), "untested")
        self.assertEqual(normalize_mod_status(""), "untested")
        self.assertEqual(normalize_mod_status("bogus"), "untested")
        self.assertEqual(normalize_mod_status(None), "untested")
        for key in VALID_MOD_STATUSES:
            label, desc = MOD_STATUS_META[key]
            self.assertTrue(label)
            self.assertTrue(desc)

    def test_mod_request_validation_duplicate_detection_and_issue_url(self) -> None:
        # Missing fields & invalid URL are caught cleanly.
        bad = ModRequest(
            name="",
            repo_url="not-a-url",
            category=MOD_REQUEST_CATEGORIES[2],
            framework=MOD_REQUEST_FRAMEWORKS[0],
            tested_status=MOD_REQUEST_TESTED_OPTIONS[0],
            summary="",
        )
        issues = validate_mod_request(bad, self.catalog)
        self.assertEqual(len(issues), 3)

        # Duplicate detection catches normalized repo URLs (case, trailing slash, .git) and names.
        dup_url = find_duplicate_catalog_mod(
            "Some Alias",
            "https://GITHUB.com/letilav0/VISE.git/",
            self.catalog,
        )
        self.assertIsNotNone(dup_url)
        assert dup_url is not None
        self.assertEqual(dup_url.id, "vise")

        dup_req = ModRequest(
            name="VISE (VI Script Extender)",
            repo_url="https://github.com/example/other",
            category=MOD_REQUEST_CATEGORIES[0],
            framework=MOD_REQUEST_FRAMEWORKS[0],
            tested_status=MOD_REQUEST_TESTED_OPTIONS[0],
            summary="Duplicate check",
        )
        self.assertTrue(any("already in the Community Mods catalog" in m for m in validate_mod_request(dup_req, self.catalog)))

        # Valid request builds a bounded GitHub Issue Form prefill URL and Markdown body.
        good = ModRequest(
            name="Vice Traffic Manager",
            repo_url="https://github.com/example/vice-traffic-manager",
            category=MOD_REQUEST_CATEGORIES[3],
            framework=MOD_REQUEST_FRAMEWORKS[1],
            tested_status=MOD_REQUEST_TESTED_OPTIONS[1],
            summary="Dynamic rush-hour traffic density and custom spawn presets (F6 menu).",
            notes="Tested on RX 7900 XT, Bazzite, VISE v0.5.2.",
            launcher_version="v0.3.4",
        )
        self.assertEqual(validate_mod_request(good, self.catalog), [])

        url = build_mod_request_issue_url(good)
        self.assertLessEqual(len(url), MAX_ISSUE_URL)
        parsed = urllib.parse.urlparse(url)
        qs = urllib.parse.parse_qs(parsed.query)
        self.assertEqual(qs["template"], [MOD_REQUEST_TEMPLATE])
        self.assertEqual(qs["labels"], [MOD_REQUEST_LABEL])
        self.assertEqual(qs["title"], ["Mod request: Vice Traffic Manager"])
        self.assertEqual(qs["mod_name"], ["Vice Traffic Manager"])
        self.assertEqual(qs["repo_url"], ["https://github.com/example/vice-traffic-manager"])
        self.assertEqual(qs["category"], [MOD_REQUEST_CATEGORIES[3]])
        self.assertEqual(qs["framework"], [MOD_REQUEST_FRAMEWORKS[1]])
        self.assertEqual(qs["tested_status"], [MOD_REQUEST_TESTED_OPTIONS[1]])
        self.assertIn("Submitted via Xmemlauncher v0.3.4.", qs["notes"][0])

        # Very long inputs stay cleanly under GitHub's URL limit.
        huge = ModRequest(
            name="Huge Mod",
            repo_url="https://github.com/example/huge-mod",
            category=MOD_REQUEST_CATEGORIES[2],
            framework=MOD_REQUEST_FRAMEWORKS[0],
            tested_status=MOD_REQUEST_TESTED_OPTIONS[0],
            summary="A" * 5000,
            notes="B" * 5000,
        )
        self.assertLessEqual(len(build_mod_request_issue_url(huge)), MAX_ISSUE_URL)

        md = format_mod_request_markdown(good)
        self.assertIn("## Mod Request: Vice Traffic Manager", md)
        self.assertIn("https://github.com/example/vice-traffic-manager", md)
        self.assertIn("Tested — works cleanly", md)
        self.assertIn("v0.3.4", md)

    def test_github_issue_template_matches_launcher_mod_request_options(self) -> None:
        tpl_path = REPO_ROOT / ".github" / "ISSUE_TEMPLATE" / MOD_REQUEST_TEMPLATE
        self.assertTrue(tpl_path.is_file(), f"missing {tpl_path}")
        text = tpl_path.read_text(encoding="utf-8")
        for field_id in ("id: mod_name", "id: repo_url", "id: category", "id: framework", "id: tested_status", "id: summary", "id: notes"):
            self.assertIn(field_id, text)
        for opt in (*MOD_REQUEST_CATEGORIES, *MOD_REQUEST_FRAMEWORKS, *MOD_REQUEST_TESTED_OPTIONS):
            self.assertIn(f"- {opt}", text)
        cfg_path = REPO_ROOT / ".github" / "ISSUE_TEMPLATE" / "config.yml"
        self.assertTrue(cfg_path.is_file())
        self.assertIn("blank_issues_enabled: true", cfg_path.read_text(encoding="utf-8"))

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
