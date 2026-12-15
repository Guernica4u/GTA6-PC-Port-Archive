"""Bazaar-inspired Libadwaita Mods browser, installer, and detail view for Xmemlauncher."""

from __future__ import annotations

from collections.abc import Callable, Mapping, Sequence
from pathlib import Path

import gi

gi.require_version("Gtk", "4.0")
gi.require_version("Adw", "1")

from gi.repository import Adw, Gdk, Gtk, Pango

from victory_launcher import config
from victory_launcher.core.log_filter import strip_ansi
from victory_launcher.core.mod_profiles import ModProfile
from victory_launcher.core.mods import (
    EnablePlan,
    InstalledModRecord,
    InstallPlan,
    LocalModRecord,
    ModCategory,
    ModEntry,
    ModsCatalog,
    ModUpdateInfo,
    UninstallPlan,
    active_frameworks,
    filter_mods,
    mods_dir_path,
    plan_mod_enable,
    plan_mod_install,
    plan_mod_uninstall,
    satisfied_capabilities,
)
from victory_launcher.core.spotify_bridge import SpotifyBridgeStatus
from victory_launcher.ui import dialogs
from victory_launcher.ui.markup import esc, make_action_row, make_switch_row
from victory_launcher.ui.responsive import ResponsivePage


def _make_wrap_box(*, child_spacing: int = 6, line_spacing: int = 6) -> Gtk.Widget:
    """Return an `Adw.WrapBox` (libadwaita 1.7+) with a clean FlowBox fallback."""
    if hasattr(Adw, "WrapBox"):
        box = Adw.WrapBox(
            child_spacing=child_spacing,
            line_spacing=line_spacing,
            hexpand=True,
        )
        return box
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


def _make_icon_badge(icon_name: str, accent: str, *, large: bool = False) -> Adw.Bin:
    size = 68 if large else 46
    badge = Adw.Bin(
        width_request=size,
        height_request=size,
        halign=Gtk.Align.START,
        valign=Gtk.Align.CENTER,
        hexpand=False,
        vexpand=False,
    )
    badge.add_css_class("mod-icon-badge-lg" if large else "mod-icon-badge")
    badge.add_css_class(f"mod-accent-{accent}")
    img = Gtk.Image(
        icon_name=icon_name,
        pixel_size=32 if large else 22,
        halign=Gtk.Align.CENTER,
        valign=Gtk.Align.CENTER,
    )
    badge.set_child(img)
    return badge


def _make_pill(text: str, *, css_class: str = "", icon_name: str = "") -> Gtk.Box:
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
    lbl = Gtk.Label(label=text, xalign=0, valign=Gtk.Align.CENTER)
    pill.append(lbl)
    return pill


_STATUS_BADGE_STYLE: dict[str, tuple[str, str, str]] = {
    "verified": ("mod-pill-verified", "security-high-symbolic", "mod-context-lozenge-ok"),
    "tested": ("mod-pill-tested", "security-medium-symbolic", "mod-context-lozenge-warn"),
    "untested": ("mod-pill-untested", "security-low-symbolic", "mod-context-lozenge-error"),
}


def _make_status_pill(mod: ModEntry) -> Gtk.Box:
    css_class, icon_name, _lozenge = _STATUS_BADGE_STYLE.get(
        mod.status, _STATUS_BADGE_STYLE["untested"]
    )
    pill = _make_pill(mod.status_label, css_class=css_class, icon_name=icon_name)
    pill.set_tooltip_text(mod.status_description)
    return pill


def _is_inside_button(root: Gtk.Widget, x: float, y: float) -> bool:
    """Return True if the widget at `(x, y)` inside `root` belongs to a `Gtk.Button`."""
    widget = root.pick(x, y, Gtk.PickFlags.DEFAULT)
    while widget is not None and widget is not root:
        if isinstance(widget, Gtk.Button):
            return True
        widget = widget.get_parent()
    return False


class ModsPage(Gtk.Box):
    """Native Libadwaita Mods tab modelled after Bazaar's catalog & detail layout."""

    def __init__(
        self,
        *,
        on_install_mod: Callable[[str, bool, bool], None],
        on_uninstall_mod: Callable[[str, bool], None],
        on_cancel_task: Callable[[], None],
        on_open_mods_dir: Callable[[], None],
        on_open_game_settings: Callable[[], None],
        on_open_hotkeys: Callable[[], None] | None = None,
        on_choose_game_dir: Callable[[], None],
        on_refresh: Callable[[], None],
        on_toggle_bypass: Callable[[bool], None],
        on_toggle_mod: Callable[[str, bool, list[str]], None] | None = None,
        on_toggle_local_mod: Callable[[Path, bool], None] | None = None,
        on_delete_local_mod: Callable[[Path], None] | None = None,
        on_import_local_mod: Callable[[], None] | None = None,
        on_check_mod_updates: Callable[[], None] | None = None,
        on_save_mod_profile: Callable[[str], None] | None = None,
        on_apply_mod_profile: Callable[[str], None] | None = None,
        on_delete_mod_profile: Callable[[str], None] | None = None,
        on_toggle_spotify_bridge: Callable[[bool], None] | None = None,
        on_toast: Callable[[str], None] | None = None,
    ) -> None:
        super().__init__(orientation=Gtk.Orientation.VERTICAL, vexpand=True, hexpand=True)
        self._on_install_mod = on_install_mod
        self._on_uninstall_mod = on_uninstall_mod
        self._on_cancel_task = on_cancel_task
        self._on_open_mods_dir = on_open_mods_dir
        self._on_open_game_settings = on_open_game_settings
        self._on_open_hotkeys = on_open_hotkeys
        self._on_choose_game_dir = on_choose_game_dir
        self._on_refresh = on_refresh
        self._on_toggle_bypass = on_toggle_bypass
        self._on_toggle_mod = on_toggle_mod
        self._on_toggle_local_mod = on_toggle_local_mod
        self._on_delete_local_mod = on_delete_local_mod
        self._on_import_local_mod = on_import_local_mod
        self._on_check_mod_updates = on_check_mod_updates
        self._on_save_mod_profile = on_save_mod_profile
        self._on_apply_mod_profile = on_apply_mod_profile
        self._on_delete_mod_profile = on_delete_mod_profile
        self._on_toggle_spotify_bridge = on_toggle_spotify_bridge
        self._on_toast = on_toast

        self._repo: Path | None = None
        self._catalog: ModsCatalog = ModsCatalog(schema_version=1, categories=(), mods=())
        self._installed: dict[str, InstalledModRecord] = {}
        self._local_mods: list[LocalModRecord] = []
        self._mod_updates: dict[str, ModUpdateInfo] = {}
        self._mod_profiles: list[ModProfile] = []
        self._spotify_status: SpotifyBridgeStatus | None = None
        self._checking_updates: bool = False
        self._mods_bypassed: bool = False
        self._game_dir_valid: bool = False
        self._game_running: bool = False
        self._busy: bool = False
        self._busy_mod_id: str = ""
        self._busy_label: str = ""

        self._view_mode: str = "browse"  # "browse" | "installed"
        self._selected_category: str = "all"
        self._search_query: str = ""
        self._syncing_filters: bool = False
        self._cat_buttons: dict[str, Gtk.ToggleButton] = {}
        self._flow_grids: list[Gtk.FlowBox] = []
        self._active_detail_dialog: Adw.Dialog | None = None
        self._active_detail_mod_id: str = ""
        self._is_narrow: bool = False
        self._hero_stacked: bool = False

        # Responsive outer BreakpointBin:
        # - <= 1240px (default & compact windows): stack hero actions below title so the
        #   4 pill buttons (~804 px natural width) wrap cleanly instead of crushing the title.
        # - <= 720px (compact mode): also stack search controls and switch grids to 1 column.
        self._bp_bin = Adw.BreakpointBin(width_request=360, height_request=200, hexpand=True, vexpand=True)
        self._bp_hero_stack = Adw.Breakpoint.new(Adw.BreakpointCondition.parse("max-width: 1240px"))
        self._bp_narrow = Adw.Breakpoint.new(Adw.BreakpointCondition.parse("max-width: 720px"))
        self._bp_bin.add_breakpoint(self._bp_hero_stack)
        self._bp_bin.add_breakpoint(self._bp_narrow)
        self._bp_bin.connect("notify::current-breakpoint", self._on_breakpoint_changed)

        self._page = ResponsivePage(min_margin=20, max_width=1440)
        self._page.content_box.set_spacing(18)
        self._page.content_box.set_margin_top(18)
        self._page.content_box.set_margin_bottom(32)
        self._bp_bin.set_child(self._page)
        self.append(self._bp_bin)

        self._build_hero_banner()
        self._build_bypass_banner()
        self._build_search_and_filters()
        self._build_activity_banner()
        self._build_content_area()

    # ------------------------------------------------------------------
    # Layout Construction
    # ------------------------------------------------------------------

    def _build_hero_banner(self) -> None:
        self._hero_card = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=12)
        self._hero_card.add_css_class("card")
        self._hero_card.add_css_class("mods-hero-card")

        self._hero_top = Gtk.Box(orientation=Gtk.Orientation.HORIZONTAL, spacing=14)
        hero_header = Gtk.Box(
            orientation=Gtk.Orientation.HORIZONTAL,
            spacing=14,
            hexpand=True,
            valign=Gtk.Align.CENTER,
        )
        emblem = Adw.Bin(
            width_request=48,
            height_request=48,
            halign=Gtk.Align.START,
            valign=Gtk.Align.CENTER,
            hexpand=False,
            vexpand=False,
        )
        emblem.add_css_class("mods-hero-emblem")
        emblem.set_child(
            Gtk.Image(
                icon_name="application-x-addon-symbolic",
                pixel_size=24,
                halign=Gtk.Align.CENTER,
                valign=Gtk.Align.CENTER,
            )
        )

        title_col = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=4, hexpand=True, valign=Gtk.Align.CENTER)
        hero_title = Gtk.Label(label="Community Mods", xalign=0, wrap=True, wrap_mode=Pango.WrapMode.WORD_CHAR)
        hero_title.add_css_class("title-2")
        self._hero_subtitle = Gtk.Label(
            label="Browse and install open-source frameworks, character swaps, radio stations, and world expansions into local/mods.",
            xalign=0,
            wrap=True,
            wrap_mode=Pango.WrapMode.WORD_CHAR,
        )
        self._hero_subtitle.add_css_class("dimmed")
        title_col.append(hero_title)
        title_col.append(self._hero_subtitle)
        hero_header.append(emblem)
        hero_header.append(title_col)

        self._hero_actions = _make_wrap_box(child_spacing=8, line_spacing=8)
        self._hero_actions.set_valign(Gtk.Align.CENTER)
        self._hero_actions.set_hexpand(False)
        self._hero_actions.set_halign(Gtk.Align.END)

        self._request_mod_btn = Gtk.Button()
        self._request_mod_btn.set_child(
            Adw.ButtonContent(icon_name="list-add-symbolic", label="Request a Mod")
        )
        self._request_mod_btn.add_css_class("pill")
        self._request_mod_btn.add_css_class("suggested-action")
        self._request_mod_btn.set_tooltip_text(
            "Request adding an open-source mod to the Community Mods catalog via GitHub Issues"
        )
        self._request_mod_btn.connect("clicked", lambda _b: self.open_mod_request())

        self._add_local_btn = Gtk.Button()
        self._add_local_btn.set_child(
            Adw.ButtonContent(icon_name="document-open-symbolic", label="Add Local Mod…")
        )
        self._add_local_btn.add_css_class("pill")
        self._add_local_btn.add_css_class("mods-hero-btn")
        self._add_local_btn.set_tooltip_text("Validate and import a local .asi, .dll, or .luau mod file")
        self._add_local_btn.connect(
            "clicked",
            lambda _b: self._on_import_local_mod() if self._on_import_local_mod is not None else None,
        )

        self._check_updates_btn = Gtk.Button()
        self._check_updates_btn.set_child(
            Adw.ButtonContent(icon_name="software-update-available-symbolic", label="Check Updates")
        )
        self._check_updates_btn.add_css_class("pill")
        self._check_updates_btn.add_css_class("mods-hero-btn")
        self._check_updates_btn.set_tooltip_text("Check GitHub for newer versions of installed catalog mods")
        self._check_updates_btn.connect(
            "clicked",
            lambda _b: self._on_check_mod_updates() if self._on_check_mod_updates is not None else None,
        )

        self._open_dir_btn = Gtk.Button()
        self._open_dir_btn.set_child(
            Adw.ButtonContent(icon_name="folder-open-symbolic", label="Mods Folder")
        )
        self._open_dir_btn.add_css_class("pill")
        self._open_dir_btn.add_css_class("mods-hero-btn")
        self._open_dir_btn.set_tooltip_text("Open local/mods in your file manager")
        self._open_dir_btn.connect("clicked", lambda _b: self._on_open_mods_dir())

        _wrap_append(self._hero_actions, self._request_mod_btn)
        _wrap_append(self._hero_actions, self._add_local_btn)
        _wrap_append(self._hero_actions, self._check_updates_btn)
        _wrap_append(self._hero_actions, self._open_dir_btn)

        self._hero_top.append(hero_header)
        self._hero_top.append(self._hero_actions)
        self._hero_card.append(self._hero_top)

        # Status pills strip (always wraps cleanly so nothing truncates)
        self._hero_pills_wrap = _make_wrap_box(child_spacing=8, line_spacing=6)
        self._framework_pill = Gtk.Box(orientation=Gtk.Orientation.HORIZONTAL, spacing=5, valign=Gtk.Align.CENTER)
        self._framework_pill.add_css_class("status-pill")
        self._framework_pill.add_css_class("mods-hero-pill")
        self._framework_pill_icon = Gtk.Image(icon_name="applications-engineering-symbolic", pixel_size=13)
        self._framework_pill_lbl = Gtk.Label(label="No Framework Installed", xalign=0)
        self._framework_pill.append(self._framework_pill_icon)
        self._framework_pill.append(self._framework_pill_lbl)

        self._installed_count_pill = Gtk.Label(label="0 Installed", valign=Gtk.Align.CENTER)
        self._installed_count_pill.add_css_class("status-pill")
        self._installed_count_pill.add_css_class("mods-hero-pill")

        self._catalog_count_pill = Gtk.Label(label="23 Open-Source Mods", valign=Gtk.Align.CENTER)
        self._catalog_count_pill.add_css_class("status-pill")
        self._catalog_count_pill.add_css_class("mods-hero-pill")

        self._verified_count_pill = Gtk.Box(orientation=Gtk.Orientation.HORIZONTAL, spacing=5, valign=Gtk.Align.CENTER)
        self._verified_count_pill.add_css_class("status-pill")
        self._verified_count_pill.add_css_class("mods-hero-pill-ok")
        self._verified_count_pill.set_tooltip_text(
            "Mods verified working on VIctory-xmem by maintainers. All other mods are marked Untested until verified."
        )
        self._verified_count_pill.append(Gtk.Image(icon_name="security-high-symbolic", pixel_size=13))
        self._verified_count_lbl = Gtk.Label(label="1 Verified", xalign=0)
        self._verified_count_pill.append(self._verified_count_lbl)

        _wrap_append(self._hero_pills_wrap, self._framework_pill)
        _wrap_append(self._hero_pills_wrap, self._installed_count_pill)
        _wrap_append(self._hero_pills_wrap, self._catalog_count_pill)
        _wrap_append(self._hero_pills_wrap, self._verified_count_pill)
        self._hero_card.append(self._hero_pills_wrap)

        self._page.add(self._hero_card)

    def _build_bypass_banner(self) -> None:
        self._bypass_revealer = Gtk.Revealer(
            transition_type=Gtk.RevealerTransitionType.SLIDE_DOWN,
            reveal_child=False,
        )
        card = Gtk.Box(orientation=Gtk.Orientation.HORIZONTAL, spacing=12)
        card.add_css_class("mod-callout-warn")
        icon = Gtk.Image(icon_name="dialog-warning-symbolic", pixel_size=20, valign=Gtk.Align.CENTER)
        txt = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=2, hexpand=True, valign=Gtk.Align.CENTER)
        t_lbl = Gtk.Label(label="Mods Are Currently Bypassed (VICTORY_NO_MODS=1)", xalign=0, wrap=True)
        t_lbl.add_css_class("heading")
        s_lbl = Gtk.Label(
            label="Installed mods remain on disk but will not load at launch until you re-enable them in run.conf.",
            xalign=0,
            wrap=True,
            wrap_mode=Pango.WrapMode.WORD_CHAR,
        )
        s_lbl.add_css_class("caption")
        txt.append(t_lbl)
        txt.append(s_lbl)
        enable_btn = Gtk.Button(label="Re-Enable Mods", valign=Gtk.Align.CENTER)
        enable_btn.add_css_class("pill")
        enable_btn.connect("clicked", lambda _b: self._on_toggle_bypass(False))
        card.append(icon)
        card.append(txt)
        card.append(enable_btn)
        self._bypass_revealer.set_child(card)
        self._page.add(self._bypass_revealer)

    def _build_search_and_filters(self) -> None:
        controls_box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=10, hexpand=True)

        # Row 1: Bazaar pill search bar + Browse / Installed round toggle
        self._search_row = Gtk.Box(orientation=Gtk.Orientation.HORIZONTAL, spacing=12, hexpand=True)

        search_bar = Gtk.Box(orientation=Gtk.Orientation.HORIZONTAL, spacing=8, hexpand=True, valign=Gtk.Align.CENTER)
        search_bar.add_css_class("mods-search-box")
        search_icon = Gtk.Image(icon_name="system-search-symbolic", pixel_size=16, valign=Gtk.Align.CENTER)
        search_icon.add_css_class("dimmed")
        self._search_text = Gtk.Text(
            hexpand=True,
            valign=Gtk.Align.CENTER,
            placeholder_text="Search mods by name, author, feature, or framework…",
        )
        self._search_text.connect("changed", self._on_search_changed)
        self._clear_search_btn = Gtk.Button(
            icon_name="edit-clear-symbolic",
            valign=Gtk.Align.CENTER,
            tooltip_text="Clear Search",
            visible=False,
        )
        self._clear_search_btn.add_css_class("flat")
        self._clear_search_btn.add_css_class("circular")
        self._clear_search_btn.connect("clicked", self._on_clear_search)
        search_bar.append(search_icon)
        search_bar.append(self._search_text)
        search_bar.append(self._clear_search_btn)

        # Bazaar-style round ToggleGroup for Browse vs Installed
        self._view_toggle = Adw.ToggleGroup(valign=Gtk.Align.CENTER)
        self._view_toggle.add_css_class("round")
        self._view_toggle.add_css_class("mods-view-toggle")
        self._browse_toggle = Adw.Toggle(name="browse", label="Browse")
        self._installed_toggle = Adw.Toggle(name="installed", label="Installed (0)")
        self._view_toggle.add(self._browse_toggle)
        self._view_toggle.add(self._installed_toggle)
        self._view_toggle.set_active_name("browse")
        self._view_toggle.connect("notify::active-name", self._on_view_mode_changed)

        self._search_row.append(search_bar)
        self._search_row.append(self._view_toggle)
        controls_box.append(self._search_row)

        # Row 2: Wrapping category filter pills (never clipped or truncated at any width)
        self._cat_bar = _make_wrap_box(child_spacing=8, line_spacing=8)
        controls_box.append(self._cat_bar)

        self._page.add(controls_box)

    def _build_activity_banner(self) -> None:
        self._activity_revealer = Gtk.Revealer(
            transition_type=Gtk.RevealerTransitionType.SLIDE_DOWN,
            reveal_child=False,
        )
        card = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=10)
        card.add_css_class("mods-activity-card")

        top = Gtk.Box(orientation=Gtk.Orientation.HORIZONTAL, spacing=12)
        self._activity_spinner = Adw.Spinner(width_request=20, height_request=20, valign=Gtk.Align.CENTER)
        text_col = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=2, hexpand=True, valign=Gtk.Align.CENTER)
        self._activity_title = Gtk.Label(label="Working…", xalign=0, wrap=True)
        self._activity_title.add_css_class("heading")
        self._activity_detail = Gtk.Label(
            label="Fetching latest release…",
            xalign=0,
            wrap=True,
            wrap_mode=Pango.WrapMode.WORD_CHAR,
        )
        self._activity_detail.add_css_class("caption")
        self._activity_detail.add_css_class("dimmed")
        text_col.append(self._activity_title)
        text_col.append(self._activity_detail)

        btns = Gtk.Box(orientation=Gtk.Orientation.HORIZONTAL, spacing=6, valign=Gtk.Align.CENTER)
        self._log_toggle_btn = Gtk.ToggleButton(label="Log")
        self._log_toggle_btn.add_css_class("pill")
        self._log_toggle_btn.connect("toggled", self._on_log_toggled)
        self._cancel_btn = Gtk.Button(label="Cancel")
        self._cancel_btn.add_css_class("pill")
        self._cancel_btn.add_css_class("destructive-action")
        self._cancel_btn.connect("clicked", lambda _b: self._on_cancel_task())
        btns.append(self._log_toggle_btn)
        btns.append(self._cancel_btn)

        top.append(self._activity_spinner)
        top.append(text_col)
        top.append(btns)
        card.append(top)

        self._log_revealer = Gtk.Revealer(
            transition_type=Gtk.RevealerTransitionType.SLIDE_DOWN,
            reveal_child=False,
        )
        log_scroll = Gtk.ScrolledWindow(
            hscrollbar_policy=Gtk.PolicyType.AUTOMATIC,
            vscrollbar_policy=Gtk.PolicyType.AUTOMATIC,
            min_content_height=130,
            max_content_height=220,
        )
        log_scroll.add_css_class("log-frame")
        self._log_view = Gtk.TextView(editable=False, cursor_visible=False, wrap_mode=Gtk.WrapMode.WORD_CHAR)
        self._log_view.add_css_class("log-view")
        self._log_buf = self._log_view.get_buffer()
        self._log_end_mark = self._log_buf.create_mark("mod-log-end", self._log_buf.get_end_iter(), False)
        log_scroll.set_child(self._log_view)
        self._log_revealer.set_child(log_scroll)
        card.append(self._log_revealer)

        self._activity_revealer.set_child(card)
        self._page.add(self._activity_revealer)

    def _build_content_area(self) -> None:
        self._content_stack = Gtk.Stack(
            transition_type=Gtk.StackTransitionType.CROSSFADE,
            vhomogeneous=False,
            hexpand=True,
        )

        # Page 1: Browse (curated Bazaar category sections)
        self._browse_box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=22, hexpand=True)
        self._content_stack.add_named(self._browse_box, "browse")

        # Page 2: Installed list (Bazaar BzInstalledTile list)
        self._installed_box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=16, hexpand=True)
        self._content_stack.add_named(self._installed_box, "installed")

        # Page 3: No repository selected / empty search state
        self._empty_status = Adw.StatusPage(
            icon_name="application-x-addon-symbolic",
            title="No Matching Mods",
            description="Try a different search query, switch back to All categories, or request a new open-source mod.",
        )
        empty_actions = Gtk.Box(
            orientation=Gtk.Orientation.HORIZONTAL,
            spacing=10,
            halign=Gtk.Align.CENTER,
        )
        empty_btn = Gtk.Button(label="Show All Mods", halign=Gtk.Align.CENTER)
        empty_btn.add_css_class("pill")
        empty_btn.connect("clicked", self._reset_filters)
        empty_req_btn = Gtk.Button(halign=Gtk.Align.CENTER)
        empty_req_btn.set_child(Adw.ButtonContent(icon_name="list-add-symbolic", label="Request This Mod…"))
        empty_req_btn.add_css_class("pill")
        empty_req_btn.add_css_class("suggested-action")
        empty_req_btn.connect("clicked", lambda _b: self.open_mod_request(self._search_query.strip()))
        empty_actions.append(empty_btn)
        empty_actions.append(empty_req_btn)
        self._empty_status.set_child(empty_actions)
        self._content_stack.add_named(self._empty_status, "empty")

        self._page.add(self._content_stack)

    # ------------------------------------------------------------------
    # Public State API (called by VictoryLauncherWindow)
    # ------------------------------------------------------------------

    def update_state(
        self,
        repo: Path | None,
        catalog: ModsCatalog,
        installed: Mapping[str, InstalledModRecord],
        *,
        local_mods: list[LocalModRecord] | None = None,
        mod_updates: Mapping[str, ModUpdateInfo] | None = None,
        mod_profiles: list[ModProfile] | None = None,
        spotify_status: SpotifyBridgeStatus | None = None,
        mods_bypassed: bool = False,
        game_dir_valid: bool = False,
    ) -> None:
        """Refresh catalog metadata and on-disk installed/local mod state."""
        self._repo = repo
        self._catalog = catalog
        self._installed = dict(installed)
        if local_mods is not None:
            self._local_mods = list(local_mods)
        if mod_updates is not None:
            self._mod_updates = dict(mod_updates)
        if mod_profiles is not None:
            self._mod_profiles = list(mod_profiles)
        if spotify_status is not None:
            self._spotify_status = spotify_status
        self._mods_bypassed = mods_bypassed
        self._game_dir_valid = game_dir_valid

        self._open_dir_btn.set_sensitive(repo is not None)
        self._add_local_btn.set_sensitive(repo is not None and not self._game_running)
        self._check_updates_btn.set_sensitive(
            repo is not None and bool(self._installed) and not self._checking_updates
        )
        has_any_enabled = any(r.enabled for r in self._installed.values()) or any(
            m.enabled for m in self._local_mods
        )
        self._bypass_revealer.set_reveal_child(bool(mods_bypassed and has_any_enabled))
        self._update_hero_summary()
        self._rebuild_category_chips()
        self._rebuild_visible_content()

        # Refresh open detail dialog if any.
        if self._active_detail_dialog is not None and self._active_detail_mod_id:
            mod = self._catalog.mod_by_id(self._active_detail_mod_id)
            if mod is not None:
                self._active_detail_dialog.close()
                self.open_mod_detail(mod.id)

    def set_checking_updates(self, checking: bool) -> None:
        self._checking_updates = checking
        self._check_updates_btn.set_sensitive(
            self._repo is not None and bool(self._installed) and not checking
        )

    def set_mod_updates(self, updates: Mapping[str, ModUpdateInfo]) -> None:
        self._mod_updates = dict(updates)
        self._checking_updates = False
        self._check_updates_btn.set_sensitive(self._repo is not None and bool(self._installed))
        self._rebuild_visible_content()

    def set_game_running(self, running: bool) -> None:
        self._game_running = running
        self._rebuild_visible_content()

    def set_mod_task_state(self, *, busy: bool, mod_id: str = "", label: str = "") -> None:
        self._busy = busy
        self._busy_mod_id = mod_id if busy else ""
        self._busy_label = label if busy else ""
        self._activity_revealer.set_reveal_child(busy)
        if busy:
            self._activity_title.set_label(label or "Updating mods…")
            self._activity_detail.set_label("Preparing dynamic install script…")
            self._log_buf.set_text("")
        self._rebuild_visible_content()

    def append_task_log(self, line: str) -> None:
        if line:
            self.append_task_logs((line,))

    def append_task_logs(self, lines: Sequence[str]) -> None:
        if not lines:
            return
        chunk = strip_ansi("".join(lines).replace("\x00", ""))
        if not chunk:
            return
        end_iter = self._log_buf.get_end_iter()
        self._log_buf.insert(end_iter, chunk)
        if self._log_buf.get_line_count() > 4000:
            cut_start = self._log_buf.get_start_iter()
            ok, cut_end = self._log_buf.get_iter_at_line(1000)
            if ok:
                self._log_buf.delete(cut_start, cut_end)
        for line in reversed(lines):
            cleaned = line.strip()
            if cleaned:
                shown = cleaned.removeprefix("[mods]").strip()
                if shown:
                    self._activity_detail.set_label(shown)
                    break
        if self._log_view.get_mapped():
            self._log_buf.move_mark(self._log_end_mark, self._log_buf.get_end_iter())
            self._log_view.scroll_mark_onscreen(self._log_end_mark)

    def focus_search(self) -> None:
        self._search_text.grab_focus()

    def set_view_mode(self, mode: str) -> None:
        if mode in ("browse", "installed"):
            self._view_toggle.set_active_name(mode)

    def set_category_filter(self, category_id: str) -> None:
        btn = self._cat_buttons.get(category_id)
        if btn is not None:
            btn.set_active(True)

    def open_mod_request(self, initial_name: str = "") -> Adw.Dialog | None:
        """Open the native Request a Mod dialog prefilling GitHub's Mod Catalog Request issue form."""
        parent = self._parent_window()
        if parent is None:
            return None
        return dialogs.show_mod_request_dialog(
            parent,
            catalog=self._catalog,
            initial_name=initial_name,
            launcher_version=f"v{config.VERSION}",
            on_copy=lambda _md: self._on_toast("Copied mod request Markdown to clipboard")
            if self._on_toast
            else None,
            on_submitted=lambda _url: self._on_toast("Opened prefilled Mod Request on GitHub")
            if self._on_toast
            else None,
        )

    # ------------------------------------------------------------------
    # Responsive Breakpoint Handling
    # ------------------------------------------------------------------

    def _on_breakpoint_changed(self, bp_bin: Adw.BreakpointBin, _pspec: object) -> None:
        cur = bp_bin.get_current_breakpoint()
        self._set_responsive_layout(
            hero_stacked=cur in (self._bp_hero_stack, self._bp_narrow),
            narrow=cur is self._bp_narrow,
        )

    def _set_responsive_layout(self, *, hero_stacked: bool, narrow: bool) -> None:
        self._hero_stacked = hero_stacked
        self._is_narrow = narrow
        if hero_stacked:
            self._hero_top.set_orientation(Gtk.Orientation.VERTICAL)
            self._hero_actions.set_hexpand(True)
            self._hero_actions.set_halign(Gtk.Align.FILL)
            if hasattr(self._hero_actions, "set_align"):
                self._hero_actions.set_align(0.0)
        else:
            self._hero_top.set_orientation(Gtk.Orientation.HORIZONTAL)
            self._hero_actions.set_hexpand(False)
            self._hero_actions.set_halign(Gtk.Align.END)
            if hasattr(self._hero_actions, "set_align"):
                self._hero_actions.set_align(1.0)
        if narrow:
            self._search_row.set_orientation(Gtk.Orientation.VERTICAL)
            self._view_toggle.set_halign(Gtk.Align.START)
        else:
            self._search_row.set_orientation(Gtk.Orientation.HORIZONTAL)
            self._view_toggle.set_halign(Gtk.Align.END)
        cols = 1 if narrow else 2
        for fb in self._flow_grids:
            fb.set_min_children_per_line(cols)
            fb.set_max_children_per_line(cols)

    # ------------------------------------------------------------------
    # Hero & Category Filter Bar
    # ------------------------------------------------------------------

    def _update_hero_summary(self) -> None:
        total = len(self._catalog.mods)
        inst_count = len(self._installed) + len(self._local_mods)
        disabled_count = sum(1 for r in self._installed.values() if not r.enabled) + sum(
            1 for m in self._local_mods if not m.enabled
        )
        verified_count = sum(1 for m in self._catalog.mods if m.status == "verified")
        self._catalog_count_pill.set_label(f"{total} Open-Source Mods")
        inst_label = (
            f"{inst_count} Installed ({disabled_count} Disabled)"
            if disabled_count
            else f"{inst_count} Installed"
        )
        self._installed_count_pill.set_label(inst_label)
        self._verified_count_lbl.set_label(f"{verified_count} Verified")
        self._verified_count_pill.set_visible(verified_count > 0)
        self._installed_toggle.set_label(f"Installed ({inst_count})")

        frameworks = active_frameworks(self._catalog, self._installed)
        for cls in ("mods-hero-pill", "mods-hero-pill-ok", "mods-hero-pill-warn"):
            self._framework_pill.remove_css_class(cls)
        if len(frameworks) == 1:
            fw = frameworks[0]
            rec = self._installed.get(fw.id)
            ver = f" ({rec.version})" if rec and rec.version and rec.version != "installed" else ""
            self._framework_pill_lbl.set_label(f"Framework: {fw.name.split(' (', 1)[0]}{ver}")
            self._framework_pill.add_css_class("mods-hero-pill-ok")
        elif len(frameworks) > 1:
            names = " + ".join(fw.name.split(" (", 1)[0] for fw in frameworks)
            self._framework_pill_lbl.set_label(f"Multiple Frameworks Active: {names}")
            self._framework_pill.add_css_class("mods-hero-pill-warn")
        else:
            self._framework_pill_lbl.set_label("No Framework Installed")
            self._framework_pill.add_css_class("mods-hero-pill")

    def _clear_children(self, container: Gtk.Widget) -> None:
        child = container.get_first_child()
        while child is not None:
            nxt = child.get_next_sibling()
            if hasattr(container, "remove"):
                container.remove(child)  # type: ignore[attr-defined]
            child = nxt

    def _rebuild_category_chips(self) -> None:
        self._syncing_filters = True
        self._clear_children(self._cat_bar)
        self._cat_buttons.clear()

        choices: list[tuple[str, str, int]] = [("all", "All Mods", len(self._catalog.mods))]
        for cat in self._catalog.categories:
            count = len(self._catalog.mods_in_category(cat.id))
            choices.append((cat.id, cat.short_title, count))

        if self._selected_category not in {cid for cid, _, _ in choices}:
            self._selected_category = "all"

        group_btn: Gtk.ToggleButton | None = None
        for cid, label, count in choices:
            btn = Gtk.ToggleButton(label=f"{label} ({count})")
            btn.add_css_class("mods-cat-chip")
            if group_btn is None:
                group_btn = btn
            else:
                btn.set_group(group_btn)
            btn.set_active(cid == self._selected_category)
            btn.connect("toggled", self._on_category_toggled, cid)
            self._cat_buttons[cid] = btn
            _wrap_append(self._cat_bar, btn)
        self._syncing_filters = False

    def _on_category_toggled(self, btn: Gtk.ToggleButton, category_id: str) -> None:
        if self._syncing_filters or not btn.get_active():
            return
        self._selected_category = category_id
        self._rebuild_visible_content()

    def _on_search_changed(self, text: Gtk.Text) -> None:
        q = text.get_text()
        self._search_query = q
        self._clear_search_btn.set_visible(bool(q))
        self._rebuild_visible_content()

    def _on_clear_search(self, _btn: Gtk.Button) -> None:
        self._search_text.set_text("")
        self._search_text.grab_focus()

    def _on_view_mode_changed(self, toggle_group: Adw.ToggleGroup, _pspec: object) -> None:
        name = toggle_group.get_active_name() or "browse"
        self._view_mode = name
        self._rebuild_visible_content()

    def _on_log_toggled(self, btn: Gtk.ToggleButton) -> None:
        self._log_revealer.set_reveal_child(btn.get_active())

    def _reset_filters(self, _btn: Gtk.Button | None = None) -> None:
        self._search_text.set_text("")
        self._selected_category = "all"
        if "all" in self._cat_buttons:
            self._cat_buttons["all"].set_active(True)
        self._view_toggle.set_active_name("browse")
        self._rebuild_visible_content()

    # ------------------------------------------------------------------
    # Browse Sections & Installed List Rendering
    # ------------------------------------------------------------------

    def _rebuild_visible_content(self) -> None:
        self._flow_grids.clear()
        self._clear_children(self._browse_box)
        self._clear_children(self._installed_box)

        if self._view_mode == "installed":
            self._populate_installed_view()
            return

        matches = filter_mods(
            self._catalog,
            self._installed,
            query=self._search_query,
            category=self._selected_category,
            installed_only=False,
        )
        if not matches:
            self._empty_status.set_title("No Matching Mods")
            self._empty_status.set_description(
                "No mods match your current search or category filter."
            )
            self._content_stack.set_visible_child_name("empty")
            return

        caps = satisfied_capabilities(self._catalog, self._installed)
        for cat in self._catalog.categories:
            cat_mods = [m for m in matches if m.category == cat.id]
            if not cat_mods:
                continue
            section = self._build_category_section(cat, cat_mods, caps)
            self._browse_box.append(section)

        self._content_stack.set_visible_child_name("browse")

    def _build_category_section(
        self,
        cat: ModCategory,
        mods: list[ModEntry],
        caps: set[str],
    ) -> Gtk.Box:
        sec = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=10, hexpand=True)

        header = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=4)
        title_row = Gtk.Box(orientation=Gtk.Orientation.HORIZONTAL, spacing=10)
        title_lbl = Gtk.Label(
            label=cat.title,
            xalign=0,
            wrap=True,
            wrap_mode=Pango.WrapMode.WORD_CHAR,
        )
        title_lbl.add_css_class("title-2")
        title_lbl.add_css_class("mods-section-heading")

        noun = "mod" if len(mods) == 1 else "mods"
        count_pill = Gtk.Label(label=f"{len(mods)} {noun}", valign=Gtk.Align.CENTER)
        count_pill.add_css_class("mods-count-pill")
        title_row.append(title_lbl)
        title_row.append(count_pill)
        header.append(title_row)

        if cat.subtitle:
            sub_lbl = Gtk.Label(
                label=cat.subtitle,
                xalign=0,
                wrap=True,
                wrap_mode=Pango.WrapMode.WORD_CHAR,
            )
            sub_lbl.add_css_class("dimmed")
            header.append(sub_lbl)
        sec.append(header)

        cols = 1 if self._is_narrow else 2
        grid = Gtk.FlowBox(
            selection_mode=Gtk.SelectionMode.NONE,
            activate_on_single_click=False,
            homogeneous=True,
            column_spacing=12,
            row_spacing=12,
            min_children_per_line=cols,
            max_children_per_line=cols,
            hexpand=True,
        )
        grid.add_css_class("mods-flow-grid")
        child_mod_ids: dict[Gtk.FlowBoxChild, str] = {}
        for mod in mods:
            tile = self._build_mod_tile(mod, cat.accent, caps)
            child = Gtk.FlowBoxChild()
            child.set_child(tile)
            child_mod_ids[child] = mod.id
            grid.insert(child, -1)

        def _on_child_activated(_fb: Gtk.FlowBox, child: Gtk.FlowBoxChild) -> None:
            mid = child_mod_ids.get(child)
            if mid:
                self.open_mod_detail(mid)

        grid.connect("child-activated", _on_child_activated)
        self._flow_grids.append(grid)
        sec.append(grid)
        return sec

    def _build_mod_tile(
        self,
        mod: ModEntry,
        accent: str,
        caps: set[str],
    ) -> Gtk.Box:
        rec = self._installed.get(mod.id)
        is_installed = rec is not None
        is_this_busy = self._busy and self._busy_mod_id == mod.id
        can_act = (self._repo is not None) and (not self._busy) and (not self._game_running)

        card = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=10, hexpand=True, vexpand=True)
        card.add_css_class("card")
        card.add_css_class("mod-tile")
        if is_installed:
            card.add_css_class("mod-tile-installed")

        # Header: Icon badge + Title/Author + Direct Install / Manage controls
        top_row = Gtk.Box(orientation=Gtk.Orientation.HORIZONTAL, spacing=12)
        icon_badge = _make_icon_badge(mod.icon, accent)
        icon_badge.set_valign(Gtk.Align.START)

        title_col = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=2, hexpand=True, valign=Gtk.Align.CENTER)
        title_lbl = Gtk.Label(
            label=mod.name,
            xalign=0,
            wrap=True,
            wrap_mode=Pango.WrapMode.WORD_CHAR,
            max_width_chars=24,
        )
        title_lbl.add_css_class("mod-tile-title")
        author_parts = [f"by {mod.author}"] if mod.author else []
        if mod.license:
            author_parts.append(mod.license)
        author_lbl = Gtk.Label(
            label=" · ".join(author_parts),
            xalign=0,
            wrap=True,
            wrap_mode=Pango.WrapMode.WORD_CHAR,
            max_width_chars=28,
        )
        author_lbl.add_css_class("mod-tile-author")
        title_col.append(title_lbl)
        title_col.append(author_lbl)

        action_box = Gtk.Box(orientation=Gtk.Orientation.HORIZONTAL, spacing=6, valign=Gtk.Align.START)
        if is_this_busy:
            busy_box = Gtk.Box(orientation=Gtk.Orientation.HORIZONTAL, spacing=6, valign=Gtk.Align.CENTER)
            busy_box.append(Adw.Spinner(width_request=16, height_request=16))
            busy_lbl = Gtk.Label(label="Working…")
            busy_lbl.add_css_class("caption-heading")
            busy_box.append(busy_lbl)
            action_box.append(busy_box)
        elif is_installed:
            upd_btn = Gtk.Button(
                icon_name="view-refresh-symbolic",
                tooltip_text=f"Update / reinstall latest {mod.name}",
                sensitive=can_act,
                valign=Gtk.Align.CENTER,
            )
            upd_btn.add_css_class("circular")
            upd_btn.add_css_class("flat")
            upd_btn.connect("clicked", lambda _b, mid=mod.id: self.request_install(mid))

            rm_btn = Gtk.Button(
                icon_name="user-trash-symbolic",
                tooltip_text=f"Uninstall {mod.name}",
                sensitive=can_act,
                valign=Gtk.Align.CENTER,
            )
            rm_btn.add_css_class("circular")
            rm_btn.add_css_class("flat")
            rm_btn.add_css_class("mod-remove-btn")
            rm_btn.connect("clicked", lambda _b, mid=mod.id: self.request_uninstall(mid))

            action_box.append(upd_btn)
            action_box.append(rm_btn)
        else:
            inst_btn = Gtk.Button(
                label="Install",
                sensitive=can_act,
                valign=Gtk.Align.CENTER,
            )
            inst_btn.add_css_class("pill")
            inst_btn.add_css_class("suggested-action")
            inst_btn.add_css_class("mod-action-btn")
            if self._game_running:
                inst_btn.set_tooltip_text("Close the running game before installing mods")
            elif self._repo is None:
                inst_btn.set_tooltip_text("Select your VIctory-xmem repository first")
            else:
                inst_btn.set_tooltip_text(f"Download and install latest {mod.name}")
            inst_btn.connect("clicked", lambda _b, mid=mod.id: self.request_install(mid))
            action_box.append(inst_btn)

        top_row.append(icon_badge)
        top_row.append(title_col)
        top_row.append(action_box)
        card.append(top_row)

        # Summary text — full natural wrapping, zero clipping or ellipsizing
        summary_lbl = Gtk.Label(
            label=mod.summary,
            xalign=0,
            yalign=0,
            wrap=True,
            wrap_mode=Pango.WrapMode.WORD_CHAR,
            max_width_chars=44,
            vexpand=True,
        )
        summary_lbl.add_css_class("mod-tile-summary")
        card.append(summary_lbl)

        # Footer: verification badge + metadata pills + Details button
        footer = Gtk.Box(orientation=Gtk.Orientation.HORIZONTAL, spacing=8, margin_top=2)
        pills = _make_wrap_box(child_spacing=6, line_spacing=5)

        _wrap_append(pills, _make_status_pill(mod))

        if is_installed and rec is not None:
            if not rec.enabled:
                _wrap_append(pills, _make_pill("Disabled", css_class="mod-pill-warn", icon_name="media-playback-pause-symbolic"))
            else:
                ver_tag = f"Installed · {rec.version}" if rec.version and rec.version not in ("installed", "manual") else "Installed"
                _wrap_append(pills, _make_pill(ver_tag, css_class="mod-pill-installed", icon_name="object-select-symbolic"))
            upd = self._mod_updates.get(mod.id)
            if upd is not None and upd.has_update:
                _wrap_append(
                    pills,
                    _make_pill(
                        f"Update: {upd.latest_version}",
                        css_class="mod-pill-warn",
                        icon_name="software-update-available-symbolic",
                    ),
                )

        if mod.is_framework:
            _wrap_append(pills, _make_pill("Framework · Exclusive", css_class="mod-pill-framework"))

        for dep_id in mod.dependencies:
            dep_entry = self._catalog.mod_by_id(dep_id)
            dep_name = dep_entry.name.split(" (", 1)[0] if dep_entry else dep_id
            if dep_id in caps:
                _wrap_append(
                    pills,
                    _make_pill(f"{dep_name} Ready", css_class="mod-pill-installed", icon_name="object-select-symbolic"),
                )
            else:
                _wrap_append(
                    pills,
                    _make_pill(f"Requires {dep_name}", css_class="mod-pill-warn", icon_name="dialog-warning-symbolic"),
                )

        if mod.requires_game_dir:
            if self._game_dir_valid:
                _wrap_append(pills, _make_pill("Game Folder Ready"))
            else:
                _wrap_append(
                    pills,
                    _make_pill("Needs GAME Folder", css_class="mod-pill-warn", icon_name="dialog-warning-symbolic"),
                )

        if not mod.dependencies and not mod.is_framework and not mod.requires_game_dir:
            _wrap_append(pills, _make_pill(mod.source_label))

        details_btn = Gtk.Button(valign=Gtk.Align.CENTER)
        details_btn.add_css_class("flat")
        details_btn.add_css_class("mod-details-btn")
        details_content = Gtk.Box(orientation=Gtk.Orientation.HORIZONTAL, spacing=4)
        details_content.append(Gtk.Label(label="Details"))
        details_content.append(Gtk.Image(icon_name="go-next-symbolic", pixel_size=12))
        details_btn.set_child(details_content)
        details_btn.set_tooltip_text(f"View full details, controls, and dependencies for {mod.name}")
        details_btn.connect("clicked", lambda _b, mid=mod.id: self.open_mod_detail(mid))

        footer.append(pills)
        footer.append(details_btn)
        card.append(footer)

        # Clicking anywhere on the mod card opens the detail dialog (skipping clicks on inner buttons).
        card.set_cursor(Gdk.Cursor.new_from_name("pointer", None))
        click_gesture = Gtk.GestureClick(button=1)

        def _on_card_released(
            _gesture: Gtk.GestureClick,
            _n_press: int,
            x: float,
            y: float,
            c: Gtk.Box = card,
            mid: str = mod.id,
        ) -> None:
            if not _is_inside_button(c, x, y):
                self.open_mod_detail(mid)

        click_gesture.connect("released", _on_card_released)
        card.add_controller(click_gesture)

        return card

    def _populate_installed_view(self) -> None:
        matches = filter_mods(
            self._catalog,
            self._installed,
            query=self._search_query,
            category=self._selected_category,
            installed_only=True,
        )
        q_tokens = [t for t in self._search_query.strip().lower().split() if t]
        local_matches = [
            m
            for m in self._local_mods
            if (self._selected_category == "all")
            and all(
                tok in f"{m.display_name} {m.location} {m.kind} {m.inspection.badge_label if m.inspection else ''}".lower()
                for tok in q_tokens
            )
        ]

        if not self._installed and not self._local_mods:
            status = Adw.StatusPage(
                icon_name="application-x-addon-symbolic",
                title="No Mods Installed Yet",
                description="Browse open-source frameworks, character mods, radio stations, and world expansions, or import a local .asi/.dll/.luau file.",
            )
            btn_row = Gtk.Box(orientation=Gtk.Orientation.HORIZONTAL, spacing=8, halign=Gtk.Align.CENTER)
            btn = Gtk.Button(label="Browse All Mods")
            btn.add_css_class("pill")
            btn.add_css_class("suggested-action")
            btn.connect("clicked", self._reset_filters)
            btn_row.append(btn)
            if self._on_import_local_mod is not None and self._repo is not None:
                imp_btn = Gtk.Button(label="Add Local Mod…")
                imp_btn.add_css_class("pill")
                imp_btn.connect("clicked", lambda _b: self._on_import_local_mod())
                btn_row.append(imp_btn)
            status.set_child(btn_row)
            self._installed_box.append(status)
            self._content_stack.set_visible_child_name("installed")
            return

        if not matches and not local_matches:
            self._empty_status.set_title("No Installed Mods Match Filter")
            self._empty_status.set_description("Clear your search or category filter to view all installed mods.")
            self._content_stack.set_visible_child_name("empty")
            return

        can_act = (self._repo is not None) and (not self._busy) and (not self._game_running)

        if matches:
            group = Adw.PreferencesGroup(
                title=esc("Installed Catalog Mods"),
                description=esc(
                    f"Stored under {mods_dir_path(self._repo)} — toggle switches to disable without losing configs."
                    if self._repo is not None
                    else "Installed mods tracked in local/mods/manifests."
                ),
            )

            for mod in matches:
                rec = self._installed[mod.id]
                cat = self._catalog.category_by_id(mod.category)
                accent = cat.accent if cat else "blue"
                upd = self._mod_updates.get(mod.id)

                sub_parts = []
                if not rec.enabled:
                    sub_parts.append("Disabled")
                if rec.version:
                    sub_parts.append(f"Version {rec.version}")
                if upd is not None and upd.has_update:
                    sub_parts.append(f"Update available: {upd.latest_version}")
                if rec.file_count:
                    noun = "file" if rec.file_count == 1 else "files"
                    sub_parts.append(f"{rec.file_count} {noun}")
                elif rec.manual:
                    sub_parts.append("Detected on disk")
                sub_parts.append(mod.install_location_label)
                if cat is not None:
                    sub_parts.append(cat.short_title)

                row = make_action_row(mod.name, " · ".join(sub_parts))
                row.set_activatable(True)
                row.connect("activated", lambda _r, mid=mod.id: self.open_mod_detail(mid))
                row.add_prefix(_make_icon_badge(mod.icon, accent))

                controls = Gtk.Box(orientation=Gtk.Orientation.HORIZONTAL, spacing=6, valign=Gtk.Align.CENTER)
                controls.append(_make_status_pill(mod))
                if rec.can_toggle and self._on_toggle_mod is not None:
                    sw = Gtk.Switch(active=rec.enabled, valign=Gtk.Align.CENTER, sensitive=can_act)
                    sw.set_tooltip_text(
                        f"Disable {mod.name} (keeps configs)" if rec.enabled else f"Enable {mod.name}"
                    )
                    sw.connect("state-set", self._on_catalog_switch_toggled, mod.id)
                    controls.append(sw)

                details_btn = Gtk.Button(label="Details", valign=Gtk.Align.CENTER)
                details_btn.add_css_class("flat")
                details_btn.connect("clicked", lambda _b, mid=mod.id: self.open_mod_detail(mid))

                if upd is not None and upd.has_update:
                    upd_btn = Gtk.Button(
                        label="Update",
                        tooltip_text=f"Update {mod.name} to {upd.latest_version}",
                        sensitive=can_act,
                        valign=Gtk.Align.CENTER,
                    )
                    upd_btn.add_css_class("pill")
                    upd_btn.add_css_class("suggested-action")
                else:
                    upd_btn = Gtk.Button(
                        icon_name="view-refresh-symbolic",
                        tooltip_text=f"Update / reinstall {mod.name}",
                        sensitive=can_act,
                        valign=Gtk.Align.CENTER,
                    )
                    upd_btn.add_css_class("flat")
                    upd_btn.add_css_class("circular")
                upd_btn.connect("clicked", lambda _b, mid=mod.id: self.request_install(mid))

                rm_btn = Gtk.Button(
                    icon_name="user-trash-symbolic",
                    tooltip_text=f"Uninstall {mod.name}",
                    sensitive=can_act,
                    valign=Gtk.Align.CENTER,
                )
                rm_btn.add_css_class("flat")
                rm_btn.add_css_class("circular")
                rm_btn.add_css_class("mod-remove-btn")
                rm_btn.connect("clicked", lambda _b, mid=mod.id: self.request_uninstall(mid))

                controls.append(details_btn)
                controls.append(upd_btn)
                controls.append(rm_btn)
                row.add_suffix(controls)
                group.add(row)

            self._installed_box.append(group)

        # Mod Profiles & Optional PipeWire Spotify Bridge
        if self._repo is not None and (self._mod_profiles or self._spotify_status is not None):
            prof_group = Adw.PreferencesGroup(
                title=esc("Mod Profiles & Companion Bridges"),
                description=esc(
                    "Switch whole sets of enabled mods in one click (keeping configs intact) or enable the "
                    "managed Linux PipeWire bridge for Spotify Radio."
                ),
            )
            if self._on_save_mod_profile is not None:
                save_prof_btn = Gtk.Button(label="Save Current as Profile…", valign=Gtk.Align.CENTER)
                save_prof_btn.add_css_class("flat")
                save_prof_btn.set_sensitive(can_act)
                save_prof_btn.connect("clicked", lambda _b: self._prompt_save_mod_profile())
                prof_group.set_header_suffix(save_prof_btn)

            for prof in self._mod_profiles:
                n_en = len(prof.enabled_catalog_ids) + len(prof.enabled_local_paths)
                sub = "Disables all mods cleanly without deleting files" if prof.builtin else f"{n_en} enabled mod(s)"
                prow = make_action_row(prof.name, sub)
                pbox = Gtk.Box(orientation=Gtk.Orientation.HORIZONTAL, spacing=6, valign=Gtk.Align.CENTER)
                apply_btn = Gtk.Button(label="Apply", sensitive=can_act)
                if self._on_apply_mod_profile is not None:
                    apply_btn.connect("clicked", lambda _b, slug=prof.slug: self._on_apply_mod_profile(slug))
                pbox.append(apply_btn)
                if not prof.builtin and self._on_delete_mod_profile is not None:
                    del_btn = Gtk.Button(icon_name="user-trash-symbolic", tooltip_text=f"Delete {prof.name}", sensitive=can_act)
                    del_btn.add_css_class("flat")
                    del_btn.connect("clicked", lambda _b, slug=prof.slug: self._on_delete_mod_profile(slug))
                    pbox.append(del_btn)
                prow.add_suffix(pbox)
                prof_group.add(prow)

            if self._spotify_status is not None and self._on_toggle_spotify_bridge is not None:
                sp = self._spotify_status
                sp_row = make_switch_row("Spotify Radio PipeWire Bridge", sp.summary_text)
                sp_row.set_active(sp.enabled)
                sp_row.set_sensitive(can_act and sp.tools_ready)
                sp_row.connect(
                    "notify::active",
                    lambda r, _p: self._on_toggle_spotify_bridge(bool(r.get_active())),
                )
                prof_group.add(sp_row)

            self._installed_box.append(prof_group)

        if local_matches:
            local_group = Adw.PreferencesGroup(
                title=esc("Local & Unmanaged Mods"),
                description=esc(
                    "Discovered directly in local/mods (outside the catalog) and checked with PE64 preflight."
                ),
            )
            for lmod in local_matches:
                sub_parts = []
                if not lmod.enabled:
                    sub_parts.append("Disabled")
                sub_parts.append(lmod.location)
                if lmod.inspection is not None:
                    sub_parts.append(lmod.inspection.badge_label)
                else:
                    sub_parts.append(f"{lmod.kind.upper()} script")
                if lmod.missing_framework:
                    sub_parts.append(f"⚠ Missing {lmod.missing_framework}")
                if lmod.size_bytes > 0:
                    kb = max(1, lmod.size_bytes // 1024)
                    sub_parts.append(f"{kb} KiB")

                accent = "orange" if (lmod.missing_framework or (lmod.inspection and not lmod.inspection.valid)) else "slate"
                icon = "dialog-warning-symbolic" if (lmod.inspection and not lmod.inspection.valid) else "application-x-addon-symbolic"
                row = make_action_row(lmod.display_name, " · ".join(sub_parts))
                row.add_prefix(_make_icon_badge(icon, accent))

                controls = Gtk.Box(orientation=Gtk.Orientation.HORIZONTAL, spacing=6, valign=Gtk.Align.CENTER)
                if self._on_toggle_local_mod is not None:
                    can_enable = lmod.enabled or (lmod.inspection is None or lmod.inspection.valid)
                    sw = Gtk.Switch(
                        active=lmod.enabled,
                        valign=Gtk.Align.CENTER,
                        sensitive=can_act and can_enable,
                    )
                    sw.set_tooltip_text(
                        "Cannot enable invalid binary"
                        if not can_enable
                        else (f"Disable {lmod.display_name}" if lmod.enabled else f"Enable {lmod.display_name}")
                    )
                    sw.connect(
                        "state-set",
                        lambda _sw, state, p=lmod.path: self._on_local_switch_toggled(p, bool(state)),
                    )
                    controls.append(sw)

                if self._on_delete_local_mod is not None:
                    rm_btn = Gtk.Button(
                        icon_name="user-trash-symbolic",
                        tooltip_text=f"Delete {lmod.display_name}",
                        sensitive=can_act,
                        valign=Gtk.Align.CENTER,
                    )
                    rm_btn.add_css_class("flat")
                    rm_btn.add_css_class("circular")
                    rm_btn.add_css_class("mod-remove-btn")
                    rm_btn.connect(
                        "clicked",
                        lambda _b, p=lmod.path: self._on_delete_local_mod(p)
                        if self._on_delete_local_mod is not None
                        else None,
                    )
                    controls.append(rm_btn)

                row.add_suffix(controls)
                local_group.add(row)
            self._installed_box.append(local_group)

        self._content_stack.set_visible_child_name("installed")

    def _on_catalog_switch_toggled(self, switch: Gtk.Switch, state: bool, mod_id: str) -> bool:
        if self._on_toggle_mod is None:
            return False
        if not state:
            self._on_toggle_mod(mod_id, False, [])
            return False
        plan = plan_mod_enable(mod_id, self._catalog, self._installed)
        parent = self._parent_window()
        if plan.conflicts and parent is not None:
            switch.set_active(False)
            self._show_enable_conflict_dialog(parent, plan)
            return True
        self._on_toggle_mod(mod_id, True, [c.id for c in plan.conflicts])
        return False

    def _show_enable_conflict_dialog(self, parent: Gtk.Window, plan: EnablePlan) -> None:
        conflict_names = ", ".join(c.name for c in plan.conflicts)
        dlg = Adw.AlertDialog(
            heading="Switch Active Framework?",
            body=(
                f"{plan.mod.name} conflicts with your currently enabled {conflict_names}.\n\n"
                f"Enabling {plan.mod.name} will automatically disable {conflict_names} (keeping its files and configs on disk)."
            ),
        )
        dlg.add_response("cancel", "Cancel")
        dlg.add_response("switch", f"Disable Conflict & Enable {plan.mod.name.split(' (', 1)[0]}")
        dlg.set_response_appearance("switch", Adw.ResponseAppearance.SUGGESTED)
        dlg.set_default_response("switch")
        dlg.set_close_response("cancel")

        def _on_resp(_d: Adw.AlertDialog, resp: str) -> None:
            if resp == "switch" and self._on_toggle_mod is not None:
                self._on_toggle_mod(plan.mod.id, True, [c.id for c in plan.conflicts])

        dlg.connect("response", _on_resp)
        dlg.present(parent)

    def _on_local_switch_toggled(self, path: Path, state: bool) -> bool:
        if self._on_toggle_local_mod is not None:
            self._on_toggle_local_mod(path, state)
        return False

    # ------------------------------------------------------------------
    # Pre-Flight Dependency / Conflict / Uninstall Flows
    # ------------------------------------------------------------------

    def _parent_window(self) -> Gtk.Window | None:
        root = self.get_root()
        return root if isinstance(root, Gtk.Window) else None

    def request_install(self, mod_id: str) -> None:
        """Validate dependencies, conflicts, and GAME dir before invoking `./tools/mod-install.sh`."""
        if self._repo is None or self._busy or self._game_running:
            return
        plan = plan_mod_install(
            mod_id,
            self._catalog,
            self._installed,
            game_dir_valid=self._game_dir_valid,
        )
        parent = self._parent_window()

        if plan.has_blockers:
            if parent is None:
                return
            dlg = Adw.AlertDialog(
                heading="Game Dump Folder Required",
                body=(
                    f"{plan.mod.name} installs into your GTA VI game dump folder (GAME in run.conf), "
                    "backing up amd_fidelityfx_loader_xbox.dll so uninstall restores it cleanly.\n\n"
                    "Select your Game Dump Folder (containing game_scarlett_master.exe) first."
                ),
            )
            dlg.add_response("cancel", "Cancel")
            dlg.add_response("choose", "Choose Game Folder…")
            dlg.set_response_appearance("choose", Adw.ResponseAppearance.SUGGESTED)
            dlg.set_default_response("choose")
            dlg.set_close_response("cancel")
            dlg.connect("response", lambda _d, r: self._on_choose_game_dir() if r == "choose" else None)
            dlg.present(parent)
            return

        if plan.needs_confirmation and parent is not None:
            self._show_install_plan_dialog(parent, plan)
            return

        self._on_install_mod(mod_id, False, False)

    def _show_install_plan_dialog(self, parent: Gtk.Window, plan: InstallPlan) -> None:
        lines: list[str] = []
        if plan.missing_dependencies:
            dep_names = ", ".join(d.name for d in plan.missing_dependencies)
            lines.append(f"{plan.mod.name} requires {dep_names}, which is not installed yet.")
            lines.append("Xmemlauncher can automatically download and install the required framework first.")
        if plan.conflicts:
            conflict_names = ", ".join(c.name for c in plan.conflicts)
            if lines:
                lines.append("")
            if plan.missing_dependencies:
                lines.append(
                    f"Compatibility conflict: installing the required framework conflicts with your currently installed {conflict_names}."
                )
            else:
                lines.append(
                    f"Compatibility conflict: {plan.mod.name} cannot run at the same time as {conflict_names}."
                )
            lines.append(
                f"Choosing to proceed will cleanly uninstall {conflict_names} first (keeping saved user configs) before installing {plan.mod.name}."
            )

        if plan.conflicts and plan.missing_dependencies:
            heading = "Install Dependency & Replace Conflict?"
            confirm_label = "Replace Conflict & Install"
        elif plan.conflicts:
            heading = "Replace Conflicting Mod?"
            confirm_label = "Replace & Install"
        else:
            dep_short = plan.missing_dependencies[0].name.split(" (", 1)[0]
            heading = f"Install {dep_short} First?"
            confirm_label = f"Install {dep_short} & {plan.mod.name}"

        dlg = Adw.AlertDialog(heading=heading, body="\n".join(lines))
        dlg.add_response("cancel", "Cancel")
        dlg.add_response("proceed", confirm_label)
        dlg.set_response_appearance("proceed", Adw.ResponseAppearance.SUGGESTED)
        dlg.set_default_response("proceed")
        dlg.set_close_response("cancel")

        def _on_resp(_d: Adw.AlertDialog, resp: str) -> None:
            if resp == "proceed":
                self._on_install_mod(
                    plan.mod.id,
                    bool(plan.missing_dependencies),
                    bool(plan.conflicts),
                )

        dlg.connect("response", _on_resp)
        dlg.present(parent)

    def request_uninstall(self, mod_id: str) -> None:
        """Check dependent mods and confirm before invoking `./tools/mod-uninstall.sh`."""
        if self._repo is None or self._busy or self._game_running:
            return
        plan = plan_mod_uninstall(mod_id, self._catalog, self._installed)
        if not plan.is_installed:
            return
        parent = self._parent_window()
        if parent is None:
            self._on_uninstall_mod(mod_id, bool(plan.dependents))
            return
        self._show_uninstall_dialog(parent, plan)

    def _show_uninstall_dialog(self, parent: Gtk.Window, plan: UninstallPlan) -> None:
        lines: list[str] = []
        if plan.dependents:
            names = "\n".join(f"• {d.name}" for d in plan.dependents)
            heading = f"Uninstall {plan.mod.name} Anyway?"
            lines.append(
                f"The following installed mod(s) depend on {plan.mod.name} and may stop working until it is reinstalled:"
            )
            lines.append("")
            lines.append(names)
            lines.append("")
            lines.append("Shared files still owned by other mods and your personal config files will be kept.")
            confirm_label = "Uninstall Anyway"
        else:
            heading = f"Uninstall {plan.mod.name}?"
            lines.append(
                f"Remove {plan.mod.name}'s files from {plan.mod.install_location_label}?"
            )
            if plan.mod.preserve_files:
                lines.append("")
                lines.append("Your custom configuration files are preserved in case you reinstall later.")
            confirm_label = "Uninstall"

        dlg = Adw.AlertDialog(heading=heading, body="\n".join(lines))
        dlg.add_response("cancel", "Cancel")
        dlg.add_response("uninstall", confirm_label)
        dlg.set_response_appearance("uninstall", Adw.ResponseAppearance.DESTRUCTIVE)
        dlg.set_default_response("cancel")
        dlg.set_close_response("cancel")

        def _on_resp(_d: Adw.AlertDialog, resp: str) -> None:
            if resp == "uninstall":
                self._on_uninstall_mod(plan.mod.id, bool(plan.dependents))

        dlg.connect("response", _on_resp)
        dlg.present(parent)

    # ------------------------------------------------------------------
    # Bazaar BzFullView-Inspired Mod Detail Dialog
    # ------------------------------------------------------------------

    def open_mod_detail(self, mod_id: str) -> Adw.Dialog | None:
        """Present a Bazaar-styled full details dialog for `mod_id`."""
        parent = self._parent_window()
        mod = self._catalog.mod_by_id(mod_id)
        if parent is None or mod is None:
            return None

        cat = self._catalog.category_by_id(mod.category)
        accent = cat.accent if cat else "blue"
        rec = self._installed.get(mod.id)
        is_installed = rec is not None
        caps = satisfied_capabilities(self._catalog, self._installed)
        plan = plan_mod_install(mod.id, self._catalog, self._installed, game_dir_valid=self._game_dir_valid)
        can_act = (self._repo is not None) and (not self._busy) and (not self._game_running)

        dlg = Adw.Dialog(
            title=mod.name,
            content_width=700,
            content_height=650,
        )
        self._active_detail_dialog = dlg
        self._active_detail_mod_id = mod.id

        def _on_closed(_d: Adw.Dialog) -> None:
            if self._active_detail_dialog is dlg:
                self._active_detail_dialog = None
                self._active_detail_mod_id = ""

        dlg.connect("closed", _on_closed)

        toolbar = Adw.ToolbarView()
        toolbar.add_top_bar(Adw.HeaderBar())

        scroll = Gtk.ScrolledWindow(
            hscrollbar_policy=Gtk.PolicyType.NEVER,
            vscrollbar_policy=Gtk.PolicyType.AUTOMATIC,
            hexpand=True,
            vexpand=True,
        )
        clamp = Adw.Clamp(maximum_size=650, tightening_threshold=520)
        body = Gtk.Box(
            orientation=Gtk.Orientation.VERTICAL,
            spacing=18,
            margin_top=16,
            margin_bottom=26,
            margin_start=20,
            margin_end=20,
        )

        # 1. Bazaar Header Row: Large Icon + Title/Author + Primary Action Controls
        hdr = Gtk.Box(orientation=Gtk.Orientation.HORIZONTAL, spacing=16)
        hdr.append(_make_icon_badge(mod.icon, accent, large=True))

        name_col = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=4, hexpand=True, valign=Gtk.Align.CENTER)
        name_lbl = Gtk.Label(label=mod.name, xalign=0, wrap=True, wrap_mode=Pango.WrapMode.WORD_CHAR)
        name_lbl.add_css_class("title-1")
        dev_lbl = Gtk.Label(
            label=f"by {mod.author}" + (f" · {mod.repo_slug}" if mod.repo_slug else ""),
            xalign=0,
            wrap=True,
            wrap_mode=Pango.WrapMode.WORD_CHAR,
        )
        dev_lbl.add_css_class("dimmed")
        name_col.append(name_lbl)
        name_col.append(dev_lbl)
        hdr_pills = _make_wrap_box(child_spacing=6, line_spacing=5)
        _wrap_append(hdr_pills, _make_status_pill(mod))
        if is_installed and rec is not None:
            ver_txt = f"Installed ({rec.version})" if rec.version and rec.version != "installed" else "Installed"
            _wrap_append(hdr_pills, _make_pill(ver_txt, css_class="mod-pill-installed", icon_name="object-select-symbolic"))
        name_col.append(hdr_pills)

        ctrl_box = Gtk.Box(orientation=Gtk.Orientation.HORIZONTAL, spacing=8, valign=Gtk.Align.CENTER)
        if is_installed:
            upd_btn = Gtk.Button(label="Update", sensitive=can_act)
            upd_btn.add_css_class("pill")
            upd_btn.add_css_class("suggested-action")
            upd_btn.connect("clicked", lambda _b: (dlg.close(), self.request_install(mod.id)))

            rm_btn = Gtk.Button(
                icon_name="user-trash-symbolic",
                tooltip_text=f"Uninstall {mod.name}",
                sensitive=can_act,
            )
            rm_btn.add_css_class("circular")
            rm_btn.add_css_class("destructive-action")
            rm_btn.connect("clicked", lambda _b: (dlg.close(), self.request_uninstall(mod.id)))
            ctrl_box.append(upd_btn)
            ctrl_box.append(rm_btn)
        else:
            inst_btn = Gtk.Button(label="Install", sensitive=can_act)
            inst_btn.add_css_class("pill")
            inst_btn.add_css_class("suggested-action")
            inst_btn.connect("clicked", lambda _b: (dlg.close(), self.request_install(mod.id)))
            ctrl_box.append(inst_btn)

        hdr.append(name_col)
        hdr.append(ctrl_box)
        body.append(hdr)

        # 2. Bazaar Context Bar (4 homogeneous context tiles)
        ctx_bar = Gtk.Box(orientation=Gtk.Orientation.HORIZONTAL, spacing=10, homogeneous=True)
        dep_summary = "Standalone"
        dep_css = "mod-context-lozenge-ok"
        if mod.is_framework:
            dep_summary = "Core Framework"
            dep_css = ""
        elif mod.dependencies:
            dep_names = ", ".join(
                (self._catalog.mod_by_id(d).name.split(" (", 1)[0] if self._catalog.mod_by_id(d) else d)
                for d in mod.dependencies
            )
            if all(d in caps for d in mod.dependencies):
                dep_summary = f"{dep_names} ✓"
                dep_css = "mod-context-lozenge-ok"
            else:
                dep_summary = f"Needs {dep_names}"
                dep_css = "mod-context-lozenge-warn"
        elif mod.requires_game_dir:
            dep_summary = "GAME Folder ✓" if self._game_dir_valid else "Needs GAME"
            dep_css = "mod-context-lozenge-ok" if self._game_dir_valid else "mod-context-lozenge-warn"

        _pill_cls, _status_icon, status_loz_css = _STATUS_BADGE_STYLE.get(
            mod.status, _STATUS_BADGE_STYLE["untested"]
        )
        tiles_data = [
            ("Status", mod.status_label, status_loz_css, mod.status_description),
            ("Category", cat.short_title if cat else mod.category, "", ""),
            ("License", mod.license or "Open Source", "mod-context-lozenge-ok", ""),
            ("Requirements", dep_summary, dep_css, ""),
        ]
        for label_txt, lozenge_txt, loz_css, tile_tip in tiles_data:
            tile = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=6, halign=Gtk.Align.FILL)
            tile.add_css_class("mod-context-tile")
            if tile_tip:
                tile.set_tooltip_text(tile_tip)
            loz_slot = Adw.Bin(halign=Gtk.Align.FILL, valign=Gtk.Align.CENTER, hexpand=True, vexpand=True)
            loz_pill = Adw.Bin(halign=Gtk.Align.CENTER, valign=Gtk.Align.CENTER)
            loz_pill.add_css_class("mod-context-lozenge")
            if loz_css:
                loz_pill.add_css_class(loz_css)
            loz = Gtk.Label(
                label=lozenge_txt,
                halign=Gtk.Align.CENTER,
                valign=Gtk.Align.CENTER,
                xalign=0.5,
                justify=Gtk.Justification.CENTER,
                wrap=True,
                wrap_mode=Pango.WrapMode.WORD_CHAR,
                max_width_chars=12,
            )
            loz_pill.set_child(loz)
            loz_slot.set_child(loz_pill)
            cap = Gtk.Label(label=label_txt, halign=Gtk.Align.CENTER, valign=Gtk.Align.END)
            cap.add_css_class("caption")
            cap.add_css_class("dimmed")
            tile.append(loz_slot)
            tile.append(cap)
            ctx_bar.append(tile)
        body.append(ctx_bar)

        # 2b. Untested status callout so users see compatibility status clearly before installing
        if mod.status == "untested":
            untested_callout = Gtk.Box(orientation=Gtk.Orientation.HORIZONTAL, spacing=12)
            untested_callout.add_css_class("mod-callout-error")
            untested_callout.append(Gtk.Image(icon_name="security-low-symbolic", pixel_size=20, valign=Gtk.Align.START))
            u_col = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=4, hexpand=True)
            u_title = Gtk.Label(label="Untested on VIctory-xmem", xalign=0, wrap=True)
            u_title.add_css_class("heading")
            u_body = Gtk.Label(
                label=mod.status_description,
                xalign=0,
                wrap=True,
                wrap_mode=Pango.WrapMode.WORD_CHAR,
            )
            u_col.append(u_title)
            u_col.append(u_body)
            untested_callout.append(u_col)
            body.append(untested_callout)

        # 3. Callout Card when missing dependencies or conflicts exist
        if plan.missing_dependencies or plan.conflicts or plan.has_blockers:
            callout = Gtk.Box(orientation=Gtk.Orientation.HORIZONTAL, spacing=12)
            callout.add_css_class("mod-callout-warn")
            callout.append(Gtk.Image(icon_name="dialog-warning-symbolic", pixel_size=20, valign=Gtk.Align.START))
            c_col = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=4, hexpand=True)
            warn_parts: list[str] = []
            if plan.has_blockers:
                warn_parts.append("Configure your Game Dump Folder (GAME in run.conf) before installing.")
            if plan.missing_dependencies:
                names = ", ".join(d.name for d in plan.missing_dependencies)
                warn_parts.append(f"Requires {names}. Clicking Install will offer to install it automatically.")
            if plan.conflicts:
                names = ", ".join(c.name for c in plan.conflicts)
                warn_parts.append(f"Conflicts with currently installed: {names}.")
            w_title = Gtk.Label(label="Before Installing", xalign=0, wrap=True)
            w_title.add_css_class("heading")
            w_body = Gtk.Label(label=" ".join(warn_parts), xalign=0, wrap=True, wrap_mode=Pango.WrapMode.WORD_CHAR)
            c_col.append(w_title)
            c_col.append(w_body)
            callout.append(c_col)
            body.append(callout)

        # 4. Overview & Controls
        desc_box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=8)
        desc_heading = Gtk.Label(label=mod.summary, xalign=0, wrap=True, wrap_mode=Pango.WrapMode.WORD_CHAR)
        desc_heading.add_css_class("title-3")
        desc_body = Gtk.Label(
            label=mod.description,
            xalign=0,
            wrap=True,
            wrap_mode=Pango.WrapMode.WORD_CHAR,
            selectable=True,
        )
        desc_box.append(desc_heading)
        desc_box.append(desc_body)
        body.append(desc_box)

        if mod.controls or mod.compatibility_notes:
            usage_group = Adw.PreferencesGroup(title="Usage &amp; Compatibility")
            if mod.controls:
                ctrl_row = make_action_row("Controls & Usage", mod.controls)
                ctrl_row.add_prefix(Gtk.Image(icon_name="input-gaming-symbolic"))
                if mod.hotkeys and self._on_open_hotkeys is not None:
                    hk_btn = Gtk.Button(label="Manage Hotkeys", valign=Gtk.Align.CENTER)
                    hk_btn.add_css_class("flat")
                    hk_btn.connect(
                        "clicked",
                        lambda _b: (dlg.close(), self._on_open_hotkeys()),  # type: ignore[misc]
                    )
                    ctrl_row.add_suffix(hk_btn)
                usage_group.add(ctrl_row)
            if mod.compatibility_notes:
                compat_row = make_action_row("Compatibility Notes", mod.compatibility_notes)
                compat_row.add_prefix(Gtk.Image(icon_name="dialog-information-symbolic"))
                usage_group.add(compat_row)
            body.append(usage_group)

        # 5. Dependencies & Conflicts Group
        if mod.dependencies or mod.conflicts:
            rel_group = Adw.PreferencesGroup(title="Dependencies &amp; Conflicts")
            for dep_id in mod.dependencies:
                dep = self._catalog.mod_by_id(dep_id)
                dep_name = dep.name if dep else dep_id
                dep_ready = dep_id in caps
                row = make_action_row(
                    dep_name,
                    "Installed and ready" if dep_ready else "Required dependency — not installed yet",
                )
                row.add_prefix(
                    Gtk.Image(icon_name="object-select-symbolic" if dep_ready else "dialog-warning-symbolic")
                )
                if not dep_ready and dep is not None:
                    dep_btn = Gtk.Button(label="Install", sensitive=can_act, valign=Gtk.Align.CENTER)
                    dep_btn.add_css_class("pill")
                    dep_btn.connect("clicked", lambda _b, did=dep.id: (dlg.close(), self.request_install(did)))
                    row.add_suffix(dep_btn)
                rel_group.add(row)

            for cid in mod.conflicts:
                conf = self._catalog.mod_by_id(cid)
                conf_name = conf.name if conf else cid
                conf_inst = cid in self._installed
                row = make_action_row(
                    f"Conflicts with {conf_name}",
                    "Currently installed — will be replaced if you install this mod"
                    if conf_inst
                    else "Incompatible if installed together (currently not installed)",
                )
                row.add_prefix(
                    Gtk.Image(icon_name="dialog-warning-symbolic" if conf_inst else "dialog-information-symbolic")
                )
                rel_group.add(row)
            body.append(rel_group)

        # 6. Storage & Links Group
        info_group = Adw.PreferencesGroup(title="Installation &amp; Source")
        loc_detail = mod.install_location_label
        if is_installed and rec is not None:
            parts = [loc_detail]
            if rec.file_count:
                noun = "file" if rec.file_count == 1 else "files"
                parts.append(f"{rec.file_count} {noun} tracked")
            if rec.installed_at_utc:
                parts.append(f"Installed {rec.installed_at_utc[:10]}")
            loc_detail = " · ".join(parts)
        loc_row = make_action_row("Install Location", loc_detail)
        loc_row.add_prefix(Gtk.Image(icon_name="folder-open-symbolic"))
        open_folder_btn = Gtk.Button(label="Open Folder", valign=Gtk.Align.CENTER, sensitive=self._repo is not None)
        open_folder_btn.connect("clicked", lambda _b: self._on_open_mods_dir())
        loc_row.add_suffix(open_folder_btn)
        info_group.add(loc_row)

        if mod.repo_url:
            repo_row = make_action_row("Source Repository", f"{mod.source_label} · {mod.repo_url}")
            repo_row.add_prefix(Gtk.Image(icon_name="web-browser-symbolic"))
            open_url_btn = Gtk.Button(label="Open Page", valign=Gtk.Align.CENTER)
            open_url_btn.connect("clicked", lambda _b, url=mod.repo_url: dialogs.open_uri(parent, url))
            repo_row.add_suffix(open_url_btn)
            info_group.add(repo_row)

        body.append(info_group)

        clamp.set_child(body)
        scroll.set_child(clamp)
        toolbar.set_content(scroll)
        dlg.set_child(toolbar)
        dlg.present(parent)
        return dlg

    def _prompt_save_mod_profile(self) -> None:
        if self._on_save_mod_profile is None:
            return
        dlg = Adw.AlertDialog.new(
            "Save Mod Profile",
            "Save your currently enabled catalog and local mods as a reusable one-click profile.",
        )
        entry = Gtk.Entry(placeholder_text="e.g., QOL Only or Full Modded")
        entry.set_activates_default(True)
        dlg.set_extra_child(entry)
        dlg.add_response("cancel", "Cancel")
        dlg.add_response("save", "Save Profile")
        dlg.set_response_appearance("save", Adw.ResponseAppearance.SUGGESTED)
        dlg.set_default_response("save")
        dlg.set_close_response("cancel")

        def _on_resp(_d: Adw.AlertDialog, resp: str) -> None:
            if resp == "save" and self._on_save_mod_profile is not None:
                self._on_save_mod_profile(entry.get_text().strip())

        dlg.connect("response", _on_resp)
        dlg.present(self)
