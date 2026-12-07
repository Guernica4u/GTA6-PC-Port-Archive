"""Unit tests for the gamescope option catalog and argv builder."""

from __future__ import annotations

import unittest
from pathlib import Path

from victory_launcher.core.commands import run_script_command
from victory_launcher.core.gamescope import (
    CATALOG,
    PRESETS,
    GamescopeOptions,
    apply_preset,
    build_gamescope_argv,
    matching_preset,
    parse_extra_args,
    parse_gamescope_version,
)


class GamescopeTests(unittest.TestCase):
    def test_defaults_are_plain_fullscreen(self) -> None:
        self.assertEqual(build_gamescope_argv(GamescopeOptions()), ["gamescope", "-f", "--"])

    def test_game_resolution_follows_victory_output(self) -> None:
        argv = build_gamescope_argv(GamescopeOptions(), game_output="2560x1440")
        self.assertEqual(argv, ["gamescope", "-w", "2560", "-h", "1440", "-f", "--"])

    def test_all_options(self) -> None:
        opts = GamescopeOptions(
            enabled=True, window_mode="borderless", output_resolution="3840x2160",
            game_resolution="1920x1080", refresh_rate="144", filter="fsr", scaler="fit", sharpness=3,
            hdr=True, adaptive_sync=True, immediate_flips=True, mangoapp=True, grab_cursor=True,
            backend="sdl", extra_args="--rt --xwayland-count 2",
        )
        self.assertEqual(
            build_gamescope_argv(opts, game_output="2560x1440"),
            ["gamescope", "-W", "3840", "-H", "2160", "-w", "1920", "-h", "1080", "-r", "144", "-b",
             "-F", "fsr", "--sharpness", "3", "-S", "fit", "--backend", "sdl", "--hdr-enabled",
             "--adaptive-sync", "--immediate-flips", "--mangoapp", "--force-grab-cursor",
             "--rt", "--xwayland-count", "2", "--"],
        )

    def test_mapping_roundtrip_drops_invalid_values(self) -> None:
        opts = GamescopeOptions.from_mapping(
            {"enabled": 1, "filter": "bogus", "sharpness": 99, "window_mode": "windowed", "unknown": 1}
        )
        self.assertTrue(opts.enabled)
        self.assertEqual(opts.filter, "linear")
        self.assertEqual(opts.sharpness, 20)
        self.assertEqual(opts.window_mode, "windowed")
        self.assertEqual(GamescopeOptions.from_mapping(opts.to_mapping()), opts)
        self.assertEqual(GamescopeOptions.from_mapping(None), GamescopeOptions())

    def test_presets_use_catalog_values_and_are_recognised(self) -> None:
        for preset in PRESETS:
            for key, value in preset.values.items():
                if key in CATALOG:
                    self.assertIn(value, {c.value for c in CATALOG[key]}, (preset.key, key))
            applied = apply_preset(GamescopeOptions(enabled=True), preset.key)
            self.assertEqual(matching_preset(applied), preset.key)
            self.assertTrue(applied.enabled)
        self.assertEqual(matching_preset(GamescopeOptions(filter="nearest")), "custom")

    def test_extra_args_errors(self) -> None:
        self.assertEqual(parse_extra_args(""), ([], ""))
        self.assertTrue(parse_extra_args('--foo "unclosed')[1])
        self.assertTrue(parse_extra_args("--foo -- bar")[1])
        # An unreadable entry is left out of the command rather than breaking it.
        self.assertEqual(build_gamescope_argv(GamescopeOptions(extra_args='"x')), ["gamescope", "-f", "--"])

    def test_play_command_is_wrapped(self) -> None:
        repo = Path("/repo")
        cmd = run_script_command(repo, "play", wrapper=["gamescope", "-f", "--"])
        self.assertEqual(cmd.argv, ("gamescope", "-f", "--", "bash", "/repo/run.sh", "play"))
        with self.assertRaises(ValueError):
            run_script_command(repo, "warm", wrapper=["gamescope", "--"])

    def test_version_parsing(self) -> None:
        self.assertEqual(parse_gamescope_version("gamescope version 3.16.4 (gcc 14.2.1)"), "3.16.4")
        self.assertEqual(parse_gamescope_version("[gamescope] [Info]  console: gamescope version v3.15.9"), "3.15.9")
        self.assertEqual(parse_gamescope_version(""), "")


if __name__ == "__main__":
    unittest.main()
