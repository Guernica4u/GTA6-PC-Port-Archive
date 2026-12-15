"""Reusable searchable, category-filterable live log viewer widget with safe redacted copy."""

from __future__ import annotations

from collections.abc import Callable, Sequence

import gi

gi.require_version("Gtk", "4.0")
gi.require_version("Adw", "1")

from gi.repository import Gdk, Gtk

from victory_launcher.core.log_filter import (
    DEFAULT_MAX_BUFFERED_LINES,
    DEFAULT_TRIM_SLACK,
    LOG_CATEGORIES,
    IncrementalLogBuffer,
    LogFilterResult,
    redact_log_for_sharing,
)

MAX_BUFFERED_LINES = DEFAULT_MAX_BUFFERED_LINES
TRIM_SLACK = DEFAULT_TRIM_SLACK


class FilterableLogView(Gtk.Box):
    """Unified filterable + searchable log box with All/Errors/Warnings/Game/Build chips and safe copy."""

    def __init__(
        self,
        *,
        min_height: int = 220,
        on_toast: Callable[[str], None] | None = None,
    ) -> None:
        super().__init__(orientation=Gtk.Orientation.VERTICAL, spacing=8)
        self._on_toast = on_toast
        self._model = IncrementalLogBuffer(max_lines=MAX_BUFFERED_LINES, trim_slack=TRIM_SLACK)
        self._cat_buttons: dict[str, Gtk.ToggleButton] = {}
        self._suppress_cat = False
        self._last_err_label = "Errors"
        self._last_warn_label = "Warnings"
        self._last_match_label = ""
        self._buffer_dirty = False
        self._pending_scroll = False

        # --- Filter chips + Search + Copy controls ---
        toolbar = Gtk.Box(orientation=Gtk.Orientation.HORIZONTAL, spacing=8)
        chips_box = Gtk.Box(orientation=Gtk.Orientation.HORIZONTAL, spacing=4)
        for key, label in LOG_CATEGORIES:
            btn = Gtk.ToggleButton(label=label)
            btn.add_css_class("mods-cat-chip")
            if key == "all":
                btn.set_active(True)
            btn.connect("toggled", self._on_category_toggled, key)
            chips_box.append(btn)
            self._cat_buttons[key] = btn
        toolbar.append(chips_box)

        self._search_entry = Gtk.SearchEntry(placeholder_text="Filter log…", hexpand=True)
        self._search_entry.connect("search-changed", self._on_search_changed)
        toolbar.append(self._search_entry)

        self._match_label = Gtk.Label(label="", valign=Gtk.Align.CENTER)
        self._match_label.add_css_class("dimmed")
        self._match_label.add_css_class("caption")
        toolbar.append(self._match_label)

        copy_redacted_btn = Gtk.Button(
            icon_name="edit-copy-symbolic",
            tooltip_text="Copy Redacted Log (hides home path & username)",
            valign=Gtk.Align.CENTER,
        )
        copy_redacted_btn.add_css_class("flat")
        copy_redacted_btn.connect("clicked", lambda _b: self._copy_visible(redacted=True))
        toolbar.append(copy_redacted_btn)

        clear_btn = Gtk.Button(
            icon_name="edit-clear-all-symbolic",
            tooltip_text="Clear Log",
            valign=Gtk.Align.CENTER,
        )
        clear_btn.add_css_class("flat")
        clear_btn.connect("clicked", lambda _b: self.clear())
        toolbar.append(clear_btn)
        self.append(toolbar)

        # --- Scrolled monospace log frame ---
        frame = Gtk.ScrolledWindow(min_content_height=min_height, vexpand=True)
        frame.add_css_class("log-frame")
        # WrapMode.NONE avoids O(lines * width) Pango word-wrapping spikes on
        # thousands of long engine lines while ScrolledWindow handles horizontal scroll.
        self._view = Gtk.TextView(editable=False, monospace=True, wrap_mode=Gtk.WrapMode.NONE)
        self._view.add_css_class("log-view")
        self._buffer = self._view.get_buffer()
        self._end_mark = self._buffer.create_mark("log-end", self._buffer.get_end_iter(), False)
        self._view.connect("map", self._on_view_mapped)
        frame.set_child(self._view)
        self.append(frame)

    def focus_search(self) -> None:
        self._search_entry.grab_focus()

    def clear(self) -> None:
        self._model.clear()
        self._buffer_dirty = False
        self._pending_scroll = False
        self._buffer.set_text("")
        self._update_counters(0, 0, 0, 0)

    def _should_defer_buffer_update(self) -> bool:
        # When mounted inside a window stack on an inactive tab, skip GTK TextBuffer
        # mutations and Pango validation until the user switches to this view.
        return self.get_root() is not None and not self._view.get_mapped()

    def append_line(self, text: str) -> None:
        if text:
            self.append_lines((text,))

    def append_lines(self, lines: Sequence[str]) -> None:
        if not lines:
            return
        delta = self._model.append_lines(lines)
        self._update_counters(
            delta.matched_lines,
            delta.total_lines,
            delta.error_count,
            delta.warning_count,
        )
        if self._should_defer_buffer_update():
            self._buffer_dirty = True
            self._pending_scroll = True
            return
        if self._buffer_dirty:
            self._buffer_dirty = False
            res = self._model.visible_result()
            self._buffer.set_text("".join(res.lines))
            self._scroll_to_end()
            return
        if delta.reset_buffer:
            self._buffer.set_text(delta.appended_text)
        else:
            if delta.trimmed_visible_chars > 0:
                start_iter = self._buffer.get_start_iter()
                cut_iter = self._buffer.get_iter_at_offset(delta.trimmed_visible_chars)
                self._buffer.delete(start_iter, cut_iter)
            if delta.appended_text:
                end_iter = self._buffer.get_end_iter()
                self._buffer.insert(end_iter, delta.appended_text)
        if delta.appended_text or delta.reset_buffer:
            self._scroll_to_end()

    def set_text(self, text: str) -> None:
        self._apply_filter_result(self._model.set_text(text))

    def get_full_text(self) -> str:
        return self._model.full_text()

    def _on_category_toggled(self, btn: Gtk.ToggleButton, key: str) -> None:
        if self._suppress_cat:
            return
        if not btn.get_active():
            if self._model.category == key:
                self._suppress_cat = True
                btn.set_active(True)
                self._suppress_cat = False
            return
        self._suppress_cat = True
        try:
            for other_key, other_btn in self._cat_buttons.items():
                if other_key != key:
                    other_btn.set_active(False)
        finally:
            self._suppress_cat = False
        self._apply_filter_result(self._model.set_filter(category=key))

    def _on_search_changed(self, entry: Gtk.SearchEntry) -> None:
        self._apply_filter_result(self._model.set_filter(query=entry.get_text()))

    def _apply_filter_result(self, res: LogFilterResult) -> None:
        self._update_counters(res.matched_lines, res.total_lines, res.error_count, res.warning_count)
        if self._should_defer_buffer_update():
            self._buffer_dirty = True
            self._pending_scroll = True
            return
        self._buffer_dirty = False
        self._buffer.set_text("".join(res.lines))
        self._scroll_to_end()

    def _update_counters(self, matched: int, total: int, errors: int, warnings: int) -> None:
        err_label = f"Errors ({errors})" if errors else "Errors"
        if err_label != self._last_err_label:
            self._last_err_label = err_label
            self._cat_buttons["errors"].set_label(err_label)
        warn_label = f"Warnings ({warnings})" if warnings else "Warnings"
        if warn_label != self._last_warn_label:
            self._last_warn_label = warn_label
            self._cat_buttons["warnings"].set_label(warn_label)
        if total == 0:
            match_label = ""
        elif matched == total:
            match_label = f"{total} lines"
        else:
            match_label = f"{matched} / {total}"
        if match_label != self._last_match_label:
            self._last_match_label = match_label
            self._match_label.set_label(match_label)

    def _on_view_mapped(self, _view: Gtk.TextView) -> None:
        if self._buffer_dirty:
            self._buffer_dirty = False
            res = self._model.visible_result()
            self._buffer.set_text("".join(res.lines))
            self._pending_scroll = True
        if self._pending_scroll:
            self._scroll_to_end()

    def _scroll_to_end(self) -> None:
        if not self._view.get_mapped():
            self._pending_scroll = True
            return
        self._pending_scroll = False
        self._buffer.move_mark(self._end_mark, self._buffer.get_end_iter())
        self._view.scroll_mark_onscreen(self._end_mark)

    def _copy_visible(self, *, redacted: bool) -> None:
        res = self._model.visible_result()
        text = "".join(res.lines)
        if not text:
            if self._on_toast:
                self._on_toast("Nothing in the log to copy.")
            return
        if redacted:
            text = redact_log_for_sharing(text)
        display = Gdk.Display.get_default()
        if display is not None:
            display.get_clipboard().set(text)
            if self._on_toast:
                self._on_toast(
                    "Copied redacted log to clipboard." if redacted else "Copied raw log to clipboard."
                )
