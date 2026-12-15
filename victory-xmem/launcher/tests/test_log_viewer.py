"""Regression tests for FilterableLogView streaming performance and buffer synchronization."""

from __future__ import annotations

import os
import time
import unittest

from victory_launcher.core.log_filter import filter_log_lines

try:
    import gi

    gi.require_version("Gtk", "4.0")
    gi.require_version("Adw", "1")
    from gi.repository import GLib, Gtk

    _GTK_AVAILABLE = bool(os.environ.get("DISPLAY") or os.environ.get("WAYLAND_DISPLAY"))
    if _GTK_AVAILABLE:
        _GTK_AVAILABLE = bool(Gtk.init_check())
except Exception:
    _GTK_AVAILABLE = False


@unittest.skipUnless(_GTK_AVAILABLE, "GTK4 display not available")
class FilterableLogViewTests(unittest.TestCase):
    def _buffer_text(self, view: object) -> str:
        buf = view._buffer  # type: ignore[attr-defined]
        return buf.get_text(buf.get_start_iter(), buf.get_end_iter(), True)

    def test_append_past_max_buffered_lines_stays_fast_unfiltered(self) -> None:
        from victory_launcher.ui.log_viewer import MAX_BUFFERED_LINES, FilterableLogView

        dashboard = FilterableLogView(min_height=180)
        prepare = FilterableLogView(min_height=180)

        # Mirror the ~8,000-line early pipeline preload burst emitted right after clicking Play.
        total = MAX_BUFFERED_LINES + 1500
        lines = [
            (
                f"2026-12-15T19:09:11.{i % 1000:03d}000Z  INFO victory_gpu::pipeline::host: "
                f"loaded cached pipeline #{i:05d} hash={i * 2654435761 & 0xffffffffffffffff:016x} "
                f"kind=graphics layout=root_sig_0x{i & 0xff:02x}\n"
            )
            for i in range(total)
        ]

        t0 = time.monotonic()
        for line in lines:
            dashboard.append_line(line)
            prepare.append_line(line)
            if time.monotonic() - t0 > 3.0:
                self.fail(
                    f"FilterableLogView stalled (>3.0s) while streaming {total} lines past "
                    f"MAX_BUFFERED_LINES={MAX_BUFFERED_LINES}"
                )
        elapsed = time.monotonic() - t0
        self.assertLess(elapsed, 2.0, f"Streaming {total} lines took {elapsed:.2f}s")

        full = dashboard.get_full_text()
        self.assertEqual(self._buffer_text(dashboard), full)
        self.assertEqual(self._buffer_text(prepare), full)
        self.assertIn(f"#{total - 1:05d}", full)
        self.assertNotIn("#00000", full)

    def test_append_with_active_filter_and_search_stays_fast(self) -> None:
        from victory_launcher.ui.log_viewer import MAX_BUFFERED_LINES, FilterableLogView

        view = FilterableLogView(min_height=180)
        view._cat_buttons["warnings"].set_active(True)
        view._search_entry.set_text("slot")
        view._search_entry.emit("search-changed")
        self.assertEqual(view._model.query, "slot")

        total = MAX_BUFFERED_LINES + 600
        t0 = time.monotonic()
        for i in range(total):
            if i % 25 == 0:
                line = f"2026-12-15T19:09:11Z  WARN victory_gpu::device: slot=0x{i:04x} skipped #{i}\n"
            elif i % 30 == 0:
                line = f"2026-12-15T19:09:11Z  WARN victory_gpu::device: unrelated warning #{i}\n"
            elif i % 40 == 0:
                line = f"2026-12-15T19:09:11Z  ERROR victory_gpu::device: failed pipeline #{i}\n"
            else:
                line = f"2026-12-15T19:09:11Z  INFO victory_gpu::pipeline: loaded shader #{i}\n"
            view.append_line(line)
            if time.monotonic() - t0 > 3.0:
                self.fail(
                    f"FilterableLogView stalled (>3.0s) while streaming {total} lines with active filter+search"
                )
        elapsed = time.monotonic() - t0
        self.assertLess(elapsed, 2.0, f"Filtered streaming took {elapsed:.2f}s")

        retained = view.get_full_text().splitlines(keepends=True)
        expected = filter_log_lines(retained, category="warnings", query="slot")
        buf_text = self._buffer_text(view)
        self.assertEqual(buf_text, "".join(expected.lines))
        self.assertNotIn("unrelated warning", buf_text)
        self.assertGreater(expected.warning_count, expected.matched_lines)
        self.assertEqual(
            view._cat_buttons["errors"].get_label(),
            f"Errors ({expected.error_count})" if expected.error_count else "Errors",
        )
        self.assertEqual(
            view._cat_buttons["warnings"].get_label(),
            f"Warnings ({expected.warning_count})" if expected.warning_count else "Warnings",
        )

    def test_unicode_trim_keeps_gtk_buffer_synced(self) -> None:
        from victory_launcher.ui.log_viewer import MAX_BUFFERED_LINES, FilterableLogView

        view = FilterableLogView(min_height=180)
        total = MAX_BUFFERED_LINES + 800
        batch: list[str] = []
        for i in range(total):
            if i % 5 == 0:
                line = f"2026-12-15T19:09:11Z  WARN victory::mods: loading mod — “entry” 🎮 #{i} … · ok\r\n"
            elif i % 11 == 0:
                line = f"2026-12-15T19:09:11Z  ERROR victory::mods: bad byte\x00 #{i}\n"
            else:
                line = f"2026-12-15T19:09:11Z  INFO stats: frame #{i} · 60.0 fps — smooth…\n"
            batch.append(line)
            if len(batch) == 200:
                view.append_lines(batch)
                batch.clear()
        if batch:
            view.append_lines(batch)

        self.assertEqual(self._buffer_text(view), view.get_full_text())
        self.assertIn("Errors (", view._cat_buttons["errors"].get_label())
        self.assertIn("Warnings (", view._cat_buttons["warnings"].get_label())

        # Switch to Warnings filter, append more lines past trim boundary, verify exact sync.
        view._cat_buttons["warnings"].set_active(True)
        extra = [
            (
                f"2026-12-15T19:09:12Z  WARN victory::mods: post-filter — “entry” 🎮 #{i} …\n"
                if i % 3 == 0
                else f"2026-12-15T19:09:12Z  INFO stats: frame #{i} · ok\n"
            )
            for i in range(total, total + 700)
        ]
        view.append_lines(extra)
        retained = view.get_full_text().splitlines(keepends=True)
        expected = filter_log_lines(retained, category="warnings")
        self.assertEqual(self._buffer_text(view), "".join(expected.lines))

    def test_ansi_heavy_burst_does_not_starve_glib_main_loop(self) -> None:
        from victory_launcher.ui.log_viewer import MAX_BUFFERED_LINES, FilterableLogView

        dashboard = FilterableLogView(min_height=180)
        prepare = FilterableLogView(min_height=180)
        total = MAX_BUFFERED_LINES + 1000
        # Mirror tracing_subscriber ANSI SGR escape sequences emitted during pipeline preloading.
        lines = [
            (
                f"\x1b[2m2026-12-15T19:09:11.{i % 1000:03d}000Z\x1b[0m "
                f"\x1b[32m INFO\x1b[0m \x1b[2mvictory_gpu::pipeline::host\x1b[0m\x1b[2m:\x1b[0m "
                f"loaded cached pipeline #{i:05d} hash={i * 2654435761 & 0xffffffffffffffff:016x}\n"
            )
            for i in range(total)
        ]

        loop = GLib.MainLoop()
        t0 = time.monotonic()
        for start in range(0, len(lines), 500):
            batch = lines[start : start + 500]
            dashboard.append_lines(batch)
            prepare.append_lines(batch)

        # Idle callback only fires after GtkTextView finishes its higher-priority layout validation.
        GLib.idle_add(lambda: (loop.quit(), GLib.SOURCE_REMOVE)[1])
        loop.run()
        elapsed = time.monotonic() - t0
        self.assertLess(elapsed, 2.5, f"GtkTextView layout validation starved GLib idle for {elapsed:.2f}s")
        self.assertNotIn("\x1b", self._buffer_text(dashboard))
        self.assertEqual(self._buffer_text(dashboard), dashboard.get_full_text())


if __name__ == "__main__":
    unittest.main()
