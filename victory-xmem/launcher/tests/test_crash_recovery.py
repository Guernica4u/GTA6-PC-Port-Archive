"""Unit tests for inline Play crash diagnosis and recovery actions."""

from __future__ import annotations

import unittest

from victory_launcher.core.crash_recovery import CrashKind, diagnose_play_exit


class CrashRecoveryTests(unittest.TestCase):
    def test_clean_exit_or_user_stop_returns_none(self) -> None:
        self.assertIsNone(diagnose_play_exit(0, output_lines=["all good"]))
        self.assertIsNone(
            diagnose_play_exit(
                143,
                stopped_by_user=True,
                output_lines=["=== VIctory Play exited with code 143 ==="],
            )
        )

    def test_exit_53_proton_dll(self) -> None:
        diag = diagnose_play_exit(
            53,
            output_lines=["err:module:import_dll Library Foo.dll not found"],
        )
        assert diag is not None
        self.assertEqual(diag.kind, CrashKind.EXIT_53_PROTON_DLL)
        self.assertIn("53", diag.title)
        self.assertIn("open_settings", [a.action_id for a in diag.actions])

    def test_stale_binary_offers_rebuild_and_run_stale(self) -> None:
        diag = diagnose_play_exit(
            1,
            output_lines=["stop: the game is built from an older version (RUN_STALE=1 to run anyway)"],
        )
        assert diag is not None
        self.assertEqual(diag.kind, CrashKind.STALE_BINARY)
        action_ids = [a.action_id for a in diag.actions]
        self.assertEqual(action_ids, ["rebuild_binary", "run_stale"])

    def test_gpu_reset_in_dmesg_with_mods_offers_safe_mode(self) -> None:
        diag = diagnose_play_exit(
            1,
            output_lines=["Wine exited with code 1"],
            dmesg_text="[drm] Registered 8 planes with drm panic\namdgpu 0000:03:00.0: ring gfx_0.0.0 timeout\n",
            active_mods=("vicehook", "open-all-interiors"),
        )
        assert diag is not None
        self.assertEqual(diag.kind, CrashKind.GPU_RESET_HANG)
        self.assertIn("ring gfx_0.0.0 timeout", diag.evidence)
        self.assertNotIn("drm panic", diag.evidence)
        self.assertEqual(diag.actions[0].action_id, "safe_mode_play")

    def test_oom_sigkill_and_enomem(self) -> None:
        diag = diagnose_play_exit(137, output_lines=["Killed"])
        assert diag is not None
        self.assertEqual(diag.kind, CrashKind.OUT_OF_MEMORY)
        self.assertIn("open_hardware", [a.action_id for a in diag.actions])

        diag2 = diagnose_play_exit(1, dmesg_text="amdgpu: cs ioctl returned -ENOMEM")
        assert diag2 is not None
        self.assertEqual(diag2.kind, CrashKind.OUT_OF_MEMORY)

    def test_watchdog_abort_recognized(self) -> None:
        diag = diagnose_play_exit(
            1,
            log_text="title hang watchdog: stalled at title+0x2215c35\nWine exited with code 1\n",
        )
        assert diag is not None
        self.assertEqual(diag.kind, CrashKind.TITLE_WATCHDOG_HANG)
        self.assertIn("title hang watchdog:", diag.evidence)

    def test_mod_crash_triggers_when_mods_active_and_exception(self) -> None:
        diag = diagnose_play_exit(
            1,
            log_text="Unhandled exception 0xc0000005 at /home/alice/VIctory-xmem/local/mods/foo.asi\n",
            active_mods=("foo-mod",),
            home="/home/alice",
            user="alice",
        )
        assert diag is not None
        self.assertEqual(diag.kind, CrashKind.MOD_CRASH)
        self.assertNotIn("/home/alice", diag.evidence)
        self.assertIn("~/", diag.evidence)
        self.assertEqual(diag.actions[0].action_id, "safe_mode_play")
        self.assertIn("open_mods", [a.action_id for a in diag.actions])

    def test_packs_corrupt_detected(self) -> None:
        diag = diagnose_play_exit(
            1,
            log_text="assertion at title+0x2237178 (appdata0.rpf zero read)\n",
        )
        assert diag is not None
        self.assertEqual(diag.kind, CrashKind.PACKS_CORRUPT)

    def test_generic_crash_prefers_underlying_fault_over_wine_wrapper(self) -> None:
        diag = diagnose_play_exit(
            2,
            log_text="panicked at crates/victory-gpu/src/host.rs:42: boom\nWine exited with code 2\n",
        )
        assert diag is not None
        self.assertEqual(diag.kind, CrashKind.GENERIC_CRASH)
        self.assertIn("panicked at", diag.evidence)
        self.assertNotIn("Wine exited", diag.evidence)


if __name__ == "__main__":
    unittest.main()
