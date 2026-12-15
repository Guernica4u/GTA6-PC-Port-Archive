"""Visual click-to-rebind Keyboard & Mouse bindings editor dialog for `native-keys.txt`."""

from __future__ import annotations

from collections.abc import Callable
from pathlib import Path

import gi

gi.require_version("Gtk", "4.0")
gi.require_version("Adw", "1")

from gi.repository import Adw, Gdk, Gtk

from victory_launcher.core.keybinds import (
    DEFAULT_NATIVE_KEYS_REL,
    LOCAL_NATIVE_KEYS_REL,
    KeybindDocument,
    gdk_keyname_to_native_key,
    normalize_key_name,
    parse_native_keys_text,
    save_custom_keybinds,
)
from victory_launcher.ui.markup import esc, make_action_row


class KeybindsDialog(Adw.Dialog):
    """Interactive visual editor for `native-keys.txt` with click-to-rebind & conflict highlighting."""

    def __init__(
        self,
        *,
        repo: Path,
        kb_doc: KeybindDocument,
        on_saved: Callable[[Path], None],
    ) -> None:
        super().__init__(
            title="Keyboard & Mouse Bindings",
            content_width=760,
            content_height=640,
        )
        self._repo = repo
        self._doc = kb_doc
        self._on_saved = on_saved
        self._overrides: dict[int, str] = {}
        self._capturing_index: int | None = None
        self._key_buttons: dict[int, Gtk.Button] = {}
        self._rows: list[tuple[int, Adw.ActionRow, str]] = []
        self._conflict_pills: dict[int, Gtk.Label] = {}

        toolbar = Adw.ToolbarView()
        header = Adw.HeaderBar()
        reset_btn = Gtk.Button(label="Reset Defaults")
        reset_btn.connect("clicked", lambda _b: self._reset_defaults())
        header.pack_start(reset_btn)

        self._save_btn = Gtk.Button(label="Save & Hot-Reload")
        self._save_btn.add_css_class("suggested-action")
        self._save_btn.connect("clicked", lambda _b: self._save_and_close())
        header.pack_end(self._save_btn)
        toolbar.add_top_bar(header)

        # Capture keyboard input while waiting for a keybind press
        key_ctrl = Gtk.EventControllerKey()
        key_ctrl.connect("key-pressed", self._on_key_pressed)
        self.add_controller(key_ctrl)

        self._conflict_banner = Adw.Banner(
            title="Duplicate key bindings detected — resolve highlighted conflicts before saving.",
            revealed=False,
        )
        toolbar.add_top_bar(self._conflict_banner)

        outer = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=12, margin_top=12, margin_bottom=16, margin_start=16, margin_end=16)

        info = Gtk.Label(
            label=(
                "Click any key button and press a new keyboard key (or type Esc to cancel). "
                "Saves to local/native-keys.txt and updates VICTORY_NATIVE_KEYS — hot-reloads within 1 second while playing!"
            ),
            xalign=0,
            wrap=True,
        )
        info.add_css_class("dimmed")
        outer.append(info)

        self._search = Gtk.SearchEntry(placeholder_text="Search actions or keys (e.g. Jump, Weapon, Shift, Mouse)…")
        self._search.connect("search-changed", self._on_search_changed)
        outer.append(self._search)

        scroller = Gtk.ScrolledWindow(hscrollbar_policy=Gtk.PolicyType.NEVER, vexpand=True)
        self._list_box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=18)

        # Group entries by category
        by_cat: dict[str, list[int]] = {}
        for entry in self._doc.entries:
            by_cat.setdefault(entry.category, []).append(entry.index)

        cat_order = ["Movement", "Combat", "Vehicle & World", "Camera", "Radio", "Menus & HUD", "World", "Other"]
        ordered_cats = [c for c in cat_order if c in by_cat] + [c for c in by_cat if c not in cat_order]

        for cat in ordered_cats:
            grp = Adw.PreferencesGroup(title=esc(cat))
            for idx in by_cat[cat]:
                entry = self._doc.entries[idx]
                row = make_action_row(entry.label, entry.summary_actions)
                pill = Gtk.Label(label="Conflict", valign=Gtk.Align.CENTER)
                pill.add_css_class("status-pill")
                pill.add_css_class("pill-error")
                pill.set_visible(False)
                row.add_suffix(pill)
                self._conflict_pills[idx] = pill

                btn = Gtk.Button(label=entry.key, valign=Gtk.Align.CENTER)
                btn.set_tooltip_text("Click and press a new key to rebind")
                btn.connect("clicked", lambda _b, i=idx: self._begin_capture(i))
                row.add_suffix(btn)
                self._key_buttons[idx] = btn
                grp.add(row)

                haystack = f"{entry.label} {entry.key} {entry.category} {' '.join(entry.play_actions)} {' '.join(entry.menu_actions)}".lower()
                self._rows.append((idx, row, haystack))
            self._list_box.append(grp)

        scroller.set_child(self._list_box)
        outer.append(scroller)
        toolbar.set_content(outer)
        self.set_child(toolbar)
        self._refresh_conflicts()

    def _effective_key(self, idx: int) -> str:
        return self._overrides.get(idx, self._doc.entries[idx].key)

    def _begin_capture(self, idx: int) -> None:
        if self._capturing_index is not None and self._capturing_index in self._key_buttons:
            prev = self._capturing_index
            self._key_buttons[prev].set_label(self._effective_key(prev))
            self._key_buttons[prev].remove_css_class("suggested-action")
        self._capturing_index = idx
        btn = self._key_buttons[idx]
        btn.set_label("Press key…")
        btn.add_css_class("suggested-action")

    def _on_key_pressed(
        self,
        _ctrl: Gtk.EventControllerKey,
        keyval: int,
        _keycode: int,
        _state: Gdk.ModifierType,
    ) -> bool:
        if self._capturing_index is None:
            return False
        idx = self._capturing_index
        gname = Gdk.keyval_name(keyval) or ""
        self._capturing_index = None
        btn = self._key_buttons[idx]
        btn.remove_css_class("suggested-action")

        if gname == "Escape":
            btn.set_label(self._effective_key(idx))
            return True

        mapped = gdk_keyname_to_native_key(gname)
        if mapped is None:
            btn.set_label(self._effective_key(idx))
            return True

        self._overrides[idx] = mapped
        btn.set_label(mapped)
        self._refresh_conflicts()
        return True

    def _refresh_conflicts(self) -> None:
        by_key: dict[str, list[int]] = {}
        for entry in self._doc.entries:
            k = normalize_key_name(self._effective_key(entry.index)) or entry.key
            by_key.setdefault(k.lower(), []).append(entry.index)
        dups = {idx for indices in by_key.values() if len(indices) > 1 for idx in indices}
        for idx, pill in self._conflict_pills.items():
            pill.set_visible(idx in dups)
        self._conflict_banner.set_revealed(bool(dups))

    def _on_search_changed(self, entry: Gtk.SearchEntry) -> None:
        q = entry.get_text().strip().lower()
        for idx, row, haystack in self._rows:
            cur_k = self._effective_key(idx).lower()
            row.set_visible(not q or q in haystack or q in cur_k)

    def _reset_defaults(self) -> None:
        default_file = self._repo / DEFAULT_NATIVE_KEYS_REL
        if default_file.is_file():
            self._doc = parse_native_keys_text(default_file.read_text(encoding="utf-8", errors="replace"))
        self._overrides.clear()
        for idx, btn in self._key_buttons.items():
            if idx < len(self._doc.entries):
                btn.set_label(self._doc.entries[idx].default_key or self._doc.entries[idx].key)
                if self._doc.entries[idx].default_key:
                    self._overrides[idx] = self._doc.entries[idx].default_key
        self._refresh_conflicts()

    def _save_and_close(self) -> None:
        dest = save_custom_keybinds(self._repo, self._doc, self._overrides)
        self._on_saved(dest)
        self.close()
