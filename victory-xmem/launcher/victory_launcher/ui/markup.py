"""Safe Pango markup helpers for Libadwaita rows and preference groups.

In Libadwaita, passing `title=` or `subtitle=` alongside `use_markup=False` in a
GObject constructor can apply `subtitle` before `use_markup` is toggled off.
Setting `use_markup=False` first and then assigning `title`/`subtitle` ensures
arbitrary plain text (paths, `&`, `<`, `>`) never triggers Pango markup errors.
"""

from __future__ import annotations

import gi

gi.require_version("Gtk", "4.0")
gi.require_version("Adw", "1")

from gi.repository import Adw, GLib, Gtk


def esc(text: str) -> str:
    """Escape `&`, `<`, `>` for widgets without `use_markup=False` (e.g. Adw.PreferencesGroup)."""
    return GLib.markup_escape_text(text)


def make_action_row(title: str, subtitle: str = "") -> Adw.ActionRow:
    row = Adw.ActionRow(use_markup=False)
    row.set_title(title)
    if subtitle:
        row.set_subtitle(subtitle)
    return row


def make_combo_row(title: str, subtitle: str = "", *, model: Gtk.StringList | None = None) -> Adw.ComboRow:
    row = Adw.ComboRow(use_markup=False)
    row.set_title(title)
    if subtitle:
        row.set_subtitle(subtitle)
    if model is not None:
        row.set_model(model)
    return row


def make_switch_row(title: str, subtitle: str = "") -> Adw.SwitchRow:
    row = Adw.SwitchRow(use_markup=False)
    row.set_title(title)
    if subtitle:
        row.set_subtitle(subtitle)
    return row


def make_expander_row(title: str, subtitle: str = "") -> Adw.ExpanderRow:
    row = Adw.ExpanderRow(use_markup=False)
    row.set_title(title)
    if subtitle:
        row.set_subtitle(subtitle)
    return row


def make_entry_row(title: str) -> Adw.EntryRow:
    row = Adw.EntryRow(use_markup=False)
    row.set_title(title)
    return row
