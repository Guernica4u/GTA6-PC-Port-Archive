"""Unit tests for Quick Play freedesktop `.desktop` shortcut creation and safety."""

from __future__ import annotations

import tempfile
import unittest
from pathlib import Path

from victory_launcher import config
from victory_launcher.core.desktop_shortcut import (
    MANAGED_MARKER,
    build_quick_play_exec,
    install_quick_play_shortcut,
    quick_play_desktop_path,
    quick_play_shortcut_installed,
    remove_quick_play_shortcut,
)


class DesktopShortcutTests(unittest.TestCase):
    def test_build_exec_flatpak_and_source_handle_spaces(self) -> None:
        repo = Path("/home/user/My Games/VIctory-xmem")
        resolved = str(repo.resolve())
        exec_fp = build_quick_play_exec(repo, in_flatpak=True)
        self.assertIn(f"flatpak run --user {config.APP_ID} --play --repo", exec_fp)
        self.assertIn(f'"{resolved}"', exec_fp)

        exec_src = build_quick_play_exec(
            repo,
            in_flatpak=False,
            python_exe="/usr/bin/python3",
            launcher_dir=repo / "launcher",
        )
        self.assertIn("-m victory_launcher --play --repo", exec_src)
        self.assertIn(f'PYTHONPATH={resolved}/launcher', exec_src.replace('"', ""))

    def test_install_update_remove_and_protect_unmanaged_files(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            xdg = Path(td) / "data"
            repo = Path(td) / "repo"
            repo.mkdir()

            self.assertFalse(quick_play_shortcut_installed(xdg_data_home=str(xdg)))

            res = install_quick_play_shortcut(repo, in_flatpak=True, xdg_data_home=str(xdg))
            self.assertTrue(res.ok)
            assert res.path is not None
            self.assertTrue(res.path.is_file())
            self.assertTrue(quick_play_shortcut_installed(xdg_data_home=str(xdg)))
            text = res.path.read_text(encoding="utf-8")
            self.assertIn(MANAGED_MARKER, text)
            self.assertIn("Categories=Game;", text)

            # Updating existing managed shortcut succeeds.
            res2 = install_quick_play_shortcut(repo, in_flatpak=True, xdg_data_home=str(xdg))
            self.assertTrue(res2.ok)

            # Removing managed shortcut works cleanly.
            rem = remove_quick_play_shortcut(xdg_data_home=str(xdg))
            self.assertTrue(rem.ok)
            self.assertFalse(res.path.exists())

            # Unmanaged file at the same path is refused on both install and remove.
            p = quick_play_desktop_path(xdg_data_home=str(xdg))
            p.parent.mkdir(parents=True, exist_ok=True)
            p.write_text("[Desktop Entry]\nName=Custom\n", encoding="utf-8")
            bad_inst = install_quick_play_shortcut(repo, in_flatpak=True, xdg_data_home=str(xdg))
            self.assertFalse(bad_inst.ok)
            bad_rem = remove_quick_play_shortcut(xdg_data_home=str(xdg))
            self.assertFalse(bad_rem.ok)
            self.assertTrue(p.is_file())

    def test_flatpak_sandbox_xdg_data_home_is_ignored_for_host_applications_dir(self) -> None:
        fake_home = Path("/home/tester")
        sandbox_xdg = "/home/tester/.var/app/io.github.tim_van_oudheusden.Xmemlauncher/data"
        p = quick_play_desktop_path(xdg_data_home=sandbox_xdg, home=fake_home)
        self.assertEqual(p, Path("/home/tester/.local/share/applications/xmemlauncher-quick-play.desktop"))


if __name__ == "__main__":
    unittest.main()
