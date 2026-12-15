"""Unit tests for log classification, filtering, search, and privacy redaction."""

from __future__ import annotations

import threading
import time
import unittest

from victory_launcher.core.log_filter import (
    IncrementalLogBuffer,
    LogLineBatcher,
    classify_log_line,
    filter_log_lines,
    redact_log_for_sharing,
)


class LogFilterTests(unittest.TestCase):
    def test_classify_and_filter_categories_and_search(self) -> None:
        lines = [
            "=== Starting Build VIctory ===",
            "   Compiling victory v0.1.0 (/home/alice/VIctory-xmem/apps/victory)",
            "warning: unused variable `x`",
            "error[E0425]: cannot find value `foo` in this scope",
            "Runtime: /home/alice/.steam/GE-Proton11-16 | Binary: victory.exe",
            "2026-12-14T18:00:15Z INFO stats: frame fps=42.1 frame_ms=23.7 draws=5200",
            "2026-12-14T18:00:20Z WARN victory::mods: skipped symlink bad.asi",
            "amdgpu: ring gfx_0.0.0 timeout",
        ]
        self.assertIn("build", classify_log_line(lines[1]))
        self.assertIn("warnings", classify_log_line(lines[2]))
        self.assertIn("errors", classify_log_line(lines[3]))
        self.assertIn("game", classify_log_line(lines[5]))
        self.assertIn("errors", classify_log_line(lines[7]))

        res_all = filter_log_lines(lines, category="all")
        self.assertEqual(res_all.total_lines, 8)
        self.assertEqual(res_all.matched_lines, 8)
        self.assertEqual(res_all.error_count, 2)
        self.assertEqual(res_all.warning_count, 2)

        res_err = filter_log_lines(lines, category="errors")
        self.assertEqual(res_err.matched_lines, 2)
        self.assertTrue(all("E0425" in l or "timeout" in l for l in res_err.lines))

        res_game_q = filter_log_lines(lines, category="game", query="fps=42")
        self.assertEqual(res_game_q.matched_lines, 1)
        self.assertIn("fps=42.1", res_game_q.lines[0])

    def test_redact_log_for_sharing_hides_home_and_user(self) -> None:
        raw = "\x1b[31mERROR\x1b[0m failed opening /home/alice/Games/VIctory-xmem/run.conf (user alice)"
        redacted = redact_log_for_sharing(raw, home="/home/alice", user="alice")
        self.assertNotIn("\x1b[", redacted)
        self.assertNotIn("/home/alice", redacted)
        self.assertNotIn("alice", redacted)
        self.assertIn("ERROR", redacted)

    def test_incremental_log_buffer_hysteresis_and_exact_char_trimming(self) -> None:
        buf = IncrementalLogBuffer(max_lines=10, trim_slack=3)
        rendered = ""

        # Append 13 lines (at max_lines + trim_slack -> no trim yet).
        for i in range(13):
            line = f"\x1b[2mline {i:02d}\x1b[0m — “hello” 🎮\x00\n"
            delta = buf.append_lines((line,))
            self.assertFalse(delta.reset_buffer)
            self.assertEqual(delta.trimmed_visible_chars, 0)
            self.assertNotIn("\x1b", delta.appended_text)
            rendered += delta.appended_text
            self.assertEqual(rendered, buf.full_text())
        self.assertEqual(len(buf.full_text().splitlines()), 13)

        # 14th line crosses max_lines + trim_slack (13) -> trims 4 oldest lines down to 10.
        delta = buf.append_lines(("WARN skipped item #13 …\n",))
        self.assertFalse(delta.reset_buffer)
        self.assertGreater(delta.trimmed_visible_chars, 0)
        rendered = rendered[delta.trimmed_visible_chars :] + delta.appended_text
        self.assertEqual(rendered, buf.full_text())
        self.assertEqual(delta.total_lines, 10)
        self.assertEqual(delta.warning_count, 1)
        self.assertNotIn("line 00", rendered)
        self.assertIn("line 04", rendered)

    def test_incremental_log_buffer_filtered_streaming_and_huge_batch(self) -> None:
        buf = IncrementalLogBuffer(max_lines=12, trim_slack=4)
        res = buf.set_filter(category="warnings", query="slot")
        self.assertEqual(res.matched_lines, 0)
        visible = ""

        for i in range(30):
            if i % 3 == 0:
                line = f"WARN slot={i:02d} skipped — “ok”\r\n"
            elif i % 5 == 0:
                line = f"ERROR slot={i:02d} failed\n"
            else:
                line = f"INFO shader #{i:02d} ok\n"
            delta = buf.append_lines((line,))
            if delta.reset_buffer:
                visible = delta.appended_text
            else:
                if delta.trimmed_visible_chars:
                    visible = visible[delta.trimmed_visible_chars :]
                visible += delta.appended_text

            expected = filter_log_lines(
                buf.full_text().splitlines(keepends=True),
                category="warnings",
                query="slot",
            )
            self.assertEqual(visible, "".join(expected.lines))
            self.assertEqual(delta.matched_lines, expected.matched_lines)
            self.assertEqual(delta.error_count, expected.error_count)
            self.assertEqual(delta.warning_count, expected.warning_count)

        # Huge single batch >= max_lines triggers clean reset_buffer=True.
        huge = [f"WARN slot=bulk_{i}\n" for i in range(20)]
        delta = buf.append_lines(huge)
        self.assertTrue(delta.reset_buffer)
        self.assertEqual(delta.total_lines, 12)
        self.assertEqual(delta.matched_lines, 12)
        self.assertEqual(delta.appended_text, "".join(huge[-12:]))

    def test_incremental_log_buffer_streams_10k_lines_quickly(self) -> None:
        buf = IncrementalLogBuffer(max_lines=6000, trim_slack=500)
        lines = [
            f"2026-12-15T19:09:11Z INFO victory_gpu::pipeline::host: loaded #{i:05d}\n"
            for i in range(10000)
        ]
        t0 = time.monotonic()
        for start in range(0, len(lines), 100):
            buf.append_lines(lines[start : start + 100])
        elapsed = time.monotonic() - t0
        self.assertLess(elapsed, 0.5, f"10k batched incremental lines took {elapsed:.3f}s")
        self.assertLessEqual(len(buf.full_text().splitlines()), 6500)

    def test_log_line_batcher_coalesces_and_drains_without_loss(self) -> None:
        batcher = LogLineBatcher()
        # First push schedules a flush; subsequent pushes coalesce until drained.
        self.assertTrue(batcher.push("line 1\n"))
        self.assertFalse(batcher.push("line 2\n"))
        self.assertFalse(batcher.push("line 3\n"))

        batch, has_more = batcher.drain(max_lines=2)
        self.assertEqual(batch, ["line 1\n", "line 2\n"])
        self.assertTrue(has_more)
        # Still scheduled while has_more is True.
        self.assertFalse(batcher.push("line 4\n"))

        batch2, has_more2 = batcher.drain(max_lines=10)
        self.assertEqual(batch2, ["line 3\n", "line 4\n"])
        self.assertFalse(has_more2)

        # Now drained, next push schedules again.
        self.assertTrue(batcher.push("line 5\n"))
        self.assertEqual(batcher.drain_all(), ["line 5\n"])
        self.assertEqual(batcher.drain(), ([], False))

    def test_log_line_batcher_multithreaded_no_dropped_lines(self) -> None:
        batcher = LogLineBatcher()
        total = 5000
        collected: list[str] = []
        done = threading.Event()
        schedule_count = 0

        def _producer() -> None:
            nonlocal schedule_count
            for i in range(total):
                if batcher.push(f"msg-{i}\n"):
                    schedule_count += 1
            done.set()

        t = threading.Thread(target=_producer)
        t.start()
        while not done.is_set():
            chunk, _ = batcher.drain(max_lines=250)
            collected.extend(chunk)
        t.join()
        collected.extend(batcher.drain_all())

        self.assertEqual(len(collected), total)
        self.assertEqual(collected[0], "msg-0\n")
        self.assertEqual(collected[-1], f"msg-{total - 1}\n")
        self.assertLess(schedule_count, total)


if __name__ == "__main__":
    unittest.main()
