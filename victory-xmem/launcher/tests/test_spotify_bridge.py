"""Unit tests for the opt-in Linux PipeWire Spotify Radio bridge helper."""

from __future__ import annotations

import unittest
from pathlib import Path

from victory_launcher.core.spotify_bridge import (
    NOW_PLAYING_REL,
    SpotifyBridgeStatus,
    build_spotify_bridge_command,
    parse_playerctl_metadata,
)


class SpotifyBridgeTests(unittest.TestCase):
    def test_status_and_metadata_parsing(self) -> None:
        st_missing = SpotifyBridgeStatus(
            playerctl_ok=False,
            pactl_ok=True,
            parec_ok=False,
            spotify_mod_installed=True,
            enabled=False,
        )
        self.assertFalse(st_missing.tools_ready)
        self.assertEqual(st_missing.missing_tools, ("playerctl", "parec"))

        st_ok = SpotifyBridgeStatus(
            playerctl_ok=True,
            pactl_ok=True,
            parec_ok=True,
            spotify_mod_installed=True,
            enabled=True,
        )
        self.assertTrue(st_ok.tools_ready)
        self.assertIn("Active on Play", st_ok.summary_text)

        self.assertEqual(
            parse_playerctl_metadata("Playing\tKavinsky\tNightcall\n"),
            ("Playing", "Kavinsky", "Nightcall"),
        )
        self.assertEqual(parse_playerctl_metadata(""), ("Stopped", "", ""))

    def test_bridge_command_targets_repo_now_playing_file(self) -> None:
        repo = Path("/tmp/fake-victory")
        cmd = build_spotify_bridge_command(repo)
        self.assertEqual(cmd.cwd, repo)
        self.assertEqual(cmd.argv[0], "sh")
        self.assertEqual(cmd.argv[-1], str(repo / NOW_PLAYING_REL))


if __name__ == "__main__":
    unittest.main()
