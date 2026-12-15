"""Unit tests for readiness checks (`victory.source`), host-spawn argv, and distrobox wrapping."""

from __future__ import annotations

import hashlib
import json
import os
import shlex
import struct
import subprocess
import tempfile
import threading
import unittest
from pathlib import Path
from unittest import mock

from victory_launcher import host as launcher_host
from victory_launcher.core.commands import (
    HELPER_REJECTED_ARGS,
    PROFILE_DIR_REL,
    build_script_command,
    command_uses_wine_scope,
    git_command,
    host_access_granted,
    host_session_env_probe_command,
    open_path_command,
    parse_active_scopes,
    parse_distrobox_list,
    parse_missing_host_session_env,
    profile_dir_path,
    run_script_command,
    setup_script_command,
    with_extra_env,
    wrap_nix_shell,
    HostCommand,
    stop_scopes_command,
)
from victory_launcher.core.readiness import (
    LauncherCacheStamps,
    StepStatus,
    compute_patch_stamp,
    compute_shader_source_hash,
    compute_source_id_from_rev_parse,
    inspect_readiness,
    inspect_shader_cache_source_hash,
    protected_pipeline_folders_for_checkout,
    record_completed_step_stamp,
    save_cache_stamps,
    snapshot_mode_stamps,
    snapshot_stamps_before_checkout,
)
from victory_launcher.core.run_conf import RunConfDocument


class ReadinessAndCommandsTests(unittest.TestCase):
    def test_flatpak_spawn_argv_never_uses_watch_bus(self) -> None:
        repo = Path("/var/home/tim/Git/VIctory-xmem")
        cmd = run_script_command(repo, "play", run_stale=True)
        flatpak_argv = cmd.to_spawn_argv(in_flatpak=True)
        self.assertEqual(flatpak_argv[:3], ["flatpak-spawn", "--host", f"--directory={repo}"])
        self.assertIn("--env=RUN_STALE=1", flatpak_argv)
        self.assertNotIn("--watch-bus", flatpak_argv)
        sep = flatpak_argv.index("--")
        self.assertEqual(flatpak_argv[sep + 1 :], ["bash", str(repo / "run.sh"), "play"])

        native_argv = cmd.to_spawn_argv(in_flatpak=False)
        self.assertEqual(native_argv, ["bash", str(repo / "run.sh"), "play"])

    def test_nix_shell_argv_and_flatpak_preserve_environment(self) -> None:
        repo = Path("/tmp/checkout with spaces")
        for cmd in [
            setup_script_command(repo, ["mesa"]),
            build_script_command(repo),
            run_script_command(repo, "shaders"),
            run_script_command(repo, "warm"),
            run_script_command(repo, "play", run_stale=True, wrapper=["gamescope", "-f", "--"]),
        ]:
            self.assertIs(wrap_nix_shell(cmd, ""), cmd)
            wrapped = wrap_nix_shell(cmd, "nix env/shell.nix")
            self.assertEqual(wrapped.argv[:3], ("nix-shell", str(repo / "nix env/shell.nix"), "--run"))
            self.assertEqual(wrapped.cwd, repo)
            self.assertEqual(wrapped.env, cmd.env)
            self.assertEqual(shlex.split(wrapped.argv[3]), [
                "cd", "--", str(repo), "&&", "exec", "env",
                *(f"{k}={v}" for k, v in cmd.env.items()), *cmd.argv,
            ])
            self.assertEqual(wrapped.to_spawn_argv(in_flatpak=True)[-4:], list(wrapped.argv))

    def test_nix_shell_command_does_not_interpret_argument_as_code(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            repo = Path(tmp)
            marker = repo / "unexpected"
            payload = f"$(touch {marker}); echo oops"
            cmd = HostCommand(("printf", "%s", payload), cwd=repo, env={"TEST": "a b"})
            wrapped = wrap_nix_shell(cmd, "/tmp/shell.nix")
            result = subprocess.run(["bash", "-c", wrapped.argv[3]], capture_output=True, text=True, check=True)
            self.assertEqual(result.stdout, payload)
            self.assertFalse(marker.exists())

    def test_distrobox_build_and_setup_wrapping(self) -> None:
        repo = Path("/var/home/tim/Git/VIctory-xmem")
        cmd = build_script_command(repo, distrobox_name="development", use_distrobox=True)
        self.assertEqual(
            cmd.argv[:5],
            ("distrobox", "enter", "--no-tty", "development", "--"),
        )
        setup_cmd = setup_script_command(repo, ["fsr4"], distrobox_name="development", use_distrobox=False)
        self.assertEqual(setup_cmd.argv, ("bash", str(repo / "setup.sh"), "fsr4"))

    def test_profile_dir_path_and_open_path_command(self) -> None:
        repo = Path("/var/home/tim/Git/VIctory-xmem")
        pdir = profile_dir_path(repo)
        self.assertEqual(pdir, repo / PROFILE_DIR_REL)
        self.assertTrue(str(pdir).endswith("local/data/7952987A/saves/0009000000000001/00000000-0000-0000-0000-00007952987a"))

        cmd = open_path_command(pdir)
        self.assertEqual(cmd.to_spawn_argv(in_flatpak=False), ["xdg-open", str(pdir)])
        self.assertEqual(
            cmd.to_spawn_argv(in_flatpak=True),
            ["flatpak-spawn", "--host", "--", "xdg-open", str(pdir)],
        )

    def test_scope_and_distrobox_parsers_and_host_probe(self) -> None:
        scopes_out = (
            "um-play-12345.scope loaded active running /var/home/tim/Git/VIctory-xmem/tools/play-wine.sh\n"
            "other.scope loaded active running something\n"
        )
        units = parse_active_scopes(scopes_out)
        self.assertEqual(units, ["um-play-12345.scope"])
        stop_cmd = stop_scopes_command(units)
        self.assertEqual(stop_cmd.argv, ("systemctl", "--user", "stop", "um-play-12345.scope"))

        db_out = (
            "ID           | NAME                 | STATUS             | IMAGE\n"
            "a40fcbc990b1 | development          | Up 7 hours         | quay.io/fedora/fedora:rawhide\n"
            "a218b560aa4b | fedora               | Exited             | ghcr.io/ublue-os/fedora-toolbox:latest\n"
        )
        self.assertEqual(parse_distrobox_list(db_out), ["development", "fedora"])

        self.assertTrue(host_access_granted(HELPER_REJECTED_ARGS))
        self.assertFalse(host_access_granted("org.freedesktop.DBus.Error.ServiceUnknown"))
        self.assertFalse(host_access_granted(None))

    def test_source_id_and_readiness_staleness(self) -> None:
        lines = ["1" * 40, "2" * 40, "3" * 40, "4" * 40, "5" * 40]
        expected = hashlib.sha256(("\n".join(lines) + "\n").encode()).hexdigest()[:16]
        self.assertEqual(compute_source_id_from_rev_parse("\n".join(lines) + "\n"), expected)

        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            repo = root / "repo"
            game = root / "game"
            repo.mkdir()
            game.mkdir()
            (game / "game_scarlett_master.exe").write_bytes(b"stub")
            (repo / "run.conf.default").write_text("VICTORY_FSR=\n", encoding="utf-8")
            (repo / "run.conf").write_text(f"GAME={game}\nVICTORY_FSR=quality\n", encoding="utf-8")
            (repo / "deps" / "msvc" / "VC").mkdir(parents=True)
            (repo / "deps" / "dxc").mkdir(parents=True)
            (repo / "deps" / "dxc" / "dxil.dll").write_bytes(b"stub")
            (repo / "deps" / "mesa-inst" / "share" / "vulkan" / "icd.d").mkdir(parents=True)
            (
                repo / "deps" / "mesa-inst" / "share" / "vulkan" / "icd.d" / "radeon_icd.x86_64.json"
            ).write_text("{}", encoding="utf-8")
            (repo / "local" / "prefix" / "drive_c" / "windows" / "system32").mkdir(parents=True)
            (repo / "local" / "prefix" / "drive_c" / "windows" / "system32" / "d3d12.dll").write_bytes(b"stub")

            rel = repo / "target" / "x86_64-pc-windows-msvc" / "release"
            rel.mkdir(parents=True)
            (rel / "victory.exe").write_bytes(b"stub")
            (rel / "victory.source").write_text("0000000000000000\n", encoding="utf-8")

            doc = RunConfDocument.load(repo)
            stale = inspect_readiness(repo, doc, expected_source_id=expected)
            self.assertTrue(stale.binary.is_stale)
            self.assertFalse(stale.can_play)
            self.assertIn("build", stale.missing_prepare_steps)
            self.assertIn("fsr4", stale.missing_prepare_steps)

            # Update victory.source to match HEAD -> ready!
            (rel / "victory.source").write_text(expected + "\n", encoding="utf-8")
            fresh = inspect_readiness(repo, doc, expected_source_id=expected)
            self.assertFalse(fresh.binary.is_stale)
            self.assertTrue(fresh.can_play)

    def test_setup_freshness_detects_mesa_vkd3d_dlls_prefix_fsr4_and_cache_staleness(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            repo = root / "repo"
            game = root / "game"
            repo.mkdir()
            game.mkdir()
            (game / "game_scarlett_master.exe").write_bytes(b"game")

            d3dcomp_bytes = b"d3dcompiler-v1"
            dxgi_bytes = b"dxgi-v1"
            d3d11_bytes = b"d3d11-v1"
            d3d10core_bytes = b"d3d10core-v1"
            fsr4_up_bytes = b"fsr4-upscaler-v1"
            fsr4_fg_bytes = b"fsr4-fg-v1"
            fsr4_drv_bytes = b"fsr4-driver-v1"
            sha = lambda b: hashlib.sha256(b).hexdigest()

            radv_id_v1 = "1111111111111111111111111111111111111111"
            radv_id_v2 = "2222222222222222222222222222222222222222"

            def _write_setup_sh(radv_id: str = radv_id_v1, fsr4_hash: str | None = None) -> None:
                (repo / "setup.sh").write_text(
                    "\n".join(
                        [
                            "MESA=(https://example.invalid/mesa.git mesa-26.3.1)",
                            f"RADV_BUILD_ID=({radv_id} 5906d27644569075)",
                            "VKD3D=(https://example.invalid/vkd3d.git 71cae091b06571e51446cf2a937f0b04c237c04d)",
                            "XWIN=(https://example.invalid/xwin.tar.gz aaaa)",
                            "DXC=(https://example.invalid/dxc.zip bbbb)",
                            "DXVK=(https://example.invalid/dxvk.tar.gz cccc)",
                            f"D3DCOMPILER=(https://example.invalid/d3d.dll {sha(d3dcomp_bytes)})",
                            f"FSR4=(https://example.invalid/up.dll {fsr4_hash or sha(fsr4_up_bytes)})",
                            f"FSR4_FG=(https://example.invalid/fg.dll {sha(fsr4_fg_bytes)})",
                            f"FSR4_DRIVER=(https://example.invalid/drv.xz {sha(fsr4_drv_bytes)})",
                        ]
                    )
                    + "\n",
                    encoding="utf-8",
                )

            _write_setup_sh()
            (repo / "run.conf.default").write_text("VICTORY_FSR=\nVICTORY_FIDELITYFX_FRAMEGEN=0\n", encoding="utf-8")
            (repo / "run.conf").write_text(f"GAME={game}\nVICTORY_FSR=quality\n", encoding="utf-8")

            # Patches & Rust revision constants
            (repo / "patches").mkdir()
            (repo / "patches" / "mesa.patch").write_text("mesa-patch-v1\n", encoding="utf-8")
            (repo / "patches" / "vkd3d.patch").write_text("vkd3d-patch-v1\n", encoding="utf-8")
            (repo / "crates" / "victory-shader" / "src" / "emit").mkdir(parents=True)
            (repo / "crates" / "victory-shader" / "src" / "lib.rs").write_text(
                "pub const TRANSLATOR_VERSION: u32 = 20;\n",
                encoding="utf-8",
            )
            (repo / "crates" / "victory-shader" / "src" / "fork.rs").write_text(
                "pub const FORK_TRANSLATOR_REVISION: u32 = 14;\n",
                encoding="utf-8",
            )
            (repo / "crates" / "victory-shader" / "src" / "emit" / "shader.rs").write_text(
                "pub const RECORDS_REVISION: u32 = 10;\n",
                encoding="utf-8",
            )
            (repo / "crates" / "victory-gpu" / "src" / "pipeline").mkdir(parents=True)
            (repo / "crates" / "victory-gpu" / "src" / "pipeline" / "known.rs").write_text(
                'pub const SHADOW_REVISION: &str = "shadow-bounds-1+cull-write-pages-1";\n'
                "const DESCRIPTOR_ABI: u32 = 1;\n",
                encoding="utf-8",
            )

            # SDK, DLLs, Mesa, vkd3d, prefix, FSR 4, binary, caches
            (repo / "deps" / "msvc" / "VC").mkdir(parents=True)
            (repo / "deps" / "dxc").mkdir(parents=True)
            (repo / "deps" / "dxc" / "dxil.dll").write_bytes(b"dxil")
            (repo / "deps" / "dxgi.dll").write_bytes(dxgi_bytes)
            (repo / "deps" / "d3d11.dll").write_bytes(d3d11_bytes)
            (repo / "deps" / "d3d10core.dll").write_bytes(d3d10core_bytes)
            (repo / "deps" / "d3dcompiler_47.dll").write_bytes(d3dcomp_bytes)

            (repo / "deps" / "mesa" / ".git").mkdir(parents=True)
            mesa_stamp = repo / "deps" / "mesa" / ".git" / "um-stamp"
            mesa_stamp.write_text(compute_patch_stamp(repo, "mesa", "mesa-26.3.1") + "\n", encoding="utf-8")
            (repo / "deps" / "mesa" / "build" / "meson-info").mkdir(parents=True)
            (repo / "deps" / "mesa" / "build" / "meson-info" / "intro-buildoptions.json").write_text(
                json.dumps([{"name": "radv-build-id", "value": radv_id_v1}]),
                encoding="utf-8",
            )
            (repo / "deps" / "mesa-inst" / "share" / "vulkan" / "icd.d").mkdir(parents=True)
            (repo / "deps" / "mesa-inst" / "share" / "vulkan" / "icd.d" / "radeon_icd.x86_64.json").write_text(
                "{}",
                encoding="utf-8",
            )
            (repo / "deps" / "mesa-inst" / "lib64").mkdir(parents=True)
            radv_so = repo / "deps" / "mesa-inst" / "lib64" / "libvulkan_radeon.so"
            radv_so.write_bytes(b"so")

            (repo / "deps" / "vkd3d" / ".git").mkdir(parents=True)
            vkd3d_stamp = repo / "deps" / "vkd3d" / ".git" / "um-stamp"
            vkd3d_stamp.write_text(
                compute_patch_stamp(repo, "vkd3d", "71cae091b06571e51446cf2a937f0b04c237c04d") + "\n",
                encoding="utf-8",
            )
            sys32 = repo / "local" / "prefix" / "drive_c" / "windows" / "system32"
            sys32.mkdir(parents=True)
            (sys32 / "d3d12.dll").write_bytes(b"d3d12")
            (sys32 / "d3d12core.dll").write_bytes(b"d3d12core")
            (sys32 / "dxgi.dll").write_bytes(dxgi_bytes)
            (sys32 / "d3d11.dll").write_bytes(d3d11_bytes)
            (sys32 / "d3d10core.dll").write_bytes(d3d10core_bytes)
            (sys32 / "d3dcompiler_47.dll").write_bytes(d3dcomp_bytes)
            (sys32 / "amdxcffx64.dll").write_bytes(fsr4_drv_bytes)

            (repo / "deps" / "fsr4" / "system32").mkdir(parents=True)
            (repo / "deps" / "fsr4" / "amd_fidelityfx_upscaler_dx12.dll").write_bytes(fsr4_up_bytes)
            (repo / "deps" / "fsr4" / "amd_fidelityfx_framegeneration_dx12.dll").write_bytes(fsr4_fg_bytes)
            (repo / "deps" / "fsr4" / "system32" / "amdxcffx64.dll").write_bytes(fsr4_drv_bytes)

            rel = repo / "target" / "x86_64-pc-windows-msvc" / "release"
            rel.mkdir(parents=True)
            (rel / "victory.exe").write_bytes(b"exe")
            (rel / "victory.source").write_text("0123456789abcdef\n", encoding="utf-8")

            (repo / "local" / "cache" / "shaders").mkdir(parents=True)
            (repo / "local" / "cache" / "shaders" / "s1.bin").write_bytes(b"shader")
            pso_dir = repo / "local" / "cache" / "pipelines" / "native-shadow-bounds-1+cull-write-pages-1-041bbafa9512138c" / "aa"
            pso_dir.mkdir(parents=True)
            (pso_dir / "p1.pso").write_bytes(b"p" * 128)

            doc = RunConfDocument.load(repo)
            ok_rep = inspect_readiness(repo, doc, expected_source_id="0123456789abcdef")
            self.assertTrue(ok_rep.can_play)
            self.assertEqual(ok_rep.missing_prepare_steps, [])
            self.assertFalse(ok_rep.mesa_stale)
            self.assertFalse(ok_rep.vkd3d_stale)
            self.assertFalse(ok_rep.prefix_stale)
            self.assertFalse(ok_rep.dlls_stale)
            self.assertFalse(ok_rep.fsr4_stale)

            # A. Mutating patches/mesa.patch flags Mesa rebuild
            (repo / "patches" / "mesa.patch").write_text("mesa-patch-v2\n", encoding="utf-8")
            mesa_rep = inspect_readiness(repo, doc, expected_source_id="0123456789abcdef")
            self.assertTrue(mesa_rep.mesa_stale)
            self.assertFalse(mesa_rep.can_play)
            self.assertEqual(mesa_rep.missing_prepare_steps, ["mesa"])
            (repo / "patches" / "mesa.patch").write_text("mesa-patch-v1\n", encoding="utf-8")

            # B. Changing RADV_BUILD_ID flags BOTH Mesa AND pipeline warm
            _write_setup_sh(radv_id=radv_id_v2)
            radv_rep = inspect_readiness(repo, doc, expected_source_id="0123456789abcdef")
            self.assertTrue(radv_rep.mesa_stale)
            self.assertTrue(radv_rep.mesa_radv_id_stale)
            self.assertTrue(radv_rep.warm_stale)
            self.assertEqual(radv_rep.missing_prepare_steps, ["mesa", "warm"])
            _write_setup_sh(radv_id=radv_id_v1)

            # C. Mutating patches/vkd3d.patch flags vkd3d rebuild
            (repo / "patches" / "vkd3d.patch").write_text("vkd3d-patch-v2\n", encoding="utf-8")
            vkd3d_rep = inspect_readiness(repo, doc, expected_source_id="0123456789abcdef")
            self.assertTrue(vkd3d_rep.vkd3d_stale)
            self.assertFalse(vkd3d_rep.can_play)
            self.assertEqual(vkd3d_rep.missing_prepare_steps, ["vkd3d"])
            (repo / "patches" / "vkd3d.patch").write_text("vkd3d-patch-v1\n", encoding="utf-8")

            # D. Out-of-sync prefix dxgi.dll or d3d11.dll flags prefix refresh
            (sys32 / "dxgi.dll").write_bytes(b"old-dxgi")
            pref_rep = inspect_readiness(repo, doc, expected_source_id="0123456789abcdef")
            self.assertTrue(pref_rep.prefix_stale)
            self.assertFalse(pref_rep.can_play)
            self.assertEqual(pref_rep.missing_prepare_steps, ["prefix"])
            (sys32 / "dxgi.dll").write_bytes(dxgi_bytes)

            (sys32 / "d3d11.dll").write_bytes(b"wine-builtin-d3d11")
            pref_d3d11_rep = inspect_readiness(repo, doc, expected_source_id="0123456789abcdef")
            self.assertTrue(pref_d3d11_rep.prefix_stale)
            self.assertEqual(pref_d3d11_rep.missing_prepare_steps, ["prefix"])
            (sys32 / "d3d11.dll").write_bytes(d3d11_bytes)

            (sys32 / "d3d10core.dll").write_bytes(b"wine-builtin-d3d10core")
            pref_d3d10_rep = inspect_readiness(repo, doc, expected_source_id="0123456789abcdef")
            self.assertTrue(pref_d3d10_rep.prefix_stale)
            self.assertEqual(pref_d3d10_rep.missing_prepare_steps, ["prefix"])
            (sys32 / "d3d10core.dll").write_bytes(d3d10core_bytes)

            # D2. Missing deps/d3d11.dll or deps/d3d10core.dll flags dlls refresh
            (repo / "deps" / "d3d11.dll").unlink()
            d3d11_missing_rep = inspect_readiness(repo, doc, expected_source_id="0123456789abcdef")
            self.assertTrue(d3d11_missing_rep.dlls_stale)
            self.assertIn("dlls", d3d11_missing_rep.missing_prepare_steps)
            (repo / "deps" / "d3d11.dll").write_bytes(d3d11_bytes)

            (repo / "deps" / "d3d10core.dll").unlink()
            d3d10_missing_rep = inspect_readiness(repo, doc, expected_source_id="0123456789abcdef")
            self.assertTrue(d3d10_missing_rep.dlls_stale)
            self.assertIn("dlls", d3d10_missing_rep.missing_prepare_steps)
            (repo / "deps" / "d3d10core.dll").write_bytes(d3d10core_bytes)
            # E. Mismatched d3dcompiler_47.dll hash flags dlls + prefix
            (repo / "deps" / "d3dcompiler_47.dll").write_bytes(b"tampered")
            dll_rep = inspect_readiness(repo, doc, expected_source_id="0123456789abcdef")
            self.assertTrue(dll_rep.dlls_stale)
            self.assertIn("dlls", dll_rep.missing_prepare_steps)
            (repo / "deps" / "d3dcompiler_47.dll").write_bytes(d3dcomp_bytes)

            # F. Bumping FSR4 hash in setup.sh flags fsr4 update
            _write_setup_sh(fsr4_hash="f" * 64)
            fsr_rep = inspect_readiness(repo, doc, expected_source_id="0123456789abcdef")
            self.assertTrue(fsr_rep.fsr4_stale)
            self.assertEqual(fsr_rep.missing_prepare_steps, ["fsr4"])
            _write_setup_sh()

            # G. Snapshot before checkout + translator revision change flags shaders + warm, then clears on completion
            snapshot_stamps_before_checkout(repo, ok_rep, now=1_000_000.0)
            os.utime(pso_dir.parent, (900_000.0, 900_000.0))
            os.utime(pso_dir, (900_000.0, 900_000.0))
            os.utime(pso_dir / "p1.pso", (900_000.0, 900_000.0))
            (repo / "crates" / "victory-shader" / "src" / "fork.rs").write_text(
                "pub const FORK_TRANSLATOR_REVISION: u32 = 15;\n",
                encoding="utf-8",
            )
            rev_rep = inspect_readiness(repo, doc, expected_source_id="0123456789abcdef")
            self.assertTrue(rev_rep.shaders_stale)
            self.assertTrue(rev_rep.warm_stale)
            self.assertEqual(rev_rep.missing_prepare_steps, ["shaders", "warm"])

            # Simulate ./run.sh warm creating a new folder for rev 15
            pso_dir_15 = repo / "local" / "cache" / "pipelines" / "native-shadow-bounds-1+cull-write-pages-1-1515151515151515" / "bb"
            pso_dir_15.mkdir(parents=True)
            (pso_dir_15 / "p2.pso").write_bytes(b"q" * 128)
            record_completed_step_stamp(repo, "shaders")
            record_completed_step_stamp(repo, "warm")
            after_warm = inspect_readiness(repo, doc, expected_source_id="0123456789abcdef")
            self.assertFalse(after_warm.shaders_stale)
            self.assertFalse(after_warm.warm_stale)
            self.assertEqual(after_warm.missing_prepare_steps, [])

            # H. Returning to revision 14 (whose folder is still on disk) recognizes it is still cached
            (repo / "crates" / "victory-shader" / "src" / "fork.rs").write_text(
                "pub const FORK_TRANSLATOR_REVISION: u32 = 14;\n",
                encoding="utf-8",
            )
            back_rep = inspect_readiness(repo, doc, expected_source_id="0123456789abcdef")
            self.assertFalse(back_rep.shaders_stale)
            self.assertFalse(back_rep.warm_stale)
            self.assertEqual(back_rep.missing_prepare_steps, [])

    def test_shader_source_hash_matches_build_rs_rules_and_detects_vsh2_staleness(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            repo = root / "repo"
            game = root / "game"
            repo.mkdir()
            game.mkdir()
            (game / "game_scarlett_master.exe").write_bytes(b"game")

            (repo / "run.conf.default").write_text("VICTORY_FSR=\n", encoding="utf-8")
            (repo / "run.conf").write_text(f"GAME={game}\n", encoding="utf-8")
            (repo / "deps" / "msvc" / "VC").mkdir(parents=True)
            (repo / "deps" / "dxc").mkdir(parents=True)
            (repo / "deps" / "dxc" / "dxil.dll").write_bytes(b"dxil")
            (repo / "deps" / "mesa-inst" / "share" / "vulkan" / "icd.d").mkdir(parents=True)
            (repo / "deps" / "mesa-inst" / "share" / "vulkan" / "icd.d" / "radeon_icd.x86_64.json").write_text(
                "{}", encoding="utf-8"
            )
            (repo / "local" / "prefix" / "drive_c" / "windows" / "system32").mkdir(parents=True)
            (repo / "local" / "prefix" / "drive_c" / "windows" / "system32" / "d3d12.dll").write_bytes(b"d3d12")
            rel = repo / "target" / "x86_64-pc-windows-msvc" / "release"
            rel.mkdir(parents=True)
            (rel / "victory.exe").write_bytes(b"exe")
            (rel / "victory.source").write_text("0123456789abcdef\n", encoding="utf-8")

            src = repo / "crates" / "victory-shader" / "src"
            (src / "emit" / "bitcode").mkdir(parents=True)
            (src / "emit" / "by_hash").mkdir(parents=True)
            (src / "lib.rs").write_text("pub const TRANSLATOR_VERSION: u32 = 20;\n", encoding="utf-8")
            (src / "fork.rs").write_text("pub const FORK_TRANSLATOR_REVISION: u32 = 15;\n", encoding="utf-8")
            (src / "emit" / "shader.rs").write_text("pub const RECORDS_REVISION: u32 = 10;\n", encoding="utf-8")
            opt_rs = src / "emit" / "bitcode" / "opt.rs"
            opt_rs.write_text('pub fn opt() -> &\'static str { r#"a // b"# }\n', encoding="utf-8")
            (src / "emit" / "by_hash.rs").write_text("pub fn rule() -> u64 { 1 }\n", encoding="utf-8")
            (src / "emit" / "by_hash" / "extra.rs").write_text("pub const X: u64 = 1;\n", encoding="utf-8")
            (repo / "crates" / "victory-gpu" / "src" / "pipeline").mkdir(parents=True)
            (repo / "crates" / "victory-gpu" / "src" / "pipeline" / "known.rs").write_text(
                'pub const SHADOW_REVISION: &str = "shadow-bounds-1";\nconst DESCRIPTOR_ABI: u32 = 1;\n',
                encoding="utf-8",
            )

            h1 = compute_shader_source_hash(repo)
            self.assertEqual(len(h1), 32)

            # Comments, whitespace, and emit/by_hash* edits must NOT change the hash.
            opt_rs.write_text(
                '/* outer /* nested */ comment */\n// line comment\npub   fn   opt() -> &\'static str { r#"a // b"# }\n',
                encoding="utf-8",
            )
            (src / "emit" / "by_hash.rs").write_text("pub fn rule() -> u64 { 999 }\n", encoding="utf-8")
            (src / "emit" / "by_hash" / "extra.rs").write_text("pub const X: u64 = 999;\n", encoding="utf-8")
            self.assertEqual(compute_shader_source_hash(repo), h1)

            # Write a real VSH2 shader cache file matching h1 and a warmed pipeline folder (NO stamps yet!).
            def _write_vsh2(source_hash: str) -> None:
                shard = repo / "local" / "cache" / "shaders" / "aa"
                shard.mkdir(parents=True, exist_ok=True)
                payload = b"VSH2" + struct.pack("<I", 32) + source_hash.encode("ascii") + b"\x00" * 16
                (shard / "deadbeef").write_bytes(payload)

            _write_vsh2(h1)
            self.assertEqual(inspect_shader_cache_source_hash(repo), h1)
            pso_dir = repo / "local" / "cache" / "pipelines" / "native-shadow-bounds-1-1111111111111111" / "00"
            pso_dir.mkdir(parents=True)
            (pso_dir / "p1.pso").write_bytes(b"p" * 64)

            doc = RunConfDocument.load(repo)
            rep_ok = inspect_readiness(repo, doc, expected_source_id="0123456789abcdef")
            self.assertTrue(rep_ok.can_play)
            self.assertFalse(rep_ok.shaders_stale)
            self.assertFalse(rep_ok.warm_stale)

            # Legacy stamps (without -h) must not false-positive when disk VSH2 matches.
            save_cache_stamps(
                repo,
                LauncherCacheStamps(
                    known_shader_keys=["t20-f15-r10"],
                    last_shader_key="t20-f15-r10",
                    known_pipeline_folders={"t20-f15-r10|sshadow-bounds-1|d1|m": pso_dir.parent.name},
                    last_pipeline_key="t20-f15-r10|sshadow-bounds-1|d1|m",
                ),
            )
            rep_legacy = inspect_readiness(repo, doc, expected_source_id="0123456789abcdef")
            self.assertFalse(rep_legacy.shaders_stale)
            self.assertFalse(rep_legacy.warm_stale)

            # Now simulate switching to `test` where opt.rs changed WITHOUT bumping FORK_TRANSLATOR_REVISION
            # and with NO stamps file at all: VSH2 header mismatch must flag BOTH shaders and warm!
            (repo / "local" / "cache" / ".xmemlauncher-stamps.json").unlink()
            opt_rs.write_text('pub fn opt() -> &\'static str { r#"changed"# }\n', encoding="utf-8")
            h2 = compute_shader_source_hash(repo)
            self.assertNotEqual(h2, h1)

            rep_stale = inspect_readiness(repo, doc, expected_source_id="0123456789abcdef")
            self.assertTrue(rep_stale.shaders_stale)
            self.assertTrue(rep_stale.warm_stale)
            self.assertEqual(rep_stale.missing_prepare_steps, ["shaders", "warm"])

            # Running ./run.sh shaders updates VSH2 headers -> clears shaders_stale, keeps warm_stale pending!
            _write_vsh2(h2)
            record_completed_step_stamp(repo, "shaders")
            os.utime(pso_dir.parent, (900_000.0, 900_000.0))
            os.utime(pso_dir, (900_000.0, 900_000.0))
            os.utime(pso_dir / "p1.pso", (900_000.0, 900_000.0))
            rep_after_shaders = inspect_readiness(repo, doc, expected_source_id="0123456789abcdef")
            self.assertFalse(rep_after_shaders.shaders_stale)
            self.assertTrue(rep_after_shaders.warm_stale)
            self.assertEqual(rep_after_shaders.missing_prepare_steps, ["warm"])

            # Running ./run.sh warm creates a new folder and clears warm_stale.
            pso_dir2 = repo / "local" / "cache" / "pipelines" / "native-shadow-bounds-1-2222222222222222" / "00"
            pso_dir2.mkdir(parents=True)
            (pso_dir2 / "p2.pso").write_bytes(b"q" * 64)
            record_completed_step_stamp(repo, "warm")
            rep_warmed = inspect_readiness(repo, doc, expected_source_id="0123456789abcdef")
            self.assertFalse(rep_warmed.shaders_stale)
            self.assertFalse(rep_warmed.warm_stale)
            self.assertEqual(rep_warmed.missing_prepare_steps, [])

    def test_hwrt_mode_readiness_roundtrip_and_dual_cache_protection(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            repo = root / "repo"
            game = root / "game"
            repo.mkdir()
            game.mkdir()
            (game / "game_scarlett_master.exe").write_bytes(b"game")

            (repo / "run.conf.default").write_text(
                "VICTORY_HW_RT=\nVICTORY_HW_RT_LIFT=1\nVICTORY_HDR=\n",
                encoding="utf-8",
            )
            (repo / "run.conf").write_text(f"GAME={game}\n", encoding="utf-8")
            (repo / "deps" / "msvc" / "VC").mkdir(parents=True)
            (repo / "deps" / "dxc").mkdir(parents=True)
            (repo / "deps" / "dxc" / "dxil.dll").write_bytes(b"dxil")
            (repo / "deps" / "mesa-inst" / "share" / "vulkan" / "icd.d").mkdir(parents=True)
            (repo / "deps" / "mesa-inst" / "share" / "vulkan" / "icd.d" / "radeon_icd.x86_64.json").write_text(
                "{}", encoding="utf-8"
            )
            (repo / "local" / "prefix" / "drive_c" / "windows" / "system32").mkdir(parents=True)
            (repo / "local" / "prefix" / "drive_c" / "windows" / "system32" / "d3d12.dll").write_bytes(b"d3d12")
            rel = repo / "target" / "x86_64-pc-windows-msvc" / "release"
            rel.mkdir(parents=True)
            (rel / "victory.exe").write_bytes(b"exe")
            (rel / "victory.source").write_text("0123456789abcdef\n", encoding="utf-8")

            src = repo / "crates" / "victory-shader" / "src"
            (src / "emit").mkdir(parents=True)
            (src / "lib.rs").write_text("pub const TRANSLATOR_VERSION: u32 = 20;\n", encoding="utf-8")
            (src / "fork.rs").write_text("pub const FORK_TRANSLATOR_REVISION: u32 = 15;\n", encoding="utf-8")
            (src / "emit" / "shader.rs").write_text("pub const RECORDS_REVISION: u32 = 10;\n", encoding="utf-8")
            (repo / "crates" / "victory-gpu" / "src" / "pipeline").mkdir(parents=True)
            (repo / "crates" / "victory-gpu" / "src" / "pipeline" / "known.rs").write_text(
                'pub const SHADOW_REVISION: &str = "shadow-bounds-1";\nconst DESCRIPTOR_ABI: u32 = 1;\n',
                encoding="utf-8",
            )

            h = compute_shader_source_hash(repo)
            shard = repo / "local" / "cache" / "shaders" / "aa"
            shard.mkdir(parents=True)
            (shard / "deadbeef").write_bytes(b"VSH2" + struct.pack("<I", 32) + h.encode("ascii") + b"\x00" * 16)
            std_pso = repo / "local" / "cache" / "pipelines" / "native-shadow-bounds-1-1111111111111111" / "00"
            std_pso.mkdir(parents=True)
            (std_pso / "std.pso").write_bytes(b"s" * 64)

            # 1. Standard mode is ready with no stamps file yet.
            std_doc = RunConfDocument.load(repo)
            std_rep = inspect_readiness(repo, std_doc, expected_source_id="0123456789abcdef")
            self.assertFalse(std_rep.hwrt_enabled)
            self.assertFalse(std_rep.shaders_stale)
            self.assertFalse(std_rep.warm_stale)
            self.assertEqual(std_rep.missing_prepare_steps, [])

            # 2. User enables VICTORY_HW_RT=1 (launcher snapshots standard stamps before writing).
            snapshot_mode_stamps(repo, std_rep, doc=std_doc)
            std_doc.save_changes({"VICTORY_HW_RT": "1"})
            hwrt_doc = RunConfDocument.load(repo)
            hwrt_rep = inspect_readiness(repo, hwrt_doc, expected_source_id="0123456789abcdef")
            self.assertTrue(hwrt_rep.hwrt_enabled)
            self.assertTrue(hwrt_rep.shaders_stale)
            self.assertTrue(hwrt_rep.warm_stale)
            self.assertEqual(hwrt_rep.missing_prepare_steps, ["shaders", "warm"])
            self.assertIn("VICTORY_HW_RT=1", hwrt_rep.shaders_reason)

            # 3. Running shaders with VICTORY_HW_RT=1 clears shaders_stale, keeps warm_stale pending.
            record_completed_step_stamp(repo, "shaders", doc=hwrt_doc)
            after_shaders = inspect_readiness(repo, hwrt_doc, expected_source_id="0123456789abcdef")
            self.assertFalse(after_shaders.shaders_stale)
            self.assertTrue(after_shaders.warm_stale)
            self.assertEqual(after_shaders.missing_prepare_steps, ["warm"])

            # 4. Running warm with VICTORY_HW_RT=1 creates HWRT folder and clears warm_stale.
            hwrt_pso = repo / "local" / "cache" / "pipelines" / "native-shadow-bounds-1-2222222222222222" / "00"
            hwrt_pso.mkdir(parents=True)
            (hwrt_pso / "hwrt.pso").write_bytes(b"h" * 64)
            run_dir = repo / "local" / "run"
            run_dir.mkdir(parents=True, exist_ok=True)
            (run_dir / "warm-hwrt.log").write_text(
                "99867 pipelines known, 0 made before (2222222222222222), 0 bad\n",
                encoding="utf-8",
            )
            record_completed_step_stamp(repo, "warm", doc=hwrt_doc)
            hwrt_ready = inspect_readiness(repo, hwrt_doc, expected_source_id="0123456789abcdef")
            self.assertFalse(hwrt_ready.shaders_stale)
            self.assertFalse(hwrt_ready.warm_stale)
            self.assertEqual(hwrt_ready.missing_prepare_steps, [])

            # Both standard and HWRT pipeline folders are protected for this checkout!
            protected = protected_pipeline_folders_for_checkout(repo)
            self.assertIn("native-shadow-bounds-1-1111111111111111", protected)
            self.assertIn("native-shadow-bounds-1-2222222222222222", protected)
            self.assertEqual(hwrt_ready.cache.prunable_folders, [])

            # 5. Toggling back to standard mode is immediately ready with zero re-work.
            hwrt_doc.save_changes({"VICTORY_HW_RT": None})
            back_std_doc = RunConfDocument.load(repo)
            back_std = inspect_readiness(repo, back_std_doc, expected_source_id="0123456789abcdef")
            self.assertFalse(back_std.hwrt_enabled)
            self.assertFalse(back_std.shaders_stale)
            self.assertFalse(back_std.warm_stale)
            self.assertEqual(back_std.missing_prepare_steps, [])
            assert back_std.cache.active_folder is not None
            self.assertEqual(back_std.cache.active_folder.key_hash, "1111111111111111")

            # 6. When run.conf.default sets VICTORY_HW_RT=1 (new default), an unset or blank
            #    run.conf automatically resolves HWRT mode, while explicit VICTORY_HW_RT=0
            #    selects the software-RT fallback cleanly.
            (repo / "run.conf.default").write_text(
                "VICTORY_HW_RT=1\nVICTORY_HW_RT_LIFT=1\nVICTORY_HDR=\n",
                encoding="utf-8",
            )
            (repo / "run.conf").write_text(f"GAME={game}\nVICTORY_HW_RT=\n", encoding="utf-8")
            default_hwrt_doc = RunConfDocument.load(repo)
            default_hwrt_rep = inspect_readiness(repo, default_hwrt_doc, expected_source_id="0123456789abcdef")
            self.assertTrue(default_hwrt_rep.hwrt_enabled)
            self.assertFalse(default_hwrt_rep.shaders_stale)
            self.assertFalse(default_hwrt_rep.warm_stale)

            default_hwrt_doc.save_changes({"VICTORY_HW_RT": "0"})
            fallback_doc = RunConfDocument.load(repo)
            fallback_rep = inspect_readiness(repo, fallback_doc, expected_source_id="0123456789abcdef")
            self.assertFalse(fallback_rep.hwrt_enabled)
            self.assertEqual(fallback_rep.missing_prepare_steps, [])

    def test_hdr_surface_warning_clears_with_wayland_or_gamescope_hdr(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            repo = root / "repo"
            game = root / "game"
            repo.mkdir()
            game.mkdir()
            (game / "game_scarlett_master.exe").write_bytes(b"game")
            (repo / "run.conf.default").write_text("VICTORY_HDR=\nVICTORY_WAYLAND=\n", encoding="utf-8")
            (repo / "run.conf").write_text(f"GAME={game}\nVICTORY_HDR=1\n", encoding="utf-8")

            # Without Native Wayland or Gamescope HDR, readiness advises enabling an HDR surface.
            doc = RunConfDocument.load(repo)
            rep = inspect_readiness(repo, doc)
            self.assertTrue(rep.hdr_enabled)
            self.assertTrue(rep.hdr_missing_surface)
            hdr_items = [item for item in rep.items if item.step_id == "enable_wayland_for_hdr"]
            self.assertEqual(len(hdr_items), 1)
            self.assertEqual(hdr_items[0].status, StepStatus.WARNING)
            self.assertNotIn("enable_wayland_for_hdr", rep.missing_prepare_steps)

            # Enabling VICTORY_WAYLAND=1 clears the missing-surface warning.
            (repo / "run.conf").write_text(f"GAME={game}\nVICTORY_HDR=1\nVICTORY_WAYLAND=1\n", encoding="utf-8")
            doc_wl = RunConfDocument.load(repo)
            rep_wl = inspect_readiness(repo, doc_wl)
            self.assertTrue(rep_wl.hdr_enabled)
            self.assertTrue(rep_wl.wayland_enabled)
            self.assertFalse(rep_wl.hdr_missing_surface)
            self.assertFalse(any(item.step_id == "enable_wayland_for_hdr" for item in rep_wl.items))

            # Gamescope --hdr-enabled also satisfies the HDR surface requirement.
            (repo / "run.conf").write_text(f"GAME={game}\nVICTORY_HDR=1\n", encoding="utf-8")
            doc_gs = RunConfDocument.load(repo)
            rep_gs = inspect_readiness(repo, doc_gs, gamescope_hdr=True)
            self.assertTrue(rep_gs.hdr_enabled)
            self.assertFalse(rep_gs.hdr_missing_surface)
            self.assertFalse(any(item.step_id == "enable_wayland_for_hdr" for item in rep_gs.items))

    def test_portal_game_dir_rejected_and_mesa_inst_stamp_avoids_mtime_false_stale(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            repo = root / "repo"
            repo.mkdir()
            (repo / "run.conf.default").write_text("VICTORY_FSR=\n", encoding="utf-8")
            (repo / "patches").mkdir()
            (repo / "patches" / "mesa.patch").write_bytes(b"mesa-patch")
            (repo / "setup.sh").write_text(
                'MESA=(https://example/mesa deadbeef)\nRADV_BUILD_ID=(abc12345 0000000000000000)\n',
                encoding="utf-8",
            )
            # Sandbox-only /run/flatpak/doc/... path is always rejected (#950).
            (repo / "run.conf").write_text("GAME=/run/flatpak/doc/deadbeef/game\n", encoding="utf-8")
            doc_portal = RunConfDocument.load(repo)
            rep_portal = inspect_readiness(repo, doc_portal, game_dir_valid=True)
            self.assertFalse(rep_portal.game_dir_valid)

            # Host-verified game_dir_valid=True overrides sandbox Path.is_file() miss.
            (repo / "run.conf").write_text("GAME=/mnt/external/game\n", encoding="utf-8")
            doc_host = RunConfDocument.load(repo)
            rep_host = inspect_readiness(repo, doc_host, game_dir_valid=True)
            self.assertTrue(rep_host.game_dir_valid)

            # Mesa `.um-stamp` clears false staleness even when `meson install` preserved an older .so mtime.
            mesa_git = repo / "deps" / "mesa" / ".git"
            mesa_git.mkdir(parents=True)
            mesa_inst = repo / "deps" / "mesa-inst"
            icd_dir = mesa_inst / "share" / "vulkan" / "icd.d"
            icd_dir.mkdir(parents=True)
            custom_lib = mesa_inst / "custom-lib" / "libvulkan_radeon.so"
            custom_lib.parent.mkdir(parents=True)
            custom_lib.write_bytes(b"radv")
            (icd_dir / "radeon_icd.x86_64.json").write_text(
                json.dumps({"ICD": {"library_path": str(custom_lib)}}),
                encoding="utf-8",
            )
            stamp = compute_patch_stamp(repo, "mesa", "deadbeef")
            (mesa_git / "um-stamp").write_text(stamp + "\n", encoding="utf-8")
            os.utime(custom_lib, (1_700_000_000, 1_700_000_000))
            os.utime(mesa_git / "um-stamp", (1_700_000_500, 1_700_000_500))
            # Without `.um-stamp`, mtime check flags stale.
            rep_stale = inspect_readiness(repo, doc_host, game_dir_valid=True)
            self.assertTrue(rep_stale.mesa_stale)
            # With matching `deps/mesa-inst/.um-stamp`, Mesa is cleanly up to date.
            (mesa_inst / ".um-stamp").write_text(stamp + "\n", encoding="utf-8")
            rep_fresh = inspect_readiness(repo, doc_host, game_dir_valid=True)
            self.assertFalse(rep_fresh.mesa_stale)

    def test_fast_start_early_warmed_readiness_summary(self) -> None:
        from unittest import mock

        with tempfile.TemporaryDirectory() as tmp:
            repo = Path(tmp) / "repo"
            repo.mkdir()
            (repo / "run.conf.default").write_text("VICTORY_HW_RT=0\n", encoding="utf-8")
            (repo / "run.conf").write_text("GAME=/game\nVICTORY_HW_RT=0\n", encoding="utf-8")
            (repo / "config").mkdir()
            (repo / "config" / "early-pipelines.seed.txt").write_text(
                "00000000000000000000000000000001\n00000000000000000000000000000002\n",
                encoding="utf-8",
            )
            pipes = repo / "local" / "cache" / "pipelines"
            active = pipes / "native-shadow-bounds-1-1234567890abcdef" / "00"
            active.mkdir(parents=True)
            for idx in (1, 2):
                (active / f"0000000000000000000000000000000{idx}.pso").write_bytes(b"x" * 128)
            # Simulate a full ~10 MiB+ known-pipelines catalog where only early subset is warmed.
            known_bin = pipes / "known-pipelines.bin"
            with known_bin.open("wb") as fh:
                fh.truncate(12_000_000)

            doc = RunConfDocument.load(repo)
            with mock.patch(
                "victory_launcher.core.readiness.detect_warm_rest_status",
                return_value=(False, ""),
            ):
                rep = inspect_readiness(repo, doc, game_dir_valid=True)
            warm_item = next(item for item in rep.items if item.step_id == "warm")
            self.assertEqual(warm_item.status, StepStatus.OK)
            self.assertIn("Ready (fast start)", warm_item.summary)

            with mock.patch(
                "victory_launcher.core.readiness.detect_warm_rest_status",
                return_value=(True, " (12,000/93,000)"),
            ):
                rep_bg = inspect_readiness(repo, doc, game_dir_valid=True)
            warm_bg = next(item for item in rep_bg.items if item.step_id == "warm")
            self.assertEqual(warm_bg.status, StepStatus.OK)
            self.assertIn("background tail warming active (12,000/93,000)", warm_bg.summary)

    def test_xess_readiness_command_and_stale_pin(self) -> None:
        from victory_launcher.core.version_control import detect_changed_setup_steps

        with tempfile.TemporaryDirectory() as tmp:
            repo = Path(tmp) / "repo"
            repo.mkdir()
            good_bytes = b"fake-libxess-v3.0.2"
            good_hash = hashlib.sha256(good_bytes).hexdigest()
            (repo / "setup.sh").write_text(
                f"XESS=(https://example.invalid/libxess.dll {good_hash})\n",
                encoding="utf-8",
            )
            (repo / "run.conf.default").write_text(
                "VICTORY_FSR=\nVICTORY_XESS=\nVICTORY_XESS_HOST=\n",
                encoding="utf-8",
            )
            (repo / "run.conf").write_text("GAME=/game\n", encoding="utf-8")

            cmd = setup_script_command(repo, ["xess"])
            self.assertEqual(cmd.argv, ("bash", str(repo / "setup.sh"), "xess"))
            self.assertEqual(
                detect_changed_setup_steps([], setup_sh_diff="+XESS=(url newhash)\n"),
                ["xess"],
            )

            # Optional when neither requested nor installed.
            doc_off = RunConfDocument.load(repo)
            rep_off = inspect_readiness(repo, doc_off, game_dir_valid=True)
            xess_off = next(item for item in rep_off.items if item.step_id == "xess")
            self.assertEqual(xess_off.status, StepStatus.OPTIONAL)
            self.assertNotIn("xess", rep_off.missing_prepare_steps)

            # Needs action when requested via VICTORY_XESS and DLL is missing.
            (repo / "run.conf").write_text("GAME=/game\nVICTORY_XESS=quality\n", encoding="utf-8")
            doc_on = RunConfDocument.load(repo)
            rep_missing = inspect_readiness(repo, doc_on, game_dir_valid=True)
            xess_missing = next(item for item in rep_missing.items if item.step_id == "xess")
            self.assertEqual(xess_missing.status, StepStatus.NEEDS_ACTION)
            self.assertIn("xess", rep_missing.missing_prepare_steps)

            # Matching DLL marks OK and clears missing_prepare_steps.
            dll_path = repo / "deps" / "xess" / "libxess.dll"
            dll_path.parent.mkdir(parents=True)
            dll_path.write_bytes(good_bytes)
            rep_ok = inspect_readiness(repo, doc_on, game_dir_valid=True)
            xess_ok = next(item for item in rep_ok.items if item.step_id == "xess")
            self.assertEqual(xess_ok.status, StepStatus.OK)
            self.assertNotIn("xess", rep_ok.missing_prepare_steps)

            # Hash mismatch flags stale even when not explicitly requested.
            dll_path.write_bytes(b"outdated-libxess")
            rep_stale = inspect_readiness(repo, doc_off, game_dir_valid=True)
            xess_stale = next(item for item in rep_stale.items if item.step_id == "xess")
            self.assertEqual(xess_stale.status, StepStatus.NEEDS_ACTION)
            self.assertTrue(rep_stale.xess_stale)
            self.assertIn("xess", rep_stale.missing_prepare_steps)

    def test_xefg_and_apex_nr_readiness_commands_and_stale_pins(self) -> None:
        from victory_launcher.core.version_control import detect_changed_setup_steps

        with tempfile.TemporaryDirectory() as tmp:
            repo = Path(tmp) / "repo"
            repo.mkdir()
            fg_bytes = b"fake-libxess-fg"
            xell_bytes = b"fake-libxell"
            apex_bytes = b"fake-nvngx-dlssg"
            fg_hash = hashlib.sha256(fg_bytes).hexdigest()
            xell_hash = hashlib.sha256(xell_bytes).hexdigest()
            apex_hash = hashlib.sha256(apex_bytes).hexdigest()
            (repo / "setup.sh").write_text(
                f"XEFG_DLL=(https://example.invalid/libxess_fg.dll {fg_hash})\n"
                f"XELL_DLL=(https://example.invalid/libxell.dll {xell_hash})\n"
                f"APEX_NR=(https://example.invalid/anr.zip {'a' * 64})\n"
                f"APEX_NR_DLL_SHA={apex_hash}\n",
                encoding="utf-8",
            )
            (repo / "run.conf.default").write_text(
                "VICTORY_FSR=\nVICTORY_FRAMEGEN_PROVIDER=\nVICTORY_FRAMEGEN_MULTIPLIER=2\n"
                "VICTORY_FIDELITYFX_FRAMEGEN=0\n",
                encoding="utf-8",
            )
            (repo / "run.conf").write_text("GAME=/game\n", encoding="utf-8")

            self.assertEqual(
                setup_script_command(repo, ["xefg"]).argv,
                ("bash", str(repo / "setup.sh"), "xefg"),
            )
            self.assertEqual(
                setup_script_command(repo, ["apex-nr"]).argv,
                ("bash", str(repo / "setup.sh"), "apex-nr"),
            )
            self.assertEqual(
                detect_changed_setup_steps([], setup_sh_diff="+XEFG_DLL=(u h)\n+APEX_NR_DLL_SHA=abc\n"),
                ["xefg", "apex-nr"],
            )

            # Both optional when off and not installed.
            doc_off = RunConfDocument.load(repo)
            rep_off = inspect_readiness(repo, doc_off, game_dir_valid=True)
            self.assertEqual(next(i for i in rep_off.items if i.step_id == "xefg").status, StepStatus.OPTIONAL)
            self.assertEqual(next(i for i in rep_off.items if i.step_id == "apex-nr").status, StepStatus.OPTIONAL)
            self.assertNotIn("xefg", rep_off.missing_prepare_steps)
            self.assertNotIn("apex-nr", rep_off.missing_prepare_steps)

            # Selecting xefg demands setup.sh xefg (not fsr4).
            (repo / "run.conf").write_text(
                "GAME=/game\nVICTORY_FRAMEGEN_PROVIDER=xefg\n",
                encoding="utf-8",
            )
            doc_xefg = RunConfDocument.load(repo)
            rep_xefg_miss = inspect_readiness(repo, doc_xefg, game_dir_valid=True)
            self.assertTrue(rep_xefg_miss.xefg_requested)
            self.assertFalse(rep_xefg_miss.framegen_requested)
            self.assertIn("xefg", rep_xefg_miss.missing_prepare_steps)
            self.assertEqual(next(i for i in rep_xefg_miss.items if i.step_id == "xefg").status, StepStatus.NEEDS_ACTION)

            # Installing matching XeFG DLLs marks OK; mutating libxell marks stale.
            xefg_dir = repo / "deps" / "xefg"
            xefg_dir.mkdir(parents=True)
            (xefg_dir / "libxess_fg.dll").write_bytes(fg_bytes)
            (xefg_dir / "libxell.dll").write_bytes(xell_bytes)
            rep_xefg_ok = inspect_readiness(repo, doc_xefg, game_dir_valid=True)
            self.assertEqual(next(i for i in rep_xefg_ok.items if i.step_id == "xefg").status, StepStatus.OK)
            self.assertNotIn("xefg", rep_xefg_ok.missing_prepare_steps)
            (xefg_dir / "libxell.dll").write_bytes(b"stale")
            rep_xefg_stale = inspect_readiness(repo, doc_off, game_dir_valid=True)
            self.assertTrue(rep_xefg_stale.xefg_stale)
            self.assertIn("xefg", rep_xefg_stale.missing_prepare_steps)

            # Selecting apex demands setup.sh apex-nr, marks OK once installed, and detects stale DLL.
            (repo / "run.conf").write_text(
                "GAME=/game\nVICTORY_FRAMEGEN_PROVIDER=apex\nVICTORY_FRAMEGEN_MULTIPLIER=4\n",
                encoding="utf-8",
            )
            doc_apex = RunConfDocument.load(repo)
            rep_apex_miss = inspect_readiness(repo, doc_apex, game_dir_valid=True)
            self.assertTrue(rep_apex_miss.apex_requested)
            self.assertIn("apex-nr", rep_apex_miss.missing_prepare_steps)

            apex_dir = repo / "deps" / "apex-nr" / "Apex Neural Rendering FG" / "dlssg"
            apex_dir.mkdir(parents=True)
            (apex_dir / "nvngx_dlssg.dll").write_bytes(apex_bytes)
            (apex_dir / "nr_fg.ini").write_text("build = user\n", encoding="utf-8")
            rep_apex_ok = inspect_readiness(repo, doc_apex, game_dir_valid=True)
            self.assertEqual(next(i for i in rep_apex_ok.items if i.step_id == "apex-nr").status, StepStatus.OK)
            self.assertNotIn("apex-nr", rep_apex_ok.missing_prepare_steps)

            (apex_dir / "nvngx_dlssg.dll").write_bytes(b"outdated")
            rep_apex_stale = inspect_readiness(repo, doc_off, game_dir_valid=True)
            self.assertTrue(rep_apex_stale.apex_stale)
            self.assertIn("apex-nr", rep_apex_stale.missing_prepare_steps)

    def test_returning_from_unstable_to_main_does_not_loop_shaders_stale(self) -> None:
        """Regression test: returning to main after unstable leaves newer unstable VSH2 files in
        local/cache/shaders/. Running `./run.sh shaders` on main hits the older main VSH2 files
        without rewriting their mtimes; readiness must still see main's set and clear staleness.
        """
        from victory_launcher.core.cache_status import detect_hwrt_shader_log_mtime
        from victory_launcher.core.readiness import (
            inspect_shader_cache_sources,
            read_translated_shader_sets,
        )

        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            repo = root / "repo"
            game = root / "game"
            repo.mkdir()
            game.mkdir()
            (game / "game_scarlett_master.exe").write_bytes(b"MZ")
            (repo / "run.conf.default").write_text("VICTORY_HW_RT=1\n", encoding="utf-8")
            (repo / "run.conf").write_text(f"GAME={game}\nVICTORY_HW_RT=1\n", encoding="utf-8")
            (repo / "setup.sh").write_text(
                "MESA=(https://example.invalid/mesa.git mesa-26.3.1)\n"
                "RADV_BUILD_ID=(aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa 1111111111111111)\n"
                "VKD3D=(https://example.invalid/vkd3d deadbeef)\n",
                encoding="utf-8",
            )
            (repo / "patches").mkdir()
            (repo / "patches" / "mesa.patch").write_text("m\n", encoding="utf-8")
            (repo / "patches" / "vkd3d.patch").write_text("v\n", encoding="utf-8")
            (repo / "deps" / "msvc" / "VC").mkdir(parents=True)
            (repo / "deps" / "dxc").mkdir(parents=True)
            (repo / "deps" / "dxc" / "dxil.dll").write_bytes(b"dxc")
            (repo / "deps" / "dxgi.dll").write_bytes(b"dxgi")
            (repo / "deps" / "d3d11.dll").write_bytes(b"d3d11")
            (repo / "deps" / "d3dcompiler_47.dll").write_bytes(b"d3dcomp")
            (repo / "deps" / "mesa-inst" / "share" / "vulkan" / "icd.d").mkdir(parents=True)
            (repo / "deps" / "mesa-inst" / "share" / "vulkan" / "icd.d" / "radeon_icd.x86_64.json").write_text("{}", encoding="utf-8")
            sys32 = repo / "local" / "prefix" / "drive_c" / "windows" / "system32"
            sys32.mkdir(parents=True)
            (sys32 / "d3d12.dll").write_bytes(b"vkd3d")
            (sys32 / "dxgi.dll").write_bytes(b"dxgi")
            (sys32 / "d3d11.dll").write_bytes(b"d3d11")
            (sys32 / "d3dcompiler_47.dll").write_bytes(b"d3dcomp")
            rel_dir = repo / "target" / "x86_64-pc-windows-msvc" / "release"
            rel_dir.mkdir(parents=True)
            (rel_dir / "victory.exe").write_bytes(b"MZ")
            (rel_dir / "victory.source").write_text("0123456789abcdef\n", encoding="utf-8")

            src = repo / "crates" / "victory-shader" / "src"
            (src / "emit").mkdir(parents=True)
            (repo / "crates" / "victory-gpu" / "src" / "pipeline").mkdir(parents=True)
            (src / "lib.rs").write_text("pub const TRANSLATOR_VERSION: u32 = 20;\n", encoding="utf-8")
            (src / "emit" / "shader.rs").write_text("pub const RECORDS_REVISION: u32 = 10;\n", encoding="utf-8")
            (repo / "crates" / "victory-gpu" / "src" / "pipeline" / "known.rs").write_text(
                'pub const SHADOW_REVISION: &str = "shadow-bounds-1";\nconst DESCRIPTOR_ABI: u32 = 1;\n',
                encoding="utf-8",
            )

            def _set_branch(fork_rev: int, body: str) -> str:
                (src / "fork.rs").write_text(
                    f"pub const FORK_TRANSLATOR_REVISION: u32 = {fork_rev};\n",
                    encoding="utf-8",
                )
                (src / "emit" / "opt.rs").write_text(body, encoding="utf-8")
                return compute_shader_source_hash(repo)

            def _write_vsh2_batch(prefix: str, source_hash: str, count: int, mtime: float) -> None:
                payload = b"VSH2" + struct.pack("<I", 32) + source_hash.encode("ascii") + b"\x00" * 16
                for bucket in ("00", "01", "02", "03"):
                    shard = repo / "local" / "cache" / "shaders" / bucket
                    shard.mkdir(parents=True, exist_ok=True)
                    for i in range(count):
                        p = shard / f"{prefix}_{i:04d}"
                        p.write_bytes(payload)
                        os.utime(p, (mtime, mtime))

            # 1. User plays on main (fork 15) and translates main's shaders at T1.
            h_main = _set_branch(15, "pub fn opt() -> u32 { 15 }\n")
            _write_vsh2_batch("main", h_main, 20, 1_700_000_100.0)
            pso_main = repo / "local" / "cache" / "pipelines" / "native-shadow-bounds-1-aaaaaaaaaaaaaaaa" / "00"
            pso_main.mkdir(parents=True)
            (pso_main / "p.pso").write_bytes(b"m" * 64)
            doc = RunConfDocument.load(repo)
            record_completed_step_stamp(repo, "shaders", doc=doc)
            record_completed_step_stamp(repo, "warm", doc=doc)
            rep_main_init = inspect_readiness(repo, doc, expected_source_id="0123456789abcdef")
            self.assertFalse(rep_main_init.shaders_stale)
            self.assertFalse(rep_main_init.warm_stale)

            # 2. User switches to unstable (fork 20) and translates newer unstable shaders at T2 > T1.
            snapshot_stamps_before_checkout(repo, rep_main_init, doc=doc, now=1_700_000_200.0)
            h_unstable = _set_branch(20, "pub fn opt() -> u32 { 20 }\n")
            self.assertNotEqual(h_main, h_unstable)
            # Before running unstable shaders, unstable is stale (only h_main exists on disk).
            rep_unstable_before = inspect_readiness(repo, doc, expected_source_id="0123456789abcdef")
            self.assertTrue(rep_unstable_before.shaders_stale)
            # Write 20 newer unstable files per bucket (more than old top-8 window!).
            _write_vsh2_batch("unstable", h_unstable, 20, 1_700_000_300.0)
            pso_unstable = repo / "local" / "cache" / "pipelines" / "native-shadow-bounds-1-bbbbbbbbbbbbbbbb" / "00"
            pso_unstable.mkdir(parents=True)
            (pso_unstable / "p.pso").write_bytes(b"u" * 64)
            record_completed_step_stamp(repo, "shaders", doc=doc)
            record_completed_step_stamp(repo, "warm", doc=doc)
            rep_unstable_ok = inspect_readiness(repo, doc, expected_source_id="0123456789abcdef")
            self.assertFalse(rep_unstable_ok.shaders_stale)

            # 3. User switches back to main! Unstable files are still strictly newer on disk.
            snapshot_stamps_before_checkout(repo, rep_unstable_ok, doc=doc, now=1_700_000_400.0)
            self.assertEqual(_set_branch(15, "pub fn opt() -> u32 { 15 }\n"), h_main)
            newest, observed = inspect_shader_cache_sources(repo, target_source=h_main)
            self.assertEqual(newest, h_unstable)
            self.assertIn(h_main, observed)
            self.assertIn(h_unstable, observed)

            # Even without re-running shaders, main's known set is still intact on disk.
            rep_back_main = inspect_readiness(repo, doc, expected_source_id="0123456789abcdef")
            self.assertFalse(rep_back_main.shaders_stale)
            self.assertNotIn("shaders", rep_back_main.missing_prepare_steps)

            # 4. Also test when main had NO prior stamp (e.g. old launcher / cleared stamps):
            #    running `./run.sh shaders` on main hits T1 files without touching their mtimes,
            #    records main's stamp, and MUST clear shaders_stale permanently.
            save_cache_stamps(repo, LauncherCacheStamps(checkout_changed_at=1_700_000_400.0))
            rep_unstamped = inspect_readiness(repo, doc, expected_source_id="0123456789abcdef")
            self.assertTrue(rep_unstamped.shaders_stale)  # HWRT not yet verified for main
            record_completed_step_stamp(repo, "shaders", doc=doc)
            rep_after_shaders = inspect_readiness(repo, doc, expected_source_id="0123456789abcdef")
            self.assertFalse(rep_after_shaders.shaders_stale)
            self.assertNotIn("shaders", rep_after_shaders.missing_prepare_steps)

            # 5. Test `.translated-sets` marker written by `victory shaders` + new log line.
            save_cache_stamps(repo, LauncherCacheStamps(checkout_changed_at=1_700_000_400.0))
            marker = repo / "local" / "cache" / "shaders" / ".translated-sets"
            marker.write_text(
                f"v1 {h_unstable} hwrt 20 20 10 26100 1700000300\n"
                f"v1 {h_main} hwrt 20 15 10 26062 1700000500\n",
                encoding="utf-8",
            )
            self.assertEqual(read_translated_shader_sets(repo)[(h_main, "hwrt")], 26062)
            rep_marker = inspect_readiness(repo, doc, expected_source_id="0123456789abcdef")
            self.assertFalse(rep_marker.shaders_stale)

            # Dotfile `.translated-sets` does not count as a VSH2 file, and if main's VSH2 files
            # are genuinely deleted/pruned, staleness MUST be flagged again even if the marker remains.
            for bucket in ("00", "01", "02", "03"):
                for p in (repo / "local" / "cache" / "shaders" / bucket).glob("main_*"):
                    p.unlink()
            rep_pruned = inspect_readiness(repo, doc, expected_source_id="0123456789abcdef")
            self.assertTrue(rep_pruned.shaders_stale)

            # 6. Verify `detect_hwrt_shader_log_mtime` matches the new `victory shaders` translator line.
            run_dir = repo / "local" / "run"
            run_dir.mkdir(parents=True, exist_ok=True)
            slog = run_dir / "shaders-20261211-160000.log"
            slog.write_text(
                f"26062 shaders in the cache, 0 do not translate, 2 s\n"
                f"translator   source={h_main} version=20 fork=15 hw_rt=hwrt\n",
                encoding="utf-8",
            )
            self.assertGreater(
                detect_hwrt_shader_log_mtime(repo, expected_source=h_main, hwrt_mode="hwrt"),
                0.0,
            )
            self.assertEqual(
                detect_hwrt_shader_log_mtime(repo, expected_source=h_unstable, hwrt_mode="hwrt"),
                0.0,
            )

            # 7. Verify legacy `victory shaders` logs (before `.translated-sets` / translator summary)
            # are still recognized via the host HWRT line, while a mismatched translator summary is NOT
            # overridden by that legacy line.
            slog.write_text(
                "2026-12-11T16:51:45.715275Z  INFO victory_gpu::host: the ray-tracing node test by the card's own instruction on=true\n"
                f"translator   source={h_main} version=20 fork=15 hw_rt=hwrt\n",
                encoding="utf-8",
            )
            self.assertEqual(
                detect_hwrt_shader_log_mtime(repo, expected_source=h_unstable, hwrt_mode="hwrt"),
                0.0,
            )
            slog.write_text(
                "\x1b[2m2026-12-11T16:51:45.715275Z\x1b[0m \x1b[32m INFO\x1b[0m "
                "\x1b[2mvictory_gpu::host\x1b[0m\x1b[2m:\x1b[0m the ray-tracing node test by the card's "
                "own instruction \x1b[3mon\x1b[0m\x1b[2m=\x1b[0mtrue\n"
                "25694 shaders in the cache, 195 do not translate, 122 s\n",
                encoding="utf-8",
            )
            self.assertGreater(
                detect_hwrt_shader_log_mtime(repo, expected_source=h_unstable, hwrt_mode="hwrt"),
                0.0,
            )

    def test_parse_missing_host_session_env_fills_only_missing_safe_keys(self) -> None:
        probe_out = "\n".join(
            [
                "CUR:WAYLAND_DISPLAY=wayland-1",
                "---SYSTEMD---",
                "DISPLAY=:0",
                "WAYLAND_DISPLAY=wayland-0",
                "XAUTHORITY='/run/user/1000/xauth_abc 1'",
                "XDG_SESSION_TYPE=wayland",
                "XDG_CURRENT_DESKTOP=KDE",
                "PATH=/usr/bin",
                "UNRELATED=secret",
            ]
        )
        missing = parse_missing_host_session_env(probe_out)
        self.assertEqual(
            missing,
            {
                "DISPLAY": ":0",
                "XAUTHORITY": "/run/user/1000/xauth_abc 1",
                "XDG_SESSION_TYPE": "wayland",
                "XDG_CURRENT_DESKTOP": "KDE",
            },
        )
        # Sandbox-local Flatpak Xauthority paths must never be forwarded to the host.
        sandbox_out = "---SYSTEMD---\nDISPLAY=:0\nXAUTHORITY=/run/flatpak/Xauthority\n"
        self.assertEqual(parse_missing_host_session_env(sandbox_out), {"DISPLAY": ":0"})

    def test_with_extra_env_preserves_explicit_command_env(self) -> None:
        cmd = HostCommand(argv=("vulkaninfo", "--summary"), env={"DISPLAY": ":2"})
        merged = with_extra_env(cmd, {"DISPLAY": ":0", "WAYLAND_DISPLAY": "wayland-0"})
        self.assertEqual(merged.env, {"DISPLAY": ":2", "WAYLAND_DISPLAY": "wayland-0"})
        self.assertIs(with_extra_env(cmd, {"DISPLAY": ":0"}), cmd)

    def test_command_uses_wine_scope_detects_run_sh_and_nix_wrappers(self) -> None:
        repo = Path("/tmp/VIctory-xmem")
        self.assertTrue(command_uses_wine_scope(run_script_command(repo, "play")))
        self.assertTrue(command_uses_wine_scope(run_script_command(repo, "shaders")))
        self.assertTrue(command_uses_wine_scope(run_script_command(repo, "warm")))
        self.assertTrue(
            command_uses_wine_scope(wrap_nix_shell(run_script_command(repo, "play"), "shell.nix"))
        )
        self.assertTrue(command_uses_wine_scope(HostCommand(argv=("true",)), step_id="shaders"))
        self.assertFalse(command_uses_wine_scope(setup_script_command(repo, ["mesa"]), step_id="mesa"))
        self.assertFalse(command_uses_wine_scope(build_script_command(repo), step_id="build"))
        self.assertFalse(command_uses_wine_scope(git_command(repo, "status")))

    def test_flatpak_run_sync_injects_missing_host_display_env_once(self) -> None:
        launcher_host.reset_host_session_env_cache()
        calls: list[list[str]] = []

        def _fake_run(argv, **kwargs):
            calls.append(list(argv))
            if len(calls) == 1:
                return subprocess.CompletedProcess(
                    argv, 0, "CUR:WAYLAND_DISPLAY=wayland-0\n---SYSTEMD---\nDISPLAY=:0\nWAYLAND_DISPLAY=wayland-0\n", ""
                )
            return subprocess.CompletedProcess(argv, 0, "ok\n", "")

        try:
            with (
                mock.patch.object(launcher_host, "in_flatpak", return_value=True),
                mock.patch.object(launcher_host.subprocess, "run", side_effect=_fake_run),
            ):
                res1 = launcher_host.run_sync(HostCommand(argv=("vulkaninfo", "--summary")))
                res2 = launcher_host.run_sync(HostCommand(argv=("vulkaninfo", "--summary")))
                self.assertEqual(res1.returncode, 0)
                self.assertEqual(res2.returncode, 0)
                # First call probes session env; second and third calls reuse cached fallback.
                self.assertEqual(len(calls), 3)
                self.assertEqual(calls[0], host_session_env_probe_command().to_spawn_argv(in_flatpak=True))
                self.assertIn("--env=DISPLAY=:0", calls[1])
                self.assertNotIn("--env=WAYLAND_DISPLAY=wayland-0", calls[1])
                self.assertIn("--env=DISPLAY=:0", calls[2])
        finally:
            launcher_host.reset_host_session_env_cache()

    def test_streaming_task_is_running_immediately_and_honors_early_terminate(self) -> None:
        # 1. `is_running` must already be True synchronously after `start()`, before Popen finishes.
        popen_entered = threading.Event()
        release_popen = threading.Event()
        exited = threading.Event()
        exit_codes: list[int] = []

        class _FakeProc:
            pid = 99999
            stdout = iter(["hello\n"])

            def poll(self):
                return None

            def wait(self):
                return 0

            def terminate(self):
                pass

        def _slow_popen(*args, **kwargs):
            popen_entered.set()
            release_popen.wait(timeout=5.0)
            return _FakeProc()

        with (
            mock.patch.object(launcher_host, "in_flatpak", return_value=False),
            mock.patch.object(launcher_host.subprocess, "Popen", side_effect=_slow_popen),
        ):
            task = launcher_host.StreamingTask(
                "Test",
                HostCommand(argv=("echo", "hello")),
                on_line=lambda _l: None,
                on_exit=lambda c: (exit_codes.append(c), exited.set()),
            )
            self.assertFalse(task.is_running)
            task.start()
            self.assertTrue(task.is_running)
            self.assertTrue(popen_entered.wait(timeout=2.0))
            self.assertTrue(task.is_running)
            release_popen.set()
            self.assertTrue(exited.wait(timeout=2.0))
            self.assertFalse(task.is_running)
            self.assertEqual(exit_codes, [0])

        # 2. Calling `terminate()` before Popen finishes terminates the spawned process cleanly.
        terminated = threading.Event()
        exited2 = threading.Event()
        exit_codes2: list[int] = []
        popen_entered2 = threading.Event()
        release_popen2 = threading.Event()

        class _TermProc:
            pid = 99998
            stdout = iter([])

            def poll(self):
                return None

            def wait(self):
                return 143

            def terminate(self):
                terminated.set()

        def _slow_popen2(*args, **kwargs):
            popen_entered2.set()
            release_popen2.wait(timeout=5.0)
            return _TermProc()

        with (
            mock.patch.object(launcher_host, "in_flatpak", return_value=True),
            mock.patch.object(launcher_host, "query_missing_host_session_env", return_value={}),
            mock.patch.object(launcher_host.subprocess, "Popen", side_effect=_slow_popen2),
        ):
            task2 = launcher_host.StreamingTask(
                "EarlyTerm",
                HostCommand(argv=("sleep", "10")),
                on_line=lambda _l: None,
                on_exit=lambda c: (exit_codes2.append(c), exited2.set()),
            )
            task2.start()
            self.assertTrue(popen_entered2.wait(timeout=2.0))
            task2.terminate()
            release_popen2.set()
            self.assertTrue(terminated.wait(timeout=2.0))
            self.assertTrue(exited2.wait(timeout=2.0))
            self.assertFalse(task2.is_running)
            self.assertEqual(exit_codes2, [143])

    def test_build_play_wrapper_ordering_and_mangoapp_dedup(self) -> None:
        from victory_launcher.core.commands import build_play_wrapper

        self.assertEqual(build_play_wrapper(), [])
        self.assertEqual(
            build_play_wrapper(use_gamemode=True, use_mangohud=True),
            ["gamemoderun", "mangohud"],
        )
        # Inside Gamescope: gamemoderun wraps gamescope, mangohud runs after `--`
        self.assertEqual(
            build_play_wrapper(["gamescope", "-f", "--"], use_gamemode=True, use_mangohud=True),
            ["gamemoderun", "gamescope", "-f", "--", "mangohud"],
        )
        # When Gamescope already passes --mangoapp, do not append duplicate mangohud
        self.assertEqual(
            build_play_wrapper(
                ["gamescope", "-f", "--mangoapp", "--"],
                use_gamemode=True,
                use_mangohud=True,
                gamescope_has_mangoapp=True,
            ),
            ["gamemoderun", "gamescope", "-f", "--mangoapp", "--"],
        )


if __name__ == "__main__":
    unittest.main()
