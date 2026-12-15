"""Unit tests for the open-source Mods catalog, dependency/conflict planner, and commands."""

from __future__ import annotations

import json
import struct
import tempfile
import unittest
import urllib.parse
from pathlib import Path

from victory_launcher.core.benchmark import BenchmarkConfig, build_benchmark_command
from victory_launcher.core.commands import mod_install_command, mod_uninstall_command
from victory_launcher.core.diagnostics import MAX_ISSUE_URL, collect_report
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
    check_mod_updates,
    delete_local_mod,
    filter_mods,
    find_duplicate_catalog_mod,
    format_mod_request_markdown,
    format_mods_for_diagnostics,
    import_local_mod,
    inspect_pe_bytes,
    is_valid_mod_id,
    load_mods_catalog,
    normalize_mod_status,
    plan_mod_enable,
    plan_mod_install,
    plan_mod_uninstall,
    scan_installed_mods,
    scan_local_mods,
    set_local_mod_enabled,
    set_mod_enabled,
    validate_mod_request,
)


def _make_synthetic_pe(
    *,
    machine: int = 0x8664,
    magic: int = 0x20B,
    imports: tuple[str, ...] = (),
    exports: tuple[str, ...] = (),
) -> bytes:
    """Build a minimal valid PE32+ image with optional import DLLs and export symbol names."""
    e_lfanew = 0x80
    opt_size = 240 if magic == 0x20B else 224
    sec_rva = 0x1000
    sec_raw = 0x400

    # Assemble .rdata section payload starting at file offset `sec_raw` (RVA `sec_rva`)
    rdata = bytearray()
    exp_rva = exp_size = 0
    if exports:
        exp_rva = sec_rva + len(rdata)
        # 40-byte IMAGE_EXPORT_DIRECTORY + name RVA table + NUL strings
        names_table_rva = exp_rva + 40
        str_cursor = names_table_rva + 4 * len(exports)
        name_rvas: list[int] = []
        str_blob = bytearray()
        for sym in exports:
            name_rvas.append(str_cursor + len(str_blob))
            str_blob.extend(sym.encode("ascii") + b"\x00")
        hdr = bytearray(40)
        struct.pack_into("<I", hdr, 24, len(exports))
        struct.pack_into("<I", hdr, 32, names_table_rva)
        rdata.extend(hdr)
        for nr in name_rvas:
            rdata.extend(struct.pack("<I", nr))
        rdata.extend(str_blob)
        exp_size = len(rdata) - (exp_rva - sec_rva)
        while len(rdata) % 4:
            rdata.append(0)

    imp_rva = imp_size = 0
    if imports:
        imp_rva = sec_rva + len(rdata)
        table_len = 20 * (len(imports) + 1)
        str_cursor = imp_rva + table_len
        str_blob = bytearray()
        descs = bytearray()
        for dll in imports:
            dll_rva = str_cursor + len(str_blob)
            str_blob.extend(dll.encode("ascii") + b"\x00")
            descs.extend(struct.pack("<IIIII", 0, 0, 0, dll_rva, 1))
        descs.extend(b"\x00" * 20)
        rdata.extend(descs)
        rdata.extend(str_blob)
        imp_size = len(rdata) - (imp_rva - sec_rva)

    buf = bytearray(sec_raw + max(len(rdata), 64))
    buf[0:2] = b"MZ"
    struct.pack_into("<I", buf, 0x3C, e_lfanew)
    buf[e_lfanew : e_lfanew + 4] = b"PE\x00\x00"
    struct.pack_into("<HHIIIHH", buf, e_lfanew + 4, machine, 1, 0, 0, 0, opt_size, 0x2022)
    opt_off = e_lfanew + 24
    struct.pack_into("<H", buf, opt_off, magic)
    if magic == 0x20B:
        struct.pack_into("<I", buf, opt_off + 108, 16)
        struct.pack_into("<II", buf, opt_off + 112, exp_rva, exp_size)
        struct.pack_into("<II", buf, opt_off + 120, imp_rva, imp_size)
    sec_off = opt_off + opt_size
    buf[sec_off : sec_off + 8] = b".rdata\x00\x00"
    struct.pack_into("<IIII", buf, sec_off + 8, max(len(rdata), 64), sec_rva, max(len(rdata), 64), sec_raw)
    buf[sec_raw : sec_raw + len(rdata)] = rdata
    return bytes(buf)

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

    def test_pe64_preflight_inspector_detects_imports_exports_and_rejects_bad_binaries(self) -> None:
        vh_mod = _make_synthetic_pe(imports=("KERNEL32.dll", "ViceHook.dll"))
        insp = inspect_pe_bytes(vh_mod, filename="cool.asi")
        self.assertTrue(insp.valid)
        self.assertEqual(insp.arch, "PE64")
        self.assertEqual(insp.inferred_framework, "vicehook")
        self.assertFalse(insp.is_vise_plugin)

        vise_mod = _make_synthetic_pe(
            imports=("KERNEL32.dll",),
            exports=("vise_plugin_init", "vise_plugin_shutdown"),
        )
        vinsp = inspect_pe_bytes(vise_mod, filename="plugin.asi")
        self.assertTrue(vinsp.valid)
        self.assertTrue(vinsp.is_vise_plugin)
        self.assertTrue(vinsp.supports_hot_reload)
        self.assertEqual(vinsp.inferred_framework, "vise")

        bad32 = _make_synthetic_pe(machine=0x014C, magic=0x10B)
        i32 = inspect_pe_bytes(bad32, filename="old32.asi")
        self.assertFalse(i32.valid)
        self.assertIn("32-bit", i32.error)

        junk = inspect_pe_bytes(b"<html>404 Not Found</html>", filename="broken.asi")
        self.assertFalse(junk.valid)

    def test_catalog_mod_enable_disable_preserves_configs_and_resolves_framework_conflicts(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            repo = Path(td)
            mods_dir = repo / "local" / "mods"
            mdir = mods_dir / "manifests"
            mdir.mkdir(parents=True)
            (mods_dir / "ViceHook.dll").write_bytes(_make_synthetic_pe())
            (mods_dir / "ViceHook.ini").write_text("key=1\n", encoding="utf-8")
            (mdir / "vicehook.json").write_text(
                json.dumps(
                    {
                        "id": "vicehook",
                        "version": "v1.0.0",
                        "files": ["ViceHook.dll", "ViceHook.ini"],
                    }
                ),
                encoding="utf-8",
            )
            (mods_dir / "Kerosene.asi.disabled").write_bytes(_make_synthetic_pe())
            (mdir / "kerosene.json").write_text(
                json.dumps(
                    {
                        "id": "kerosene",
                        "version": "v0.4.0",
                        "enabled": False,
                        "files": ["Kerosene.asi"],
                    }
                ),
                encoding="utf-8",
            )

            found = scan_installed_mods(repo)
            self.assertTrue(found["vicehook"].enabled)
            self.assertFalse(found["kerosene"].enabled)
            self.assertEqual([f.id for f in active_frameworks(self.catalog, found)], ["vicehook"])

            # Enabling Kerosene reports ViceHook as an active conflict.
            eplan = plan_mod_enable("kerosene", self.catalog, found)
            self.assertEqual([c.id for c in eplan.conflicts], ["vicehook"])

            # Disabling ViceHook renames only .dll, leaving ViceHook.ini intact.
            ok, _ = set_mod_enabled(repo, "vicehook", False, installed=found)
            self.assertTrue(ok)
            self.assertFalse((mods_dir / "ViceHook.dll").exists())
            self.assertTrue((mods_dir / "ViceHook.dll.disabled").is_file())
            self.assertTrue((mods_dir / "ViceHook.ini").is_file())

            # Re-enable Kerosene cleanly now that ViceHook is disabled.
            found2 = scan_installed_mods(repo)
            self.assertFalse(found2["vicehook"].enabled)
            ok2, _ = set_mod_enabled(repo, "kerosene", True, installed=found2)
            self.assertTrue(ok2)
            self.assertTrue((mods_dir / "Kerosene.asi").is_file())
            found3 = scan_installed_mods(repo)
            self.assertEqual([f.id for f in active_frameworks(self.catalog, found3)], ["kerosene"])

    def test_local_mod_import_validation_scan_toggle_and_delete(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            repo = root / "repo"
            src_dir = root / "downloads"
            src_dir.mkdir(parents=True)

            # Corrupt binary is rejected fail-closed.
            bad_file = src_dir / "fake.asi"
            bad_file.write_text("not a PE", encoding="utf-8")
            ok_bad, msg_bad, dest_bad, _ = import_local_mod(repo, bad_file)
            self.assertFalse(ok_bad)
            self.assertIsNone(dest_bad)
            self.assertIn("Rejected", msg_bad)

            # Valid VISE plugin routes automatically to local/mods/vise/plugins/ and copies .ini sibling.
            vise_asi = src_dir / "myvise.asi"
            vise_asi.write_bytes(_make_synthetic_pe(exports=("vise_plugin_init",)))
            (src_dir / "myvise.ini").write_text("enabled=true\n", encoding="utf-8")
            ok_v, _, dest_v, insp_v = import_local_mod(repo, vise_asi)
            self.assertTrue(ok_v)
            assert dest_v is not None and insp_v is not None
            self.assertTrue(insp_v.is_vise_plugin)
            self.assertEqual(dest_v, repo / "local" / "mods" / "vise" / "plugins" / "myvise.asi")
            self.assertTrue((dest_v.parent / "myvise.ini").is_file())

            # Luau script routes to local/mods/vise/scripts/.
            lua = src_dir / "hello.luau"
            lua.write_text("print('hi')\n", encoding="utf-8")
            ok_l, _, dest_l, _ = import_local_mod(repo, lua)
            self.assertTrue(ok_l)
            self.assertEqual(dest_l, repo / "local" / "mods" / "vise" / "scripts" / "hello.luau")

            local = scan_local_mods(repo, {}, self.catalog)
            self.assertEqual(len(local), 2)
            by_name = {m.display_name: m for m in local}
            self.assertEqual(by_name["myvise.asi"].missing_framework, "vise")
            self.assertEqual(by_name["hello.luau"].missing_framework, "vise")

            # Toggle disable and delete local mod.
            ok_t, _, dis_path = set_local_mod_enabled(dest_v, False)
            self.assertTrue(ok_t)
            self.assertTrue(dis_path.name.endswith(".disabled"))
            ok_d, _ = delete_local_mod(dis_path)
            self.assertTrue(ok_d)
            self.assertFalse(dis_path.exists())

    def test_check_mod_updates_and_benchmark_bypass_and_diagnostics_section(self) -> None:
        installed = {
            "vise": InstalledModRecord(id="vise", version="v0.4.0", file_count=4),
            "drivelab": InstalledModRecord(id="drivelab", version="abcdef1", file_count=1),
        }

        def fake_fetch(url: str) -> object:
            if "releases/latest" in url:
                return {"tag_name": "v0.5.0", "html_url": "https://example.invalid/rel"}
            return [{"sha": "abcdef1234567890", "html_url": "https://example.invalid/commit"}]

        updates = check_mod_updates(self.catalog, installed, fetcher=fake_fetch)
        self.assertTrue(updates["vise"].has_update)
        self.assertEqual(updates["vise"].latest_version, "v0.5.0")

        # Benchmarks default to VICTORY_NO_MODS=1 unless allow_mods=True.
        repo = Path("/tmp/repo")
        cmd_clean = build_benchmark_command(repo, BenchmarkConfig())
        self.assertIn("VICTORY_NO_MODS=1", cmd_clean.argv)
        cmd_modded = build_benchmark_command(repo, BenchmarkConfig(allow_mods=True))
        self.assertNotIn("VICTORY_NO_MODS=1", cmd_modded.argv)

        # Diagnostics includes Active & Installed Mods section.
        mod_lines = format_mods_for_diagnostics(self.catalog, installed)
        rep = collect_report(
            None,
            runner=lambda _c: (0, ""),
            launcher_version="0.3.3",
            in_flatpak=False,
            mod_lines=mod_lines,
        )
        self.assertIn("== Active & Installed Mods", rep.text)
        self.assertIn("vise", rep.text)


if __name__ == "__main__":
    unittest.main()
