"""Unit tests for readiness checks (`victory.source`), host-spawn argv, and distrobox wrapping."""

from __future__ import annotations

import hashlib
import tempfile
import unittest
from pathlib import Path

from victory_launcher.core.commands import (
    HELPER_REJECTED_ARGS,
    PROFILE_DIR_REL,
    build_script_command,
    host_access_granted,
    open_path_command,
    parse_active_scopes,
    parse_distrobox_list,
    profile_dir_path,
    run_script_command,
    setup_script_command,
    stop_scopes_command,
)
from victory_launcher.core.readiness import (
    compute_source_id_from_rev_parse,
    inspect_readiness,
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


if __name__ == "__main__":
    unittest.main()
