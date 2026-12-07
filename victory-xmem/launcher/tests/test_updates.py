"""Unit tests for non-destructive git update checking and fast-forward safety."""

from __future__ import annotations

import unittest
from datetime import UTC, datetime

from victory_launcher.core.updates import (
    UpdateState,
    can_safely_fast_forward,
    classify_update_check,
    parse_ls_remote_sha,
    parse_upstream_ref,
)


class UpdatesTests(unittest.TestCase):
    def test_parse_upstream_and_ls_remote(self) -> None:
        self.assertEqual(parse_upstream_ref("origin/rdna2-3"), ("origin", "rdna2-3"))
        self.assertEqual(parse_upstream_ref("fork/feat/launcher"), ("fork", "feat/launcher"))
        self.assertIsNone(parse_upstream_ref(""))

        sample = (
            "b2d84cc5de5ffb308972f40aca62b29ea48d0a7d\trefs/heads/rdna2-3\n"
            "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\trefs/heads/main\n"
        )
        self.assertEqual(
            parse_ls_remote_sha(sample, "rdna2-3"),
            "b2d84cc5de5ffb308972f40aca62b29ea48d0a7d",
        )

    def test_classify_states(self) -> None:
        now = datetime(2026, 12, 5, 20, 0, tzinfo=UTC)
        sha_a = "b2d84cc5de5ffb308972f40aca62b29ea48d0a7d"
        sha_b = "1234567890abcdef1234567890abcdef12345678"

        up = classify_update_check(
            local_sha=sha_a,
            local_branch="main",
            tracking_ref="fork/main",
            remote_sha=sha_a,
            ls_remote_ok=True,
            checked_at=now,
        )
        self.assertEqual(up.state, UpdateState.UP_TO_DATE)
        self.assertIn("b2d84cc", up.message)

        behind = classify_update_check(
            local_sha=sha_a,
            local_branch="main",
            tracking_ref="origin/rdna2-3",
            remote_sha=sha_b,
            ls_remote_ok=True,
            checked_at=now,
        )
        self.assertEqual(behind.state, UpdateState.UPDATE_AVAILABLE)
        self.assertIn("b2d84cc", behind.message)
        self.assertIn("1234567", behind.message)

        ahead = classify_update_check(
            local_sha=sha_a,
            local_branch="feat/launcher",
            tracking_ref="fork/main",
            remote_sha=sha_b,
            ls_remote_ok=True,
            remote_is_ancestor_of_local=True,
            checked_at=now,
        )
        self.assertEqual(ahead.state, UpdateState.LOCAL_AHEAD)

        offline = classify_update_check(
            local_sha=sha_a,
            local_branch="main",
            tracking_ref="fork/main",
            remote_sha="",
            ls_remote_ok=False,
            ls_remote_error="fatal: unable to access 'https://github.com/...': Could not resolve host: github.com",
            checked_at=now,
        )
        self.assertEqual(offline.state, UpdateState.OFFLINE)

    def test_can_safely_fast_forward(self) -> None:
        ok, _ = can_safely_fast_forward("?? local_notes.txt\n")
        self.assertTrue(ok)
        ok_dirty, msg = can_safely_fast_forward(" M README.md\n?? notes.txt\n")
        self.assertFalse(ok_dirty)
        self.assertIn("1 modified", msg)


if __name__ == "__main__":
    unittest.main()
