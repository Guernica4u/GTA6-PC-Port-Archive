"""Dynamic Hotkeys & Conflict Management page for Xmemlauncher."""

from __future__ import annotations

from collections.abc import Callable
from pathlib import Path

import gi

gi.require_version("Gtk", "4.0")
gi.require_version("Adw", "1")

from gi.repository import Adw, Gdk, GLib, Gtk, Pango

from victory_launcher.core.hotkeys import (
    HotkeyBinding,
    HotkeyConflict,
    HotkeyReport,
    KeyCombo,
    format_allowed_keys_summary,
    key_combo_from_gdk,
    parse_key_spec,
    suggest_free_keys,
    supports_value_format,
)
from victory_launcher.ui.markup import esc, make_action_row
from victory_launcher.ui.responsive import ResponsivePage


def _make_wrap_box(*, child_spacing: int = 6, line_spacing: int = 6) -> Gtk.Widget:
    if hasattr(Adw, "WrapBox"):
        return Adw.WrapBox(
            child_spacing=child_spacing,
            line_spacing=line_spacing,
            hexpand=True,
        )
    fb = Gtk.FlowBox(
        selection_mode=Gtk.SelectionMode.NONE,
        row_spacing=line_spacing,
        column_spacing=child_spacing,
        hexpand=True,
    )
    fb.add_css_class("mods-flow-grid")
    return fb


def _wrap_append(container: Gtk.Widget, child: Gtk.Widget) -> None:
    if hasattr(container, "append"):
        container.append(child)  # type: ignore[attr-defined]
    else:
        container.insert(child, -1)  # type: ignore[attr-defined]


def _clear_box(box: Gtk.Box) -> None:
    child = box.get_first_child()
    while child is not None:
        nxt = child.get_next_sibling()
        box.remove(child)
        child = nxt


def _make_keycap_widget(
    combo: KeyCombo | None,
    *,
    large: bool = False,
    severity: str = "",
) -> Gtk.Box:
    """Render a `KeyCombo` as crisp `<kbd>`-style keycap pills (or `Unbound`)."""
    holder = Gtk.Box(
        orientation=Gtk.Orientation.HORIZONTAL,
        spacing=4,
        valign=Gtk.Align.CENTER,
        halign=Gtk.Align.START,
    )
    if combo is None:
        lbl = Gtk.Label(label="Unbound", valign=Gtk.Align.CENTER)
        lbl.add_css_class("hotkey-cap-unbound")
        if large:
            lbl.add_css_class("hotkey-cap-lg")
        holder.append(lbl)
        return holder

    parts = combo.display_parts
    for idx, part in enumerate(parts):
        if idx > 0:
            plus = Gtk.Label(label="+", valign=Gtk.Align.CENTER)
            plus.add_css_class("dim-label")
            plus.add_css_class("caption-heading")
            holder.append(plus)
        cap = Gtk.Label(label=part, valign=Gtk.Align.CENTER)
        cap.add_css_class("hotkey-cap")
        if large:
            cap.add_css_class("hotkey-cap-lg")
        if severity == "conflict":
            cap.add_css_class("hotkey-cap-error")
        elif severity == "overlap":
            cap.add_css_class("hotkey-cap-warn")
        elif severity == "yielded":
            cap.add_css_class("hotkey-cap-info")
        if combo.key == "Backquote" and part == "`":
            cap.set_tooltip_text("Backquote / Tilde (` / ~)")
        holder.append(cap)
    return holder


def _make_status_pill(text: str, *, css_class: str = "", icon_name: str = "") -> Gtk.Box:
    pill = Gtk.Box(
        orientation=Gtk.Orientation.HORIZONTAL,
        spacing=4,
        valign=Gtk.Align.CENTER,
        halign=Gtk.Align.START,
    )
    pill.add_css_class("mod-pill")
    if css_class:
        pill.add_css_class(css_class)
    if icon_name:
        pill.append(Gtk.Image(icon_name=icon_name, pixel_size=12, valign=Gtk.Align.CENTER))
    pill.append(Gtk.Label(label=text, xalign=0, valign=Gtk.Align.CENTER))
    return pill


def _severity_meta(severity: str) -> tuple[str, str, str, str]:
    """Return `(label, pill_css, card_css, icon_name)` for a conflict severity."""
    if severity == "conflict":
        return ("Conflict", "mod-pill-untested", "hotkey-conflict-error", "dialog-error-symbolic")
    if severity == "overlap":
        return ("Context Overlap", "mod-pill-tested", "hotkey-conflict-warn", "dialog-warning-symbolic")
    return ("Auto-Handled", "mod-pill-framework", "hotkey-conflict-info", "dialog-information-symbolic")


def _context_label(context: str) -> str:
    if context == "menu":
        return "Menus only"
    if context == "modal":
        return "Wheel / modal only"
    return "Global"


def _gdk_modifiers_list(state: Gdk.ModifierType) -> list[str]:
    mods: list[str] = []
    if state & Gdk.ModifierType.CONTROL_MASK:
        mods.append("Ctrl")
    if state & Gdk.ModifierType.SHIFT_MASK:
        mods.append("Shift")
    if state & Gdk.ModifierType.ALT_MASK:
        mods.append("Alt")
    return mods


class HotkeysPage(Gtk.Box):
    """Native Libadwaita page for dynamic hotkey detection, conflict alerts, and rebinding."""

    def __init__(
        self,
        *,
        on_rescan: Callable[[], None],
        on_rebind: Callable[[HotkeyBinding, KeyCombo | None], None],
        on_disable_switch: Callable[[HotkeyBinding], None],
        on_open_path: Callable[[Path], None],
        on_open_mods_dir: Callable[[], None],
        on_open_settings: Callable[[], None],
        on_preview_toggled: Callable[[bool], None],
        on_ignore_conflict: Callable[[HotkeyConflict], None] | None = None,
        on_ignore_all: Callable[[tuple[str, ...]], None] | None = None,
        on_restore_conflict: Callable[[HotkeyConflict], None] | None = None,
        on_restore_all: Callable[[], None] | None = None,
    ) -> None:
        super().__init__(orientation=Gtk.Orientation.VERTICAL, vexpand=True, hexpand=True)
        self._on_rescan = on_rescan
        self._on_rebind = on_rebind
        self._on_disable_switch = on_disable_switch
        self._on_open_path = on_open_path
        self._on_open_mods_dir = on_open_mods_dir
        self._on_open_settings = on_open_settings
        self._on_preview_toggled = on_preview_toggled
        self._on_ignore_conflict = on_ignore_conflict
        self._on_ignore_all = on_ignore_all
        self._on_restore_conflict = on_restore_conflict
        self._on_restore_all = on_restore_all

        self._repo: Path | None = None
        self._report: HotkeyReport | None = None
        self._search_text: str = ""
        self._filter_mode: str = "all"  # "all" | "conflicts" | "ignored" | "mods" | "victory" | "native"
        self._show_all_native: bool = False
        self._preview_catalog: bool = False
        self._filter_buttons: dict[str, Gtk.ToggleButton] = {}

        self._page = ResponsivePage(min_margin=16, max_width=1160)
        self._root_box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=18)
        self._page.add(self._root_box)
        self.append(self._page)

        self._build_hero()
        self._build_toolbar()

        self._notice_box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=8)
        self._root_box.append(self._notice_box)

        self._conflicts_box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=12)
        self._root_box.append(self._conflicts_box)

        self._groups_box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=18)
        self._root_box.append(self._groups_box)

        self._render_empty()

    def _build_hero(self) -> None:
        self._hero_card = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=12)
        self._hero_card.add_css_class("hotkeys-hero")

        top_row = Gtk.Box(orientation=Gtk.Orientation.HORIZONTAL, spacing=14, valign=Gtk.Align.CENTER)

        self._hero_icon_bin = Adw.Bin(
            width_request=52,
            height_request=52,
            halign=Gtk.Align.START,
            valign=Gtk.Align.CENTER,
        )
        self._hero_icon_bin.add_css_class("mod-icon-badge")
        self._hero_icon_bin.add_css_class("mod-accent-blue")
        self._hero_icon_bin.set_child(
            Gtk.Image(
                icon_name="input-keyboard-symbolic",
                pixel_size=26,
                halign=Gtk.Align.CENTER,
                valign=Gtk.Align.CENTER,
            )
        )
        top_row.append(self._hero_icon_bin)

        title_col = Gtk.Box(
            orientation=Gtk.Orientation.VERTICAL,
            spacing=3,
            hexpand=True,
            valign=Gtk.Align.CENTER,
        )
        self._hero_title = Gtk.Label(
            label="Dynamic Hotkeys",
            xalign=0,
            css_classes=["title-2"],
        )
        self._hero_subtitle = Gtk.Label(
            label="Scans VIctory-xmem, Native PC bindings, and installed mod configs for overlaps.",
            xalign=0,
            wrap=True,
            css_classes=["dim-label"],
        )
        title_col.append(self._hero_title)
        title_col.append(self._hero_subtitle)
        top_row.append(title_col)

        actions_box = Gtk.Box(orientation=Gtk.Orientation.HORIZONTAL, spacing=8, valign=Gtk.Align.CENTER)
        self._rescan_btn = Gtk.Button()
        self._rescan_btn.set_child(Adw.ButtonContent(icon_name="view-refresh-symbolic", label="Rescan"))
        self._rescan_btn.add_css_class("pill")
        self._rescan_btn.set_tooltip_text("Re-read run.conf, native-keys, and all mod config files on disk")
        self._rescan_btn.connect("clicked", lambda _b: self._on_rescan())

        self._mods_folder_btn = Gtk.Button(icon_name="folder-open-symbolic")
        self._mods_folder_btn.add_css_class("circular")
        self._mods_folder_btn.set_tooltip_text("Open local/mods folder")
        self._mods_folder_btn.connect("clicked", lambda _b: self._on_open_mods_dir())

        actions_box.append(self._rescan_btn)
        actions_box.append(self._mods_folder_btn)
        top_row.append(actions_box)

        self._hero_card.append(top_row)

        self._pills_strip = _make_wrap_box(child_spacing=8, line_spacing=6)
        self._hero_card.append(self._pills_strip)

        self._free_keys_row = Gtk.Box(orientation=Gtk.Orientation.HORIZONTAL, spacing=8, valign=Gtk.Align.CENTER)
        self._hero_card.append(self._free_keys_row)

        self._root_box.append(self._hero_card)

    def _build_toolbar(self) -> None:
        toolbar = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=10)

        search_row = Gtk.Box(orientation=Gtk.Orientation.HORIZONTAL, spacing=10, valign=Gtk.Align.CENTER)
        self._search_entry = Gtk.SearchEntry(
            placeholder_text="Search by key (F4, Insert), action, mod, or config file…",
            hexpand=True,
        )
        self._search_entry.connect("search-changed", self._on_search_changed)
        search_row.append(self._search_entry)

        self._preview_toggle = Gtk.ToggleButton(label="Preview Catalog Mods")
        self._preview_toggle.add_css_class("mods-cat-chip")
        self._preview_toggle.set_tooltip_text(
            "Also check uninstalled catalog mods to spot potential hotkey overlaps before installing"
        )
        self._preview_toggle.connect("toggled", self._on_preview_btn_toggled)
        search_row.append(self._preview_toggle)
        toolbar.append(search_row)

        chips = _make_wrap_box(child_spacing=6, line_spacing=6)
        for key, label in (
            ("all", "All Active"),
            ("conflicts", "Conflicts & Overlaps"),
            ("ignored", "Ignored"),
            ("mods", "Installed Mods"),
            ("victory", "VIctory-xmem"),
            ("native", "Native PC"),
        ):
            btn = Gtk.ToggleButton(label=label)
            btn.add_css_class("mods-cat-chip")
            if key == "all":
                btn.set_active(True)
            btn.connect("toggled", self._on_filter_toggled, key)
            self._filter_buttons[key] = btn
            _wrap_append(chips, btn)
        toolbar.append(chips)
        self._root_box.append(toolbar)

    def focus_search(self) -> None:
        self._search_entry.grab_focus()

    def set_filter(self, mode: str) -> None:
        if mode not in self._filter_buttons:
            return
        self._filter_mode = mode
        for key, btn in self._filter_buttons.items():
            btn.handler_block_by_func(self._on_filter_toggled)
            btn.set_active(key == mode)
            btn.handler_unblock_by_func(self._on_filter_toggled)
        self._rebuild_content()

    def set_preview_catalog(self, enabled: bool) -> None:
        self._preview_catalog = enabled
        self._preview_toggle.handler_block_by_func(self._on_preview_btn_toggled)
        self._preview_toggle.set_active(enabled)
        self._preview_toggle.handler_unblock_by_func(self._on_preview_btn_toggled)

    @property
    def preview_catalog(self) -> bool:
        return self._preview_catalog

    def _on_search_changed(self, entry: Gtk.SearchEntry) -> None:
        self._search_text = entry.get_text().strip().lower()
        self._rebuild_content()

    def _on_filter_toggled(self, btn: Gtk.ToggleButton, mode: str) -> None:
        if not btn.get_active():
            if self._filter_mode == mode:
                btn.handler_block_by_func(self._on_filter_toggled)
                btn.set_active(True)
                btn.handler_unblock_by_func(self._on_filter_toggled)
            return
        self.set_filter(mode)

    def _on_preview_btn_toggled(self, btn: Gtk.ToggleButton) -> None:
        self._preview_catalog = btn.get_active()
        self._on_preview_toggled(self._preview_catalog)

    def update_report(self, repo: Path | None, report: HotkeyReport | None) -> None:
        self._repo = repo
        self._report = report
        if report is None:
            self._render_empty()
            return
        self._update_hero(report)
        self._rebuild_content()

    def _render_empty(self) -> None:
        self._hero_subtitle.set_label(
            "Select a VIctory-xmem repository to inspect active hotkeys and detect mod conflicts."
        )
        _clear_box(self._notice_box)
        _clear_box(self._conflicts_box)
        _clear_box(self._groups_box)
        self._free_keys_row.set_visible(False)

        status = Adw.StatusPage(
            icon_name="input-keyboard-symbolic",
            title="No Repository Selected",
            description="Choose your VIctory-xmem repository folder on Play &amp; Status to scan active hotkeys.",
        )
        self._groups_box.append(status)

    def _update_hero(self, report: HotkeyReport) -> None:
        for cls in ("mod-accent-teal", "mod-accent-orange", "mod-accent-blue", "hotkey-accent-error"):
            self._hero_icon_bin.remove_css_class(cls)

        if report.hard_conflict_count > 0:
            self._hero_icon_bin.add_css_class("hotkey-accent-error")
            status_summary = (
                f"{report.hard_conflict_count} hotkey conflict"
                f"{'s' if report.hard_conflict_count != 1 else ''} detected"
            )
        elif report.overlap_count > 0:
            self._hero_icon_bin.add_css_class("mod-accent-orange")
            status_summary = (
                f"No hard conflicts · {report.overlap_count} context overlap"
                f"{'s' if report.overlap_count != 1 else ''}"
            )
        else:
            self._hero_icon_bin.add_css_class("mod-accent-teal")
            if report.ignored_count > 0:
                status_summary = (
                    f"No active conflicts · {report.ignored_count} ignored"
                )
            else:
                status_summary = "All active hotkeys are conflict-free"

        files_n = len(report.scanned_files)
        self._hero_subtitle.set_label(
            f"{status_summary} · Scanned {files_n} config file{'s' if files_n != 1 else ''} "
            f"and {report.active_count} active bindings."
        )

        # Rebuild pills strip
        child = self._pills_strip.get_first_child()
        while child is not None:
            nxt = child.get_next_sibling()
            self._pills_strip.remove(child)  # type: ignore[attr-defined]
            child = nxt

        if report.hard_conflict_count > 0:
            _wrap_append(
                self._pills_strip,
                _make_status_pill(
                    f"{report.hard_conflict_count} Conflict{'s' if report.hard_conflict_count != 1 else ''}",
                    css_class="mod-pill-untested",
                    icon_name="dialog-error-symbolic",
                ),
            )
        else:
            _wrap_append(
                self._pills_strip,
                _make_status_pill(
                    "No Conflicts",
                    css_class="mod-pill-verified",
                    icon_name="object-select-symbolic",
                ),
            )

        if report.overlap_count > 0:
            _wrap_append(
                self._pills_strip,
                _make_status_pill(
                    f"{report.overlap_count} Context Overlap{'s' if report.overlap_count != 1 else ''}",
                    css_class="mod-pill-tested",
                    icon_name="dialog-warning-symbolic",
                ),
            )

        if report.yielded_count > 0:
            _wrap_append(
                self._pills_strip,
                _make_status_pill(
                    f"{report.yielded_count} Auto-Handled",
                    css_class="mod-pill-framework",
                    icon_name="dialog-information-symbolic",
                ),
            )

        if report.unsupported_count > 0:
            _wrap_append(
                self._pills_strip,
                _make_status_pill(
                    f"{report.unsupported_count} Unsupported Value{'s' if report.unsupported_count != 1 else ''}",
                    css_class="mod-pill-tested",
                    icon_name="dialog-warning-symbolic",
                ),
            )

        if report.ignored_count > 0:
            _wrap_append(
                self._pills_strip,
                _make_status_pill(
                    f"{report.ignored_count} Ignored",
                    icon_name="notifications-disabled-symbolic",
                ),
            )

        _wrap_append(
            self._pills_strip,
            _make_status_pill(
                f"{report.editable_count} Editable on Disk",
                icon_name="document-edit-symbolic",
            ),
        )

        nk_label = "Native Keys: Custom" if report.native_keys_is_custom else "Native Keys: Default"
        _wrap_append(
            self._pills_strip,
            _make_status_pill(nk_label, icon_name="input-keyboard-symbolic"),
        )

        # Suggested free keys strip
        _clear_box(self._free_keys_row)
        if report.suggested_free_keys:
            self._free_keys_row.set_visible(True)
            lbl = Gtk.Label(
                label="Free keys:",
                xalign=0,
                valign=Gtk.Align.CENTER,
                css_classes=["caption-heading", "dim-label"],
            )
            self._free_keys_row.append(lbl)
            free_wrap = _make_wrap_box(child_spacing=6, line_spacing=4)
            for combo in report.suggested_free_keys[:6]:
                _wrap_append(free_wrap, _make_keycap_widget(combo))
            self._free_keys_row.append(free_wrap)
        else:
            self._free_keys_row.set_visible(False)

        # Update Conflicts and Ignored chip labels with live counts
        total_issues = report.hard_conflict_count + report.overlap_count
        conflict_btn = self._filter_buttons.get("conflicts")
        if conflict_btn is not None:
            conflict_btn.set_label(
                f"Conflicts & Overlaps ({total_issues})" if total_issues else "Conflicts & Overlaps"
            )
        ignored_btn = self._filter_buttons.get("ignored")
        if ignored_btn is not None:
            ignored_btn.set_label(
                f"Ignored ({report.ignored_count})" if report.ignored_count else "Ignored"
            )

    def _matches_search(self, binding: HotkeyBinding) -> bool:
        if not self._search_text:
            return True
        q = self._search_text
        haystack = " ".join(
            [
                binding.key.display if binding.key else "unbound",
                binding.key.canonical if binding.key else "",
                binding.action,
                binding.owner_name,
                binding.owner_id,
                binding.source_label,
                binding.notes,
            ]
        ).lower()
        return q in haystack

    def _conflict_matches_search(self, conflict: HotkeyConflict) -> bool:
        if not self._search_text:
            return True
        q = self._search_text
        if q in conflict.key.display.lower() or q in conflict.key.canonical.lower():
            return True
        if q in conflict.summary.lower() or q in conflict.suggestion.lower():
            return True
        return any(self._matches_search(b) for b in conflict.bindings)

    def _rebuild_content(self) -> None:
        report = self._report
        if report is None:
            return

        _clear_box(self._notice_box)
        _clear_box(self._conflicts_box)
        _clear_box(self._groups_box)

        if report.mods_bypassed:
            warn = Gtk.Box(orientation=Gtk.Orientation.HORIZONTAL, spacing=10, valign=Gtk.Align.CENTER)
            warn.add_css_class("mod-callout-warn")
            warn.append(Gtk.Image(icon_name="dialog-warning-symbolic", pixel_size=18, valign=Gtk.Align.CENTER))
            lbl = Gtk.Label(
                label=(
                    "Mods are currently bypassed (VICTORY_NO_MODS=1). "
                    "Mod hotkeys are still scanned below so you can resolve overlaps before re-enabling mods."
                ),
                xalign=0,
                wrap=True,
                hexpand=True,
            )
            warn.append(lbl)
            self._notice_box.append(warn)

        for ub in report.unsupported_bindings:
            if not self._matches_search(ub):
                continue
            callout = Gtk.Box(orientation=Gtk.Orientation.HORIZONTAL, spacing=10, valign=Gtk.Align.CENTER)
            callout.add_css_class("mod-callout-warn")
            callout.append(Gtk.Image(icon_name="dialog-warning-symbolic", pixel_size=18, valign=Gtk.Align.CENTER))
            u_lbl = Gtk.Label(
                label=f"{ub.owner_name} — {ub.action}: {ub.unsupported_note}",
                xalign=0,
                wrap=True,
                hexpand=True,
            )
            callout.append(u_lbl)
            if ub.can_rebind:
                fix_btn = Gtk.Button(label="Fix Key…", valign=Gtk.Align.CENTER)
                fix_btn.add_css_class("hotkey-row-btn")
                fix_btn.connect("clicked", lambda _b, item=ub: self.open_rebind_dialog(item))
                callout.append(fix_btn)
            self._notice_box.append(callout)

        # 0. Dedicated Ignored tab
        if self._filter_mode == "ignored":
            visible_ignored = [
                c for c in report.ignored_conflicts if self._conflict_matches_search(c)
            ]
            if visible_ignored:
                hdr = Gtk.Box(orientation=Gtk.Orientation.HORIZONTAL, spacing=8, valign=Gtk.Align.CENTER)
                hdr.append(
                    Gtk.Label(
                        label="Ignored Conflicts & Overlaps",
                        xalign=0,
                        css_classes=["title-4"],
                        hexpand=True,
                    )
                )
                if self._on_restore_all is not None:
                    restore_all_btn = Gtk.Button(valign=Gtk.Align.CENTER)
                    restore_all_btn.set_child(
                        Adw.ButtonContent(icon_name="edit-undo-symbolic", label="Restore All")
                    )
                    restore_all_btn.add_css_class("flat")
                    restore_all_btn.set_tooltip_text("Un-ignore all muted hotkey conflicts")
                    restore_all_btn.connect("clicked", lambda _b: self._on_restore_all())  # type: ignore[misc]
                    hdr.append(restore_all_btn)
                self._conflicts_box.append(hdr)
                for conflict in visible_ignored:
                    self._conflicts_box.append(
                        self._build_conflict_card(conflict, is_ignored=True)
                    )
            elif self._search_text and report.ignored_conflicts:
                self._conflicts_box.append(
                    Adw.StatusPage(
                        icon_name="edit-find-symbolic",
                        title="No Matching Ignored Conflicts",
                        description="Clear the search filter to view all ignored hotkey conflicts.",
                    )
                )
            else:
                self._conflicts_box.append(
                    Adw.StatusPage(
                        icon_name="notifications-disabled-symbolic",
                        title="No Ignored Conflicts",
                        description=(
                            "Click Ignore on any conflict card to silence its warning and sidebar badge. "
                            "You can restore ignored items here anytime."
                        ),
                    )
                )
            return

        # 1. Conflicts & Overlaps section
        show_conflicts = self._filter_mode in ("all", "conflicts")
        visible_conflicts = [c for c in report.conflicts if self._conflict_matches_search(c)]
        visible_preview_conflicts = [
            c for c in report.preview_conflicts if self._conflict_matches_search(c)
        ]

        if show_conflicts and visible_conflicts:
            hdr = Gtk.Box(orientation=Gtk.Orientation.HORIZONTAL, spacing=8, valign=Gtk.Align.CENTER)
            hdr.append(Gtk.Label(label="Detected Conflicts & Overlaps", xalign=0, css_classes=["title-4"], hexpand=True))
            if self._on_ignore_all is not None:
                fps = tuple(c.fingerprint for c in visible_conflicts)
                ignore_all_btn = Gtk.Button(valign=Gtk.Align.CENTER)
                ignore_all_btn.set_child(
                    Adw.ButtonContent(icon_name="notifications-disabled-symbolic", label="Ignore All")
                )
                ignore_all_btn.add_css_class("flat")
                ignore_all_btn.set_tooltip_text(
                    "Mute all currently detected conflicts and hide the sidebar badge (manage them in the Ignored tab)"
                )
                ignore_all_btn.connect(
                    "clicked",
                    lambda _b, items=fps: self._on_ignore_all(items),  # type: ignore[misc]
                )
                hdr.append(ignore_all_btn)
            self._conflicts_box.append(hdr)
            for conflict in visible_conflicts:
                self._conflicts_box.append(self._build_conflict_card(conflict))
        elif self._filter_mode == "conflicts":
            if self._search_text:
                self._conflicts_box.append(
                    Adw.StatusPage(
                        icon_name="edit-find-symbolic",
                        title="No Matching Conflicts",
                        description="Clear the search filter to view all detected conflicts.",
                    )
                )
            else:
                self._conflicts_box.append(
                    Adw.StatusPage(
                        icon_name="object-select-symbolic",
                        title="All Clear — No Hotkey Conflicts",
                        description=(
                            "Every active binding across VIctory-xmem, Native PC layout, and installed mods "
                            "is cleanly separated."
                        ),
                    )
                )

        if show_conflicts and self._preview_catalog and visible_preview_conflicts:
            hdr = Gtk.Box(orientation=Gtk.Orientation.HORIZONTAL, spacing=8)
            hdr.set_margin_top(6)
            hdr.append(
                Gtk.Label(
                    label="Potential Conflicts with Uninstalled Catalog Mods",
                    xalign=0,
                    css_classes=["title-4"],
                    hexpand=True,
                )
            )
            self._conflicts_box.append(hdr)
            for conflict in visible_preview_conflicts:
                self._conflicts_box.append(self._build_conflict_card(conflict, is_preview=True))

        if self._filter_mode == "conflicts":
            return

        # 2. Grouped bindings
        any_group = False

        if self._filter_mode in ("all", "mods"):
            mod_groups = self._build_installed_mod_groups(report)
            for grp in mod_groups:
                self._groups_box.append(grp)
                any_group = True

        if self._filter_mode in ("all", "victory"):
            v_group = self._build_victory_group(report)
            if v_group is not None:
                self._groups_box.append(v_group)
                any_group = True

        if self._filter_mode in ("all", "native"):
            n_group = self._build_native_group(report)
            if n_group is not None:
                self._groups_box.append(n_group)
                any_group = True

        if self._preview_catalog and self._filter_mode in ("all", "mods"):
            p_group = self._build_preview_catalog_group(report)
            if p_group is not None:
                self._groups_box.append(p_group)
                any_group = True

        if not any_group:
            self._groups_box.append(
                Adw.StatusPage(
                    icon_name="edit-find-symbolic",
                    title="No Matching Hotkeys",
                    description="Try searching by another key name (e.g. F4, Insert) or clearing your filter.",
                )
            )

    def _build_conflict_card(
        self,
        conflict: HotkeyConflict,
        *,
        is_preview: bool = False,
        is_ignored: bool = False,
    ) -> Gtk.Box:
        sev_label, pill_css, card_css, icon_name = _severity_meta(conflict.severity)
        card = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=10)
        card.add_css_class("hotkey-conflict-card")
        card.add_css_class("hotkey-conflict-ignored" if is_ignored else card_css)

        # Header row: large keycap + summary + severity pill
        head = Gtk.Box(orientation=Gtk.Orientation.HORIZONTAL, spacing=10, valign=Gtk.Align.CENTER)
        head.append(
            _make_keycap_widget(
                conflict.key,
                large=True,
                severity="" if is_ignored else conflict.severity,
            )
        )

        sum_lbl = Gtk.Label(
            label=conflict.summary,
            xalign=0,
            wrap=True,
            hexpand=True,
            css_classes=["heading"],
        )
        head.append(sum_lbl)
        if is_ignored:
            head.append(
                _make_status_pill(
                    f"Ignored · {sev_label}",
                    icon_name="notifications-disabled-symbolic",
                )
            )
        else:
            badge_text = f"Preview · {sev_label}" if is_preview else sev_label
            head.append(_make_status_pill(badge_text, css_class=pill_css, icon_name=icon_name))
        card.append(head)

        # Colliding participants box
        rows_list = Gtk.ListBox(selection_mode=Gtk.SelectionMode.NONE)
        rows_list.add_css_class("boxed-list")
        for binding in conflict.bindings:
            rows_list.append(self._build_conflict_participant_row(binding, conflict))
        card.append(rows_list)

        # Resolution suggestion footer + Ignore / Restore button
        tip_row = Gtk.Box(orientation=Gtk.Orientation.HORIZONTAL, spacing=8, valign=Gtk.Align.CENTER)
        tip_row.append(
            Gtk.Image(
                icon_name="dialog-information-symbolic",
                pixel_size=14,
                valign=Gtk.Align.CENTER,
                css_classes=["dim-label"],
            )
        )
        tip_lbl = Gtk.Label(
            label=conflict.suggestion,
            xalign=0,
            wrap=True,
            hexpand=True,
            css_classes=["caption", "dim-label"],
        )
        tip_row.append(tip_lbl)

        if is_ignored and self._on_restore_conflict is not None:
            restore_btn = Gtk.Button(valign=Gtk.Align.CENTER)
            restore_btn.set_child(Adw.ButtonContent(icon_name="edit-undo-symbolic", label="Restore"))
            restore_btn.add_css_class("flat")
            restore_btn.set_tooltip_text(f"Restore conflict warning for {conflict.key.display}")
            restore_btn.connect(
                "clicked",
                lambda _b, item=conflict: self._on_restore_conflict(item),  # type: ignore[misc]
            )
            tip_row.append(restore_btn)
        elif not is_preview and not is_ignored and self._on_ignore_conflict is not None:
            ignore_btn = Gtk.Button(valign=Gtk.Align.CENTER)
            ignore_btn.set_child(
                Adw.ButtonContent(icon_name="notifications-disabled-symbolic", label="Ignore")
            )
            ignore_btn.add_css_class("flat")
            ignore_btn.set_tooltip_text(
                f"Mute this {conflict.key.display} warning (restore anytime in the Ignored tab)"
            )
            ignore_btn.connect(
                "clicked",
                lambda _b, item=conflict: self._on_ignore_conflict(item),  # type: ignore[misc]
            )
            tip_row.append(ignore_btn)

        card.append(tip_row)
        return card

    def _build_conflict_participant_row(
        self,
        binding: HotkeyBinding,
        conflict: HotkeyConflict,
    ) -> Adw.ActionRow:
        is_yielded = bool(
            binding.yields_to and any(b.id == binding.yields_to for b in conflict.bindings)
        )
        subtitle_bits = [binding.owner_name, _context_label(binding.context)]
        if binding.source_label:
            subtitle_bits.append(binding.source_label)
        if is_yielded:
            subtitle_bits.append("Yields automatically")

        row = make_action_row(
            title=binding.action,
            subtitle=" · ".join(subtitle_bits),
        )
        self._attach_row_actions(row, binding, compact=False)
        return row

    def _build_binding_row(self, binding: HotkeyBinding, report: HotkeyReport) -> Adw.ActionRow:
        conflict = report.conflict_for_key(binding.key) if binding.owner_kind != "catalog_preview" else None
        sev = "overlap" if binding.unsupported_note else (conflict.severity if conflict is not None else "")

        subtitle_parts: list[str] = []
        if binding.unsupported_note:
            subtitle_parts.append(binding.unsupported_note)
        else:
            if binding.context != "global":
                subtitle_parts.append(_context_label(binding.context))
            if binding.source_label:
                subtitle_parts.append(binding.source_label)
            if binding.notes and len(binding.notes) <= 130:
                subtitle_parts.append(binding.notes)

        row = make_action_row(
            title=binding.action,
            subtitle=" · ".join(subtitle_parts),
        )
        if binding.unsupported_note or binding.notes:
            row.set_tooltip_text(binding.unsupported_note or binding.notes)

        prefix = _make_keycap_widget(binding.key, severity=sev)
        prefix.set_size_request(82, -1)
        prefix.set_margin_end(6)
        row.add_prefix(prefix)

        if binding.unsupported_note:
            row.add_suffix(
                _make_status_pill(
                    "Unsupported",
                    css_class="mod-pill-tested",
                    icon_name="dialog-warning-symbolic",
                )
            )
        elif conflict is not None:
            sev_label, pill_css, _card_css, icon_name = _severity_meta(conflict.severity)
            row.add_suffix(_make_status_pill(sev_label, css_class=pill_css, icon_name=icon_name))
        elif binding.owner_kind == "catalog_preview":
            row.add_suffix(_make_status_pill("Not Installed"))

        self._attach_row_actions(row, binding, compact=True)
        return row

    def _attach_row_actions(self, row: Adw.ActionRow, binding: HotkeyBinding, *, compact: bool) -> None:
        if binding.can_rebind:
            btn_label = "Rebind…" if binding.is_bound else "Bind…"
            btn = Gtk.Button(label=btn_label, valign=Gtk.Align.CENTER)
            btn.add_css_class("flat" if compact else "hotkey-row-btn")
            btn.set_tooltip_text(f"Change hotkey for {binding.action}")
            btn.connect("clicked", lambda _b, item=binding: self.open_rebind_dialog(item))
            row.add_suffix(btn)
        elif binding.can_disable_switch and binding.edit_target is not None:
            btn = Gtk.Button(
                label=binding.edit_target.disable_label or "Disable",
                valign=Gtk.Align.CENTER,
            )
            btn.add_css_class("flat" if compact else "hotkey-row-btn")
            btn.set_tooltip_text(f"Update {binding.edit_target.key_path} in run.conf")
            btn.connect("clicked", lambda _b, item=binding: self._on_disable_switch(item))
            row.add_suffix(btn)
        elif binding.config_file_hint is not None:
            hint = binding.config_file_hint
            if hint.is_file():
                btn = Gtk.Button(label="Open Config", valign=Gtk.Align.CENTER)
                btn.add_css_class("flat")
                btn.set_tooltip_text(f"Open {hint.name}")
                btn.connect("clicked", lambda _b, p=hint: self._on_open_path(p))
                row.add_suffix(btn)
            elif hint.parent.is_dir():
                btn = Gtk.Button(label="Open Folder", valign=Gtk.Align.CENTER)
                btn.add_css_class("flat")
                btn.set_tooltip_text(f"Open {hint.parent}")
                btn.connect("clicked", lambda _b, p=hint.parent: self._on_open_path(p))
                row.add_suffix(btn)

    def _build_installed_mod_groups(self, report: HotkeyReport) -> list[Adw.PreferencesGroup]:
        by_owner: dict[str, list[HotkeyBinding]] = {}
        owner_names: dict[str, str] = {}
        for b in report.bindings:
            if b.owner_kind != "mod":
                continue
            if not self._matches_search(b):
                continue
            by_owner.setdefault(b.owner_id, []).append(b)
            owner_names[b.owner_id] = b.owner_name

        groups: list[Adw.PreferencesGroup] = []
        for owner_id, items in by_owner.items():
            # Put bound items first, optional unbound slots after.
            items_sorted = sorted(items, key=lambda b: (0 if b.is_bound else 1, b.action.lower()))
            config_paths = sorted(
                {b.config_file_hint for b in items if b.config_file_hint is not None and b.config_file_hint.is_file()}
            )
            desc = (
                f"Live config: {items[0].source_label}"
                if config_paths
                else "Catalog defaults (install generates config file on first launch)"
            )
            grp = Adw.PreferencesGroup(title=esc(owner_names[owner_id]), description=esc(desc))
            if config_paths:
                open_btn = Gtk.Button(valign=Gtk.Align.CENTER)
                open_btn.set_child(Adw.ButtonContent(icon_name="document-open-symbolic", label="Open Config"))
                open_btn.add_css_class("flat")
                open_btn.set_tooltip_text(str(config_paths[0]))
                open_btn.connect("clicked", lambda _b, p=config_paths[0]: self._on_open_path(p))
                grp.set_header_suffix(open_btn)
            for item in items_sorted:
                grp.add(self._build_binding_row(item, report))
            groups.append(grp)
        return groups

    def _build_victory_group(self, report: HotkeyReport) -> Adw.PreferencesGroup | None:
        items = [b for b in report.bindings if b.owner_kind == "victory" and self._matches_search(b)]
        if not items:
            return None
        grp = Adw.PreferencesGroup(
            title="VIctory-xmem Core &amp; Overlay",
            description="Active runtime hotkeys driven by your current run.conf settings.",
        )
        settings_btn = Gtk.Button(valign=Gtk.Align.CENTER)
        settings_btn.set_child(Adw.ButtonContent(icon_name="preferences-system-symbolic", label="Game Settings"))
        settings_btn.add_css_class("flat")
        settings_btn.connect("clicked", lambda _b: self._on_open_settings())
        grp.set_header_suffix(settings_btn)

        for item in items:
            grp.add(self._build_binding_row(item, report))
        return grp

    def _build_native_group(self, report: HotkeyReport) -> Adw.PreferencesGroup | None:
        all_native = [b for b in report.bindings if b.owner_kind == "native"]
        if not all_native:
            return None

        if self._search_text or self._show_all_native:
            visible = [b for b in all_native if self._matches_search(b)]
        else:
            visible = [b for b in all_native if b.native_important]

        if not visible:
            return None

        src_desc = (
            f"Custom file ({report.native_keys_path.name}, hot-reloads in-game within 1 s)."
            if report.native_keys_is_custom and report.native_keys_path
            else "Default layout (editing creates local/native-keys.txt automatically)."
        )
        grp = Adw.PreferencesGroup(
            title="Native PC Keybindings",
            description=esc(src_desc),
        )

        suffix_box = Gtk.Box(orientation=Gtk.Orientation.HORIZONTAL, spacing=6, valign=Gtk.Align.CENTER)
        if not self._search_text and len(all_native) > len([b for b in all_native if b.native_important]):
            toggle_label = (
                "Function &amp; Special Only"
                if self._show_all_native
                else f"Show All ({len(all_native)})"
            )
            toggle_btn = Gtk.Button(label=toggle_label.replace("&amp;", "&"), valign=Gtk.Align.CENTER)
            toggle_btn.add_css_class("flat")
            toggle_btn.connect("clicked", lambda _b: self._toggle_show_all_native())
            suffix_box.append(toggle_btn)

        if report.native_keys_path is not None and report.native_keys_path.is_file():
            open_btn = Gtk.Button(icon_name="document-open-symbolic", valign=Gtk.Align.CENTER)
            open_btn.add_css_class("flat")
            open_btn.set_tooltip_text(f"Open {report.native_keys_path.name}")
            open_btn.connect("clicked", lambda _b, p=report.native_keys_path: self._on_open_path(p))
            suffix_box.append(open_btn)

        grp.set_header_suffix(suffix_box)

        for item in visible:
            grp.add(self._build_binding_row(item, report))
        return grp

    def _build_preview_catalog_group(self, report: HotkeyReport) -> Adw.PreferencesGroup | None:
        items = [
            b
            for b in report.bindings
            if b.owner_kind == "catalog_preview" and self._matches_search(b)
        ]
        if not items:
            return None
        grp = Adw.PreferencesGroup(
            title="Catalog Preview (Uninstalled Mods)",
            description="Default hotkeys of mods available in the Mods catalog.",
        )
        for item in items:
            row = make_action_row(
                title=f"{item.owner_name} — {item.action}",
                subtitle=item.notes or item.source_label,
            )
            prefix = _make_keycap_widget(item.key)
            prefix.set_size_request(82, -1)
            prefix.set_margin_end(6)
            row.add_prefix(prefix)
            row.add_suffix(_make_status_pill("Not Installed"))
            grp.add(row)
        return grp

    def _toggle_show_all_native(self) -> None:
        self._show_all_native = not self._show_all_native
        self._rebuild_content()

    # --- Interactive Key Capture & Rebind Dialog ---

    def open_rebind_dialog(self, binding: HotkeyBinding) -> Adw.Dialog | None:
        """Open a live key-capture & free-key-suggestion dialog for an editable binding."""
        target = binding.edit_target
        report = self._report
        if target is None or not target.allow_rebind or report is None:
            return None

        dialog = Adw.Dialog(
            title=f"Rebind {binding.action}",
            content_width=480,
            follows_content_size=True,
        )

        selected: list[KeyCombo | None] = [binding.key]
        dirty: list[bool] = [False]

        toolbar_view = Adw.ToolbarView()
        header = Adw.HeaderBar(show_end_title_buttons=True, show_start_title_buttons=False)
        toolbar_view.add_top_bar(header)

        body = Gtk.Box(
            orientation=Gtk.Orientation.VERTICAL,
            spacing=14,
            margin_top=14,
            margin_bottom=18,
            margin_start=18,
            margin_end=18,
        )

        reload_note = (
            "Hot-reloads within 1 s while playing"
            if target.hot_reload
            else "Takes effect on next game launch"
        )
        meta_lbl = Gtk.Label(
            label=f"{binding.owner_name} · {binding.source_label} · {reload_note}",
            xalign=0,
            wrap=True,
            css_classes=["dim-label", "caption"],
        )
        body.append(meta_lbl)

        allowed_summary = format_allowed_keys_summary(target.allowed_keys)
        if target.allowed_keys:
            hint_text = f"Press an allowed key ({allowed_summary}) — Esc cancels"
        elif target.supports_chords:
            hint_text = "Press any key or modifier chord now… (Esc cancels)"
        else:
            hint_text = "Press any single key now… (Esc cancels)"

        # Interactive key capture box
        capture_btn = Gtk.Button(hexpand=True, can_focus=True)
        capture_btn.add_css_class("hotkey-capture-box")
        capture_inner = Gtk.Box(
            orientation=Gtk.Orientation.VERTICAL,
            spacing=8,
            halign=Gtk.Align.CENTER,
            valign=Gtk.Align.CENTER,
        )
        capture_hint = Gtk.Label(
            label=hint_text,
            wrap=True,
            justify=Gtk.Justification.CENTER,
            css_classes=["dim-label", "caption"],
        )
        capture_preview_box = Gtk.Box(
            orientation=Gtk.Orientation.HORIZONTAL,
            halign=Gtk.Align.CENTER,
            valign=Gtk.Align.CENTER,
        )
        capture_inner.append(capture_preview_box)
        capture_inner.append(capture_hint)
        capture_btn.set_child(capture_inner)
        body.append(capture_btn)

        # Live validation / conflict status banner inside dialog
        status_box = Gtk.Box(orientation=Gtk.Orientation.HORIZONTAL, spacing=8, valign=Gtk.Align.CENTER)
        body.append(status_box)

        # Suggested conflict-free keys (or exact allowed keys when mod enforces an allowlist)
        used_keys = {
            b.key.canonical
            for b in report.bindings
            if b.owner_kind != "catalog_preview" and b.key is not None and b.id != binding.id
        }
        if target.allowed_keys:
            allowed_combos = [
                c
                for k in target.allowed_keys
                if (c := parse_key_spec(k, numeric_vk=False)) is not None
            ]
            # Put conflict-free allowed keys first; show all when <= 8, else up to 10 best picks.
            free_allowed = [c for c in allowed_combos if c.canonical not in used_keys]
            busy_allowed = [c for c in allowed_combos if c.canonical in used_keys]
            suggestions = tuple(
                allowed_combos if len(allowed_combos) <= 8 else (free_allowed + busy_allowed)[:10]
            )
            sug_heading = (
                f"Allowed keys for {binding.owner_name} ({allowed_summary})"
                if len(allowed_combos) > len(suggestions)
                else f"Allowed keys for {binding.owner_name}"
            )
        else:
            suggestions = suggest_free_keys(used_keys, value_format=target.value_format, limit=8)
            sug_heading = "Suggested conflict-free keys"

        if suggestions:
            sug_title = Gtk.Label(
                label=sug_heading,
                xalign=0,
                wrap=True,
                css_classes=["caption-heading", "dim-label"],
            )
            body.append(sug_title)
            sug_wrap = _make_wrap_box(child_spacing=6, line_spacing=6)
            for sug in suggestions:
                sbtn = Gtk.Button(label=sug.display)
                sbtn.add_css_class("pill")
                sbtn.add_css_class("hotkey-suggest-btn")
                if sug.canonical in used_keys:
                    owners = ", ".join(
                        b.owner_name for b in report.active_bindings_for_key(sug, exclude_id=binding.id)[:2]
                    )
                    sbtn.set_tooltip_text(f"Currently overlaps {owners}")
                else:
                    sbtn.set_tooltip_text("Conflict-free")
                sbtn.connect("clicked", lambda _b, c=sug: _apply_selection(c))
                _wrap_append(sug_wrap, sbtn)
            body.append(sug_wrap)

        # Footer buttons
        footer = Gtk.Box(orientation=Gtk.Orientation.HORIZONTAL, spacing=8, margin_top=4)
        if target.allow_unbind and binding.is_bound:
            unbind_btn = Gtk.Button(label="Unbind")
            unbind_btn.add_css_class("destructive-action")
            unbind_btn.set_tooltip_text("Disable this hotkey")
            unbind_btn.connect(
                "clicked",
                lambda _b: (dialog.close(), self._on_rebind(binding, None)),
            )
            footer.append(unbind_btn)

        spacer = Gtk.Box(hexpand=True)
        footer.append(spacer)

        cancel_btn = Gtk.Button(label="Cancel")
        cancel_btn.connect("clicked", lambda _b: dialog.close())
        footer.append(cancel_btn)

        save_btn = Gtk.Button(label="Save Hotkey")
        save_btn.add_css_class("suggested-action")
        save_btn.set_sensitive(False)
        save_btn.connect(
            "clicked",
            lambda _b: (dialog.close(), self._on_rebind(binding, selected[0])),
        )
        footer.append(save_btn)
        body.append(footer)

        def _refresh_preview() -> None:
            _clear_box(capture_preview_box)
            _clear_box(status_box)
            cand = selected[0]

            if cand is None:
                capture_preview_box.append(_make_keycap_widget(None, large=True))
                save_btn.set_sensitive(dirty[0] and target.allow_unbind)
                return

            if not target.supports_chords and not cand.is_single_key:
                capture_preview_box.append(_make_keycap_widget(cand, large=True, severity="conflict"))
                status_box.append(
                    _make_status_pill(
                        "Single key required (modifiers not supported by this config)",
                        css_class="mod-pill-untested",
                        icon_name="dialog-error-symbolic",
                    )
                )
                save_btn.set_sensitive(False)
                return

            if not supports_value_format(cand, target.value_format):
                capture_preview_box.append(_make_keycap_widget(cand, large=True, severity="conflict"))
                status_box.append(
                    _make_status_pill(
                        f"{cand.display} is not supported by this config format",
                        css_class="mod-pill-untested",
                        icon_name="dialog-error-symbolic",
                    )
                )
                save_btn.set_sensitive(False)
                return

            if target.allowed_keys and cand.canonical not in target.allowed_keys:
                capture_preview_box.append(_make_keycap_widget(cand, large=True, severity="conflict"))
                status_box.append(
                    _make_status_pill(
                        f"Not supported by {binding.owner_name} (allowed: {allowed_summary})",
                        css_class="mod-pill-untested",
                        icon_name="dialog-error-symbolic",
                    )
                )
                save_btn.set_sensitive(False)
                return

            colliding = report.active_bindings_for_key(cand, exclude_id=binding.id)
            if colliding:
                names = ", ".join(f"{b.owner_name} ({b.action})" for b in colliding[:2])
                if len(colliding) > 2:
                    names += f" (+{len(colliding) - 2})"
                is_hard = binding.context == "global" and any(b.context == "global" for b in colliding)
                cap_sev = "conflict" if is_hard else "overlap"
                pill_css = "mod-pill-untested" if is_hard else "mod-pill-tested"
                pill_icon = "dialog-error-symbolic" if is_hard else "dialog-warning-symbolic"
                prefix_word = "Conflicts with" if is_hard else "Overlaps"
                capture_preview_box.append(_make_keycap_widget(cand, large=True, severity=cap_sev))
                pill = _make_status_pill(
                    f"{prefix_word}: {names}",
                    css_class=pill_css,
                    icon_name=pill_icon,
                )
                status_box.append(pill)
            else:
                capture_preview_box.append(_make_keycap_widget(cand, large=True))
                status_box.append(
                    _make_status_pill(
                        "Conflict-free",
                        css_class="mod-pill-verified",
                        icon_name="object-select-symbolic",
                    )
                )

            changed = binding.key is None or cand.canonical != binding.key.canonical
            # Prevent overwriting an already-bound native-keys entry directly.
            blocked_native_dup = (
                target.kind == "native_keys"
                and any(b.owner_kind == "native" for b in colliding)
            )
            if blocked_native_dup:
                _clear_box(status_box)
                status_box.append(
                    _make_status_pill(
                        f"{cand.display} is already assigned in native-keys.txt",
                        css_class="mod-pill-untested",
                        icon_name="dialog-error-symbolic",
                    )
                )
            save_btn.set_sensitive(changed and not blocked_native_dup)

        def _apply_selection(combo: KeyCombo) -> None:
            selected[0] = combo
            dirty[0] = True
            _refresh_preview()

        key_ctrl = Gtk.EventControllerKey()

        def _on_key_pressed(
            _ctrl: Gtk.EventControllerKey,
            keyval: int,
            _keycode: int,
            state: Gdk.ModifierType,
        ) -> bool:
            if keyval == Gdk.KEY_Escape and not _gdk_modifiers_list(state):
                return False
            if keyval in (Gdk.KEY_Tab, Gdk.KEY_ISO_Left_Tab) and not _gdk_modifiers_list(state):
                return False
            name = Gdk.keyval_name(keyval) or ""
            mods = _gdk_modifiers_list(state)
            combo = key_combo_from_gdk(name, mods)
            if combo is None:
                return False
            _apply_selection(combo)
            return True

        key_ctrl.connect("key-pressed", _on_key_pressed)
        capture_btn.add_controller(key_ctrl)

        _refresh_preview()
        toolbar_view.set_content(body)
        dialog.set_child(toolbar_view)

        parent = self.get_root()
        if isinstance(parent, Gtk.Widget):
            dialog.present(parent)
            GLib.idle_add(lambda: (capture_btn.grab_focus(), GLib.SOURCE_REMOVE)[1])
        return dialog
