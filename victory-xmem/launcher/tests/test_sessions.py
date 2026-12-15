"""Unit tests for automatic play-session telemetry history and regression comparison."""

from __future__ import annotations

import tempfile
import unittest
from pathlib import Path

from victory_launcher.core.sessions import (
    compare_sessions,
    format_playtime,
    parse_play_log,
    record_session_metadata,
    scan_play_sessions,
)


_SAMPLE_LOG_1 = """\
Runtime: /home/user/.steam/root/compatibilitytools.d/GE-Proton11-16 | Binary: target/release/victory.exe | RADV_PERFTEST=
2026-12-13T18:00:00.000000Z INFO victory::mods: mod_name=ViceHook.dll path=mods/ViceHook.dll mod loaded
2026-12-13T18:00:10.000000Z INFO stats: frame fps=98.0 frame_ms=10.20 draws=200 dropped=0
2026-12-13T18:00:15.000000Z INFO stats: frame fps=42.0 frame_ms=23.80 draws=5200 dropped=0
2026-12-13T18:00:20.000000Z INFO stats: frame fps=44.0 frame_ms=22.70 draws=5400 dropped=0
2026-12-13T18:00:25.000000Z INFO stats: frame fps=40.0 frame_ms=25.00 draws=5100 dropped=0
2026-12-13T18:00:30.000000Z INFO stats: frame fps=42.0 frame_ms=23.80 draws=5300 dropped=0
2026-12-13T18:00:31.000000Z INFO stats: clock frames=42 frame_ms=23.8 longest_ms=31.0 over100=0 busy_percent=98.0
2026-12-13T18:00:32.000000Z INFO stats: clock frames=41 frame_ms=24.4 longest_ms=32.0 over100=0 busy_percent=99.0
"""

_SAMPLE_LOG_2 = """\
Runtime: /home/user/.steam/root/compatibilitytools.d/GE-Proton11-18 | Binary: target/release/victory.exe | RADV_PERFTEST=
2026-12-14T18:00:00.000000Z INFO victory::mods: mod_name=ViceHook.dll path=mods/ViceHook.dll mod loaded
2026-12-14T18:00:01.000000Z INFO victory::mods: mod_name=ViceNet.asi path=mods/ViceNet.asi mod loaded
2026-12-14T18:00:15.000000Z INFO stats: frame fps=34.0 frame_ms=29.40 draws=5250 dropped=1
2026-12-14T18:00:20.000000Z INFO stats: frame fps=35.0 frame_ms=28.60 draws=5350 dropped=0
2026-12-14T18:00:25.000000Z INFO stats: frame fps=36.0 frame_ms=27.80 draws=5200 dropped=0
2026-12-14T18:00:30.000000Z INFO stats: frame fps=35.0 frame_ms=28.60 draws=5300 dropped=0
2026-12-14T18:00:31.000000Z INFO stats: clock frames=35 frame_ms=28.6 longest_ms=118.0 over100=1 busy_percent=99.0
2026-12-14T18:00:33.000000Z INFO stats: clock frames=34 frame_ms=29.4 longest_ms=42.0 over100=0 busy_percent=99.0
"""


class PlaySessionsTests(unittest.TestCase):
    def test_format_playtime(self) -> None:
        self.assertEqual(format_playtime(45), "45s")
        self.assertEqual(format_playtime(250), "4m 10s")
        self.assertEqual(format_playtime(2280), "38m")
        self.assertEqual(format_playtime(51720), "14h 22m")

    def test_parse_index_cache_and_regression_detection(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            repo = Path(tmp)
            run_dir = repo / "local" / "run"
            run_dir.mkdir(parents=True)
            log1 = run_dir / "play-20261213-180000.log"
            log2 = run_dir / "play-20261214-180000.log"
            log1.write_text(_SAMPLE_LOG_1, encoding="utf-8")
            log2.write_text(_SAMPLE_LOG_2, encoding="utf-8")

            record_session_metadata(
                repo,
                log1.stem,
                {"git_commit": "aaa1111", "upscaler": "FSR 4 Quality", "preset": "high", "rt_mode": "RT On"},
            )
            record_session_metadata(
                repo,
                log2.stem,
                {"git_commit": "bbb2222", "upscaler": "FSR 4 Quality", "preset": "high", "rt_mode": "RT On"},
            )

            summary = scan_play_sessions(repo)
            self.assertEqual(summary.total_sessions, 2)
            self.assertGreater(summary.total_playtime_s, 60.0)
            self.assertEqual(summary.sessions[0].session_id, log2.stem)
            self.assertEqual(summary.sessions[0].mean_fps, 35.0)
            self.assertEqual(summary.sessions[1].mean_fps, 42.0)
            # Log 2 has both over100=1 and a 2.0s clock gap (> 1.4s) -> 2 hitches
            self.assertEqual(summary.sessions[0].hitches, 2)
            self.assertEqual(summary.sessions[0].proton_label, "GE-Proton11-18")
            self.assertIn("ViceNet.asi", summary.sessions[0].mods_loaded)

            # Comparison detects the -7.0 fps regression and lists Commit, Runtime, and Mods changes!
            cmp = summary.latest_comparison
            assert cmp is not None
            self.assertTrue(cmp.is_regression)
            self.assertEqual(cmp.fps_delta, -7.0)
            joined = " | ".join(cmp.changes)
            self.assertIn("aaa1111 → bbb2222", joined)
            self.assertIn("GE-Proton11-16 → GE-Proton11-18", joined)
            self.assertIn("+ViceNet.asi", joined)

            # Second scan reads cleanly from cache with identical results
            summary2 = scan_play_sessions(repo)
            self.assertEqual(summary2.sessions[0].mean_fps, 35.0)
            self.assertEqual(summary2.total_sessions, 2)

            # Menu-only log (draws <= 1000) is excluded from gameplay comparison
            menu_log = run_dir / "play-20261214-190000.log"
            menu_log.write_text(
                "2026-12-14T19:00:00.000000Z INFO stats: frame fps=115.0 frame_ms=8.7 draws=120 dropped=0\n",
                encoding="utf-8",
            )
            s_menu = parse_play_log(menu_log)
            self.assertEqual(s_menu.mean_fps, 0.0)
            self.assertEqual(s_menu.gameplay_s, 0.0)
            cmp_noop = compare_sessions(s_menu, summary.sessions[0])
            self.assertFalse(cmp_noop.is_regression)


if __name__ == "__main__":
    unittest.main()
