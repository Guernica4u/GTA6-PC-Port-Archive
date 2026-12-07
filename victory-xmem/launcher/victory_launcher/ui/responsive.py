"""Responsive proportional-width page and container widgets for GTK4 + Libadwaita.

Replaces Adw.PreferencesPage's fixed 600 px clamp with a smooth proportional
container whose width grows naturally from compact windows to large/maximized
monitors while keeping native Adw.PreferencesGroup boxed-list styling.
"""

from __future__ import annotations

import gi

gi.require_version("Gtk", "4.0")
gi.require_version("Adw", "1")

from gi.repository import Adw, Gdk, Gtk

from victory_launcher.core.layout import compute_proportional_content_width


class ProportionalLayout(Gtk.LayoutManager):
    """Height-for-width GTK4 LayoutManager centering one child at a proportional width."""

    def __init__(self, *, min_margin: int = 16, max_width: int = 2000) -> None:
        super().__init__()
        self._min_margin = min_margin
        self._max_width = max_width

    def do_get_request_mode(self, _widget: Gtk.Widget) -> Gtk.SizeRequestMode:
        return Gtk.SizeRequestMode.HEIGHT_FOR_WIDTH

    def _target_width(self, child: Gtk.Widget, available: int) -> int:
        cmin, _cnat, _, _ = child.measure(Gtk.Orientation.HORIZONTAL, -1)
        desired = compute_proportional_content_width(
            available,
            min_margin=self._min_margin,
            max_width=self._max_width,
        )
        if available <= 0:
            return max(cmin, desired)
        if available < cmin:
            return available
        return max(cmin, min(available, desired))

    def do_measure(
        self,
        widget: Gtk.Widget,
        orientation: Gtk.Orientation,
        for_size: int,
    ) -> tuple[int, int, int, int]:
        child = widget.get_first_child()
        if child is None or not child.should_layout():
            return 0, 0, -1, -1

        if orientation == Gtk.Orientation.HORIZONTAL:
            cmin, cnat, _, _ = child.measure(Gtk.Orientation.HORIZONTAL, -1)
            pad = 2 * self._min_margin
            return cmin + pad, max(cmin + pad, min(cnat + pad, 920)), -1, -1

        if for_size > 0:
            target_w = self._target_width(child, for_size)
            return child.measure(Gtk.Orientation.VERTICAL, target_w)
        return child.measure(Gtk.Orientation.VERTICAL, -1)

    def do_allocate(self, widget: Gtk.Widget, width: int, height: int, baseline: int) -> None:
        child = widget.get_first_child()
        if child is None or not child.should_layout():
            return
        alloc_w = self._target_width(child, width)
        x = max(0, (width - alloc_w) // 2)
        rect = Gdk.Rectangle()
        rect.x = x
        rect.y = 0
        rect.width = alloc_w
        rect.height = height
        child.size_allocate(rect, baseline)


class ProportionalBin(Gtk.Widget):
    """Single-child container using `ProportionalLayout` so content scales with window size."""

    def __init__(self, *, min_margin: int = 16, max_width: int = 2000) -> None:
        super().__init__(hexpand=True)
        self.set_layout_manager(ProportionalLayout(min_margin=min_margin, max_width=max_width))
        self._child: Gtk.Widget | None = None

    def set_child(self, child: Gtk.Widget | None) -> None:
        if self._child is not None:
            self._child.unparent()
            self._child = None
        if child is not None:
            child.set_parent(self)
            self._child = child

    def get_child(self) -> Gtk.Widget | None:
        return self._child

    def do_dispose(self) -> None:
        if self._child is not None:
            self._child.unparent()
            self._child = None
        Gtk.Widget.do_dispose(self)


class ResponsivePage(Gtk.ScrolledWindow):
    """Drop-in proportional-width replacement for `Adw.PreferencesPage`.

    Hosts `Adw.PreferencesGroup` widgets inside a centered `ProportionalBin` so
    all settings and cards expand proportionally with the window width instead
    of capping at Libadwaita's 600 px default.
    """

    def __init__(self, *, min_margin: int = 16, max_width: int = 2000) -> None:
        super().__init__(
            hscrollbar_policy=Gtk.PolicyType.NEVER,
            vscrollbar_policy=Gtk.PolicyType.AUTOMATIC,
            hexpand=True,
            vexpand=True,
        )
        self._content_box = Gtk.Box(
            orientation=Gtk.Orientation.VERTICAL,
            spacing=24,
            margin_top=20,
            margin_bottom=28,
            hexpand=True,
        )
        self._bin = ProportionalBin(min_margin=min_margin, max_width=max_width)
        self._bin.set_child(self._content_box)
        self.set_child(self._bin)

    @property
    def content_box(self) -> Gtk.Box:
        return self._content_box

    def add(self, group: Adw.PreferencesGroup | Gtk.Widget) -> None:
        """Append a preferences group or widget to the responsive content column."""
        self._content_box.append(group)
