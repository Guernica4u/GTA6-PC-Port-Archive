"""Play & Status dashboard page: start/stop game, readiness overview, updates, live logs."""

from __future__ import annotations

from collections.abc import Callable, Sequence
from datetime import datetime
from pathlib import Path

import gi

gi.require_version("Gtk", "4.0")
gi.require_version("Adw", "1")

from gi.repository import Adw, Gdk, Gtk

from victory_launcher.core.commands import profile_dir_path
from victory_launcher.core.crash_recovery import CrashDiagnosis
from victory_launcher.core.readiness import (
    ReadinessReport,
    StepStatus,
    resolve_framegen_multiplier,
    resolve_framegen_provider,
)
from victory_launcher.core.run_conf import RunConfDocument
from victory_launcher.core.sessions import SessionHistorySummary, format_playtime
from victory_launcher.core.updates import UpdateState, UpdateStatus
from victory_launcher.core.version_control import (
    BranchCatalogState,
    BranchChannel,
    VersionHistoryState,
    format_step_list,
)
from victory_launcher.ui.log_viewer import FilterableLogView
from victory_launcher.ui.markup import esc, make_action_row
from victory_launcher.ui.responsive import ResponsivePage


def _pill_class(status: StepStatus) -> tuple[str, str]:
    if status is StepStatus.OK:
        return "Ready", "pill-ok"
    if status is StepStatus.NEEDS_ACTION:
        return "Needed", "pill-error"
    if status is StepStatus.WARNING:
        return "Pending", "pill-warning"
    return "Optional", "pill-neutral"


class DashboardPage(Gtk.Box):
    """Main landing page for starting/stopping VIctory and viewing live status & logs."""

    def __init__(
        self,
        *,
        on_play: Callable[[bool], None],
        on_stop: Callable[[], None],
        on_choose_repo: Callable[[], None],
        on_choose_game_dir: Callable[[], None],
        on_open_profile_dir: Callable[[], None],
        on_check_updates: Callable[[], None],
        on_open_update_dialog: Callable[[], None],
        on_switch_branch: Callable[[str], None],
        on_revert_commit: Callable[[], None],
        on_return_to_branch: Callable[[], None],
        on_open_prepare: Callable[[], None],
        on_run_missing_steps: Callable[[], None],
        on_recheck_setup: Callable[[], None],
        on_quick_step: Callable[[str], None],
        on_load_last_log: Callable[[], None],
        on_create_report: Callable[[], None],
        on_get_code: Callable[[], None],
        on_add_to_steam: Callable[[], None],
        on_quick_play_shortcut: Callable[[], None] | None = None,
        on_recovery_action: Callable[[str], None] | None = None,
    ) -> None:
        super().__init__(orientation=Gtk.Orientation.VERTICAL, vexpand=True, hexpand=True)
        self._on_play = on_play
        self._on_stop = on_stop
        self._on_quick_step = on_quick_step
        self._on_switch_branch = on_switch_branch
        self._on_recovery_action = on_recovery_action
        self._running = False
        self._active_task_label = ""
        self._readiness: ReadinessReport | None = None
        self._version_history: VersionHistoryState | None = None
        self._branch_catalog: BranchCatalogState | None = None
        self._branch_choices: list[BranchChannel] = []
        self._updating_branch_dropdown = False
        self._readiness_action_buttons: list[Gtk.Button] = []

        self._page = ResponsivePage()
        self.append(self._page)

        # --- Hero Launch Card ---
        hero_group = Adw.PreferencesGroup()
        hero_card = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=12)
        hero_card.add_css_class("card")
        hero_card.add_css_class("hero-card")

        top_row = Gtk.Box(orientation=Gtk.Orientation.HORIZONTAL, spacing=16)
        title_box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=4, hexpand=True)
        self._hero_title = Gtk.Label(
            label="VIctory-xmem",
            xalign=0,
            wrap=True,
        )
        self._hero_title.add_css_class("title-2")
        self._hero_subtitle = Gtk.Label(
            label="Select your VIctory-xmem repository to get started.",
            xalign=0,
            wrap=True,
        )
        self._hero_subtitle.add_css_class("dimmed")
        title_box.append(self._hero_title)
        title_box.append(self._hero_subtitle)

        btn_box = Gtk.Box(orientation=Gtk.Orientation.HORIZONTAL, spacing=8, valign=Gtk.Align.CENTER)
        self._stale_btn = Gtk.Button(label="Run Stale Build")
        self._stale_btn.set_tooltip_text("Launch existing binary with RUN_STALE=1")
        self._stale_btn.add_css_class("pill")
        self._stale_btn.set_visible(False)
        self._stale_btn.connect("clicked", lambda _b: self._on_play(True))

        self._play_btn = Gtk.Button(label="Play")
        self._play_btn.add_css_class("pill")
        self._play_btn.add_css_class("suggested-action")
        self._play_btn.connect("clicked", self._on_primary_clicked)

        self._get_code_btn = Gtk.Button(label="Download VIctory xmem…")
        self._get_code_btn.set_tooltip_text("Clone the VIctory xmem repository into a folder you choose")
        self._get_code_btn.add_css_class("pill")
        self._get_code_btn.add_css_class("suggested-action")
        self._get_code_btn.set_visible(False)
        self._get_code_btn.connect("clicked", lambda _b: on_get_code())

        self._steam_btn = Gtk.Button(label="Add to Steam…")
        self._steam_btn.set_tooltip_text("Add or update a Non-Steam Game shortcut in Steam")
        self._steam_btn.add_css_class("pill")
        self._steam_btn.set_visible(False)
        self._steam_btn.connect("clicked", lambda _b: on_add_to_steam())

        btn_box.append(self._steam_btn)
        btn_box.append(self._stale_btn)
        btn_box.append(self._get_code_btn)
        btn_box.append(self._play_btn)

        top_row.append(title_box)
        top_row.append(btn_box)
        hero_card.append(top_row)

        self._profile_summary = Gtk.Label(label="", xalign=0, wrap=True)
        self._profile_summary.add_css_class("caption")
        self._profile_summary.add_css_class("dimmed")
        hero_card.append(self._profile_summary)

        hero_group.add(hero_card)
        self._page.add(hero_group)

        # --- Inline Crash Recovery Card (revealed on unintended non-zero Play exit) ---
        self._recovery_group = Adw.PreferencesGroup()
        self._recovery_group.set_visible(False)
        recovery_card = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=10)
        recovery_card.add_css_class("card")
        recovery_card.add_css_class("recovery-card")

        rec_head = Gtk.Box(orientation=Gtk.Orientation.HORIZONTAL, spacing=12)
        rec_icon = Gtk.Image(icon_name="dialog-error-symbolic", pixel_size=28, valign=Gtk.Align.START)
        rec_icon.add_css_class("recovery-icon")
        rec_title_box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=4, hexpand=True)
        self._recovery_title = Gtk.Label(label="", xalign=0, wrap=True)
        self._recovery_title.add_css_class("title-4")
        self._recovery_title.add_css_class("recovery-title")
        self._recovery_summary = Gtk.Label(label="", xalign=0, wrap=True)
        self._recovery_summary.add_css_class("body")
        rec_title_box.append(self._recovery_title)
        rec_title_box.append(self._recovery_summary)

        rec_dismiss = Gtk.Button(
            icon_name="window-close-symbolic",
            tooltip_text="Dismiss recovery notice",
            valign=Gtk.Align.START,
        )
        rec_dismiss.add_css_class("flat")
        rec_dismiss.add_css_class("circular")
        rec_dismiss.connect("clicked", lambda _b: self.clear_crash_recovery())

        rec_head.append(rec_icon)
        rec_head.append(rec_title_box)
        rec_head.append(rec_dismiss)
        recovery_card.append(rec_head)

        self._recovery_evidence = Gtk.Label(label="", xalign=0, wrap=True, selectable=True)
        self._recovery_evidence.add_css_class("recovery-evidence")
        self._recovery_evidence.set_visible(False)
        recovery_card.append(self._recovery_evidence)

        self._recovery_actions_box = Gtk.Box(orientation=Gtk.Orientation.HORIZONTAL, spacing=8)
        recovery_card.append(self._recovery_actions_box)

        self._recovery_group.add(recovery_card)
        self._page.add(self._recovery_group)

        # --- Crash & Diagnostic Report (deliberately red so it is found when something broke) ---
        diag_group = Adw.PreferencesGroup()
        diag_card = Gtk.Box(orientation=Gtk.Orientation.HORIZONTAL, spacing=14)
        diag_card.add_css_class("card")
        diag_card.add_css_class("diagnostic-card")
        diag_icon = Gtk.Image(icon_name="dialog-warning-symbolic", pixel_size=32, valign=Gtk.Align.CENTER)
        diag_icon.add_css_class("diagnostic-icon")
        diag_text = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=2, hexpand=True, valign=Gtk.Align.CENTER)
        diag_title = Gtk.Label(label="Game crashed or won’t start?", xalign=0, wrap=True)
        diag_title.add_css_class("heading")
        diag_body = Gtk.Label(
            label=(
                "Create one file with every log and system detail the maintainers need, "
                "then report it on GitHub or send it to them privately on Fluxer."
            ),
            xalign=0,
            wrap=True,
        )
        diag_body.add_css_class("body")
        diag_text.append(diag_title)
        diag_text.append(diag_body)
        self._report_btn = Gtk.Button(label="Create Diagnostic Report", valign=Gtk.Align.CENTER)
        self._report_btn.add_css_class("pill")
        self._report_btn.add_css_class("destructive-action")
        self._report_btn.set_tooltip_text("Collect logs, run.conf, hardware and driver details into one file")
        self._report_btn.connect("clicked", lambda _b: on_create_report())
        diag_card.append(diag_icon)
        diag_card.append(diag_text)
        diag_card.append(self._report_btn)
        diag_group.add(diag_card)
        self._diag_card = diag_card
        self._page.add(diag_group)

        # --- Paths & Repository Version Group ---
        repo_group = Adw.PreferencesGroup(title=esc("Repository & Version"))

        self._repo_row = make_action_row("VIctory-xmem Repository", "Not configured")
        self._repo_row.set_subtitle_selectable(True)
        repo_btn = Gtk.Button(label="Change…", valign=Gtk.Align.CENTER)
        repo_btn.connect("clicked", lambda _b: on_choose_repo())
        self._repo_row.add_suffix(repo_btn)
        repo_group.add(self._repo_row)

        self._game_row = make_action_row("Game Dump Folder (GAME)", "Not set in run.conf")
        self._game_row.set_subtitle_selectable(True)
        game_btn = Gtk.Button(label="Browse…", valign=Gtk.Align.CENTER)
        game_btn.connect("clicked", lambda _b: on_choose_game_dir())
        self._game_row.add_suffix(game_btn)
        repo_group.add(self._game_row)

        self._profile_dir_row = make_action_row(
            "Saves & Profile Folder",
            "Select your VIctory-xmem repository first",
        )
        self._profile_dir_row.set_subtitle_selectable(True)
        self._open_profile_btn = Gtk.Button(label="Open Folder", valign=Gtk.Align.CENTER)
        self._open_profile_btn.set_tooltip_text(
            "Open the game's saves and profile settings directory in your file manager"
        )
        self._open_profile_btn.set_sensitive(False)
        self._open_profile_btn.connect("clicked", lambda _b: on_open_profile_dir())
        self._profile_dir_row.add_suffix(self._open_profile_btn)
        repo_group.add(self._profile_dir_row)

        self._quick_play_row = make_action_row(
            "Quick Play Desktop Shortcut",
            "Create an application launcher shortcut that boots VIctory directly via --play",
        )
        self._quick_play_btn = Gtk.Button(label="Create Shortcut…", valign=Gtk.Align.CENTER)
        self._quick_play_btn.set_tooltip_text(
            "Add or remove a Play VIctory-xmem desktop launcher entry (~/.local/share/applications)"
        )
        self._quick_play_btn.set_sensitive(False)
        self._quick_play_btn.connect(
            "clicked",
            lambda _b: on_quick_play_shortcut() if on_quick_play_shortcut is not None else None,
        )
        self._quick_play_row.add_suffix(self._quick_play_btn)
        repo_group.add(self._quick_play_row)

        self._branch_row = make_action_row("Release Branch", "Checking available GitHub branches…")
        branch_controls = Gtk.Box(orientation=Gtk.Orientation.HORIZONTAL, spacing=6, valign=Gtk.Align.CENTER)
        self._branch_dropdown = Gtk.DropDown(model=Gtk.StringList.new(["Main (Stable)"]), valign=Gtk.Align.CENTER)
        self._branch_dropdown.set_sensitive(False)
        self._branch_dropdown.set_tooltip_text(
            "Choose a GitHub release channel (Main, Test, and Unstable once published)"
        )
        self._branch_dropdown.connect("notify::selected", self._on_branch_selection_changed)
        self._switch_branch_btn = Gtk.Button(label="Switch…", valign=Gtk.Align.CENTER)
        self._switch_branch_btn.set_tooltip_text(
            "Switch to the selected GitHub branch and automatically check whether setup steps need to run again"
        )
        self._switch_branch_btn.set_sensitive(False)
        self._switch_branch_btn.connect("clicked", self._on_switch_branch_clicked)
        branch_controls.append(self._branch_dropdown)
        branch_controls.append(self._switch_branch_btn)
        self._branch_row.add_suffix(branch_controls)
        repo_group.add(self._branch_row)

        self._version_row = make_action_row("Version & Rollback", "Checking git history…")
        self._version_row.set_subtitle_selectable(True)
        version_btns = Gtk.Box(orientation=Gtk.Orientation.HORIZONTAL, spacing=6, valign=Gtk.Align.CENTER)
        self._return_branch_btn = Gtk.Button(label="Return to Branch")
        self._return_branch_btn.set_tooltip_text("Return from detached rollback back to your branch tip")
        self._return_branch_btn.set_visible(False)
        self._return_branch_btn.connect("clicked", lambda _b: on_return_to_branch())
        self._revert_btn = Gtk.Button(label="Revert 1 Commit")
        self._revert_btn.set_tooltip_text(
            "Step back to the previous commit (repeatable one commit at a time) and check whether setup steps need to run again"
        )
        self._revert_btn.set_sensitive(False)
        self._revert_btn.connect("clicked", lambda _b: on_revert_commit())
        version_btns.append(self._return_branch_btn)
        version_btns.append(self._revert_btn)
        self._version_row.add_suffix(version_btns)
        repo_group.add(self._version_row)

        self._update_row = make_action_row("Repository Updates", "Checking…")
        update_btns = Gtk.Box(orientation=Gtk.Orientation.HORIZONTAL, spacing=6, valign=Gtk.Align.CENTER)
        self._update_details_btn = Gtk.Button(label="Details…")
        self._update_details_btn.set_visible(False)
        self._update_details_btn.connect("clicked", lambda _b: on_open_update_dialog())
        check_now_btn = Gtk.Button(icon_name="view-refresh-symbolic", tooltip_text="Check for Updates Now")
        check_now_btn.add_css_class("flat")
        check_now_btn.connect("clicked", lambda _b: on_check_updates())
        update_btns.append(self._update_details_btn)
        update_btns.append(check_now_btn)
        self._update_row.add_suffix(update_btns)
        repo_group.add(self._update_row)

        self._page.add(repo_group)

        # --- Setup & Readiness Check Group ---
        self._readiness_group = Adw.PreferencesGroup(
            title=esc("Setup & Readiness Check"),
            description=esc(
                "Checks whether setup, drivers, build, shaders, or pipelines need to run again."
            ),
        )
        readiness_header_btns = Gtk.Box(
            orientation=Gtk.Orientation.HORIZONTAL,
            spacing=6,
            valign=Gtk.Align.CENTER,
        )
        self._run_missing_btn = Gtk.Button(label="Run Needed Steps")
        self._run_missing_btn.add_css_class("suggested-action")
        self._run_missing_btn.set_tooltip_text(
            "Run every missing or out-of-date setup, driver, build, shader, and pipeline step in order"
        )
        self._run_missing_btn.set_visible(False)
        self._run_missing_btn.connect("clicked", lambda _b: on_run_missing_steps())
        recheck_btn = Gtk.Button(
            icon_name="view-refresh-symbolic",
            tooltip_text="Re-check whether any setup, driver, build, or cache step needs to run again",
        )
        recheck_btn.add_css_class("flat")
        recheck_btn.connect("clicked", lambda _b: on_recheck_setup())
        open_prep_btn = Gtk.Button(label="Prepare & Build")
        open_prep_btn.add_css_class("flat")
        open_prep_btn.connect("clicked", lambda _b: on_open_prepare())
        readiness_header_btns.append(self._run_missing_btn)
        readiness_header_btns.append(recheck_btn)
        readiness_header_btns.append(open_prep_btn)
        self._readiness_group.set_header_suffix(readiness_header_btns)
        self._readiness_rows: list[Gtk.Widget] = []
        self._page.add(self._readiness_group)

        # --- Recent Play Sessions & Playtime ---
        self._sessions_group = Adw.PreferencesGroup(
            title=esc("Recent Play Sessions & Playtime"),
            description=esc(
                "Automatically indexed from local/run/play-*.log to track playtime, FPS trends, and regressions."
            ),
        )
        self._playtime_pill = Gtk.Label(label="0m played", valign=Gtk.Align.CENTER)
        self._playtime_pill.add_css_class("status-pill")
        self._playtime_pill.add_css_class("pill-neutral")
        self._sessions_group.set_header_suffix(self._playtime_pill)
        self._sessions_group.set_visible(False)
        self._session_rows: list[Gtk.Widget] = []
        self._on_revert_commit_cb = on_revert_commit
        self._page.add(self._sessions_group)

        # --- Live Output & Play Log ---
        log_group = Adw.PreferencesGroup(
            title=esc("Live Output & Log"),
            description="Filter by Errors, Warnings, Game, or Build, search with Ctrl+F, or copy a redacted log.",
        )
        log_actions = Gtk.Box(orientation=Gtk.Orientation.HORIZONTAL, spacing=6, valign=Gtk.Align.CENTER)
        load_last_btn = Gtk.Button(label="Load last.log")
        load_last_btn.add_css_class("flat")
        load_last_btn.connect("clicked", lambda _b: on_load_last_log())
        log_actions.append(load_last_btn)
        log_group.set_header_suffix(log_actions)

        self._log_viewer = FilterableLogView(min_height=220)
        log_group.add(self._log_viewer)
        self._page.add(log_group)

    def _on_primary_clicked(self, _btn: Gtk.Button) -> None:
        if self._running:
            self._on_stop()
        else:
            self._on_play(False)

    def focus_log_search(self) -> None:
        self._log_viewer.focus_search()

    def append_log(self, line: str) -> None:
        self._log_viewer.append_line(line)

    def append_logs(self, lines: Sequence[str]) -> None:
        self._log_viewer.append_lines(lines)

    def set_log_text(self, text: str) -> None:
        self._log_viewer.set_text(text)

    def clear_log(self) -> None:
        self._log_viewer.clear()

    def set_report_busy(self, busy: bool) -> None:
        self._report_btn.set_sensitive(not busy)
        self._report_btn.set_label("Collecting…" if busy else "Create Diagnostic Report")

    def update_steam_status(self, *, in_steam: bool, shortcut_name: str = "") -> None:
        if in_steam:
            self._steam_btn.set_label("Steam Shortcut…")
            who = f" as {shortcut_name!r}" if shortcut_name else ""
            self._steam_btn.set_tooltip_text(
                f"Already in Steam{who} — click to update options, copy command, or remove"
            )
        else:
            self._steam_btn.set_label("Add to Steam…")
            self._steam_btn.set_tooltip_text("Add or update a Non-Steam Game shortcut in Steam")

    def get_log_text(self) -> str:
        return self._log_viewer.get_full_text()

    def update_session_history(self, summary: SessionHistorySummary | None) -> None:
        for old in self._session_rows:
            self._sessions_group.remove(old)
        self._session_rows.clear()
        if summary is None or not summary.sessions:
            self._sessions_group.set_visible(False)
            return

        self._sessions_group.set_visible(True)
        self._playtime_pill.set_label(
            f"{format_playtime(summary.total_playtime_s)} · {summary.total_sessions} session"
            + ("" if summary.total_sessions == 1 else "s")
        )

        cmp = summary.latest_comparison
        if cmp is not None:
            sign = "+" if cmp.fps_delta >= 0 else ""
            delta_txt = f"{sign}{cmp.fps_delta:.1f} fps vs previous session"
            if cmp.changes:
                detail = f"Changed since last session: {' · '.join(cmp.changes)}"
            else:
                detail = "No commit, Proton, upscaler, or mod changes detected between the last two sessions."
            cmp_row = make_action_row(
                f"Performance Regression Detected ({delta_txt})" if cmp.is_regression else f"Latest Session Trend ({delta_txt})",
                detail,
            )
            pill = Gtk.Label(label=f"{sign}{cmp.fps_delta:.1f} fps", valign=Gtk.Align.CENTER)
            pill.add_css_class("status-pill")
            pill.add_css_class(
                "pill-error" if cmp.is_regression else ("pill-ok" if cmp.fps_delta >= 1.0 else "pill-neutral")
            )
            cmp_row.add_suffix(pill)
            if cmp.is_regression:
                rb_btn = Gtk.Button(label="Revert 1 Commit", valign=Gtk.Align.CENTER)
                rb_btn.connect("clicked", lambda _b: self._on_revert_commit_cb())
                cmp_row.add_suffix(rb_btn)
            self._sessions_group.add(cmp_row)
            self._session_rows.append(cmp_row)

        for sess in summary.sessions[:5]:
            try:
                when = datetime.fromtimestamp(sess.started_ts).strftime("%Y-%m-%d %H:%M")
            except (OSError, OverflowError, ValueError):
                when = sess.session_id
            title = f"{when} · {format_playtime(sess.duration_s)}"
            parts: list[str] = []
            if sess.mean_fps > 0:
                parts.append(f"{sess.mean_fps:.1f} fps avg")
                if sess.low_1pct_fps > 0:
                    parts.append(f"{sess.low_1pct_fps:.1f} 1% low")
            else:
                parts.append("Menu / short session")
            if sess.hitches > 0:
                parts.append(f"{sess.hitches} hitch" + ("" if sess.hitches == 1 else "es"))
            if sess.git_commit:
                parts.append(sess.git_commit)
            if sess.proton_label:
                parts.append(sess.proton_label)
            if sess.upscaler:
                parts.append(sess.upscaler)
            if sess.mods_loaded:
                parts.append(f"{len(sess.mods_loaded)} mod(s)")
            row = make_action_row(title, " · ".join(parts))
            if sess.crashed:
                p = Gtk.Label(label="Crash", valign=Gtk.Align.CENTER)
                p.add_css_class("status-pill")
                p.add_css_class("pill-error")
                row.add_suffix(p)
            elif sess.mean_fps > 0:
                p = Gtk.Label(label=f"{sess.mean_fps:.0f} fps", valign=Gtk.Align.CENTER)
                p.add_css_class("status-pill")
                p.add_css_class("pill-ok" if sess.mean_fps >= 30.0 else "pill-warning")
                row.add_suffix(p)
            self._sessions_group.add(row)
            self._session_rows.append(row)

    def set_running_state(self, *, running: bool, label: str = "", active_scopes: list[str] | None = None) -> None:
        self._running = running
        self._active_task_label = label
        if running:
            self._play_btn.set_visible(True)
            self._play_btn.set_label("Stop")
            self._play_btn.remove_css_class("suggested-action")
            self._play_btn.add_css_class("destructive-action")
            self._play_btn.set_sensitive(True)
            self._stale_btn.set_visible(False)
            scope_note = f" ({', '.join(active_scopes)})" if active_scopes else ""
            self._hero_subtitle.set_label(f"Running: {label or 'Game session'}{scope_note}")
        else:
            self._play_btn.set_label("Play")
            self._play_btn.remove_css_class("destructive-action")
            self._play_btn.add_css_class("suggested-action")
            self._apply_readiness_to_hero()
        self._sync_action_sensitivity()

    def _selected_branch_channel(self) -> BranchChannel | None:
        if not self._branch_choices:
            return None
        idx = self._branch_dropdown.get_selected()
        if 0 <= idx < len(self._branch_choices):
            return self._branch_choices[idx]
        return None

    def _on_branch_selection_changed(self, *_args: object) -> None:
        if self._updating_branch_dropdown:
            return
        self._refresh_branch_row_subtitle()
        self._sync_action_sensitivity()

    def _on_switch_branch_clicked(self, _btn: Gtk.Button) -> None:
        ch = self._selected_branch_channel()
        if ch is not None:
            self._on_switch_branch(ch.branch)

    def _refresh_branch_row_subtitle(self) -> None:
        cat = self._branch_catalog
        if cat is None or not self._branch_choices:
            self._branch_row.set_subtitle("Repository not configured or no branches found")
            return
        selected = self._selected_branch_channel()
        if selected is None:
            return
        is_same_active = (not cat.is_detached) and (selected.branch == cat.current_branch)
        remote_ref = f"{selected.remote}/{selected.branch}" if selected.remote else selected.branch
        if is_same_active:
            sub = f"Active: {selected.title} ({remote_ref}) — {selected.description}"
        else:
            sha_note = f" · {selected.remote_short}" if selected.remote_short else ""
            sub = f"Selected: {selected.title} ({remote_ref}{sha_note}) — {selected.description}"
        self._branch_row.set_subtitle(esc(sub))

    def update_branch_catalog(self, catalog: BranchCatalogState | None) -> None:
        self._branch_catalog = catalog
        self._updating_branch_dropdown = True
        try:
            if catalog is None or not catalog.channels:
                self._branch_choices = []
                self._branch_dropdown.set_model(Gtk.StringList.new(["(unavailable)"]))
                self._branch_dropdown.set_selected(0)
                self._branch_row.set_subtitle("Repository not configured or git branches unavailable")
                return
            prev_selected = self._selected_branch_channel()
            prev_branch = prev_selected.branch if prev_selected is not None else ""
            self._branch_choices = list(catalog.channels)
            labels = [ch.title for ch in self._branch_choices]
            self._branch_dropdown.set_model(Gtk.StringList.new(labels))
            # Keep user's pending dropdown pick if still present and different from active, else match active branch.
            target_idx = 0
            branch_names = [ch.branch for ch in self._branch_choices]
            if prev_branch and prev_branch in branch_names and prev_branch != catalog.current_branch:
                target_idx = branch_names.index(prev_branch)
            elif not catalog.is_detached and catalog.current_branch in branch_names:
                target_idx = branch_names.index(catalog.current_branch)
            self._branch_dropdown.set_selected(target_idx)
            if catalog.future_channels:
                future_list = ", ".join(catalog.future_channels)
                self._branch_dropdown.set_tooltip_text(
                    f"Choose a GitHub release branch. Future channels ({future_list}) appear automatically once published."
                )
            else:
                self._branch_dropdown.set_tooltip_text("Choose a GitHub release branch.")
            self._refresh_branch_row_subtitle()
        finally:
            self._updating_branch_dropdown = False
        self._sync_action_sensitivity()

    def _sync_action_sensitivity(self) -> None:
        idle = not self._running
        h = self._version_history
        cat = self._branch_catalog
        has_branches = bool(self._branch_choices) and cat is not None
        self._branch_dropdown.set_sensitive(idle and has_branches and len(self._branch_choices) > 1)
        selected = self._selected_branch_channel()
        can_switch_branch = (
            idle
            and has_branches
            and selected is not None
            and (cat.is_detached or selected.branch != cat.current_branch)
        )
        self._switch_branch_btn.set_sensitive(can_switch_branch)
        if can_switch_branch:
            self._switch_branch_btn.add_css_class("suggested-action")
        else:
            self._switch_branch_btn.remove_css_class("suggested-action")
        can_revert = idle and h is not None and h.can_revert
        self._revert_btn.set_sensitive(can_revert)
        if h is not None and not h.can_revert and h.revert_unavailable_reason:
            self._revert_btn.set_tooltip_text(h.revert_unavailable_reason)
        else:
            self._revert_btn.set_tooltip_text(
                "Step back to the previous commit (repeatable one commit at a time) and check whether setup steps need to run again"
            )
        can_return = idle and h is not None and h.can_return_to_branch
        self._return_branch_btn.set_sensitive(can_return)
        has_missing = self._readiness is not None and bool(self._readiness.missing_prepare_steps)
        self._run_missing_btn.set_visible(has_missing)
        self._run_missing_btn.set_sensitive(idle and has_missing)
        for btn in self._readiness_action_buttons:
            btn.set_sensitive(idle)

    def update_version_history(self, history: VersionHistoryState | None) -> None:
        self._version_history = history
        if history is None or history.head is None:
            self._version_row.set_subtitle("Repository not configured or git history unavailable")
            self._return_branch_btn.set_visible(False)
            self._sync_action_sensitivity()
            return
        sub = history.summary_text
        if history.dirty_tracked:
            sub = f"{sub}  ·  uncommitted tracked edits"
        self._version_row.set_subtitle(esc(sub))
        if history.can_return_to_branch:
            self._return_branch_btn.set_label(f"Return to {history.return_branch}")
            self._return_branch_btn.set_visible(True)
        else:
            self._return_branch_btn.set_visible(False)
        self._sync_action_sensitivity()

    def update_repo_and_readiness(
        self,
        repo: Path | None,
        doc: RunConfDocument | None,
        readiness: ReadinessReport | None,
    ) -> None:
        self._readiness = readiness
        self._steam_btn.set_visible(repo is not None)
        self._repo_row.set_subtitle(str(repo) if repo else "Not configured — select your VIctory-xmem folder")
        if repo is None:
            self._profile_dir_row.set_subtitle("Repository not configured")
            self._open_profile_btn.set_sensitive(False)
        else:
            pdir = profile_dir_path(repo)
            self._open_profile_btn.set_sensitive(True)
            if pdir.is_dir():
                try:
                    entries = sum(1 for _ in pdir.iterdir())
                except OSError:
                    entries = 0
                note = f" ({entries} item{'s' if entries != 1 else ''})" if entries else " (empty)"
                self._profile_dir_row.set_subtitle(esc(f"{pdir}{note}"))
            else:
                self._profile_dir_row.set_subtitle(esc(f"{pdir} (will be created when opened)"))

        if doc is None:
            self._game_row.set_subtitle("Repository not configured")
            self._profile_summary.set_label("")
        else:
            game_dir = doc.explicit.get("GAME", "")
            self._game_row.set_subtitle(game_dir if game_dir else "Not set in run.conf")
            console, _ = doc.effective_value("CONSOLE")
            output, _ = doc.effective_value("VICTORY_OUTPUT")
            xess, _ = doc.effective_value("VICTORY_XESS")
            fsr, _ = doc.effective_value("VICTORY_FSR")
            rt, _ = doc.effective_value("VICTORY_BVH_BUILDER")
            preset = doc.display_preset_name()
            diverged = doc.preset_diverged_from()
            xess_active = bool(xess and xess.strip().lower() not in ("0", "off"))
            upscaler_bit = f"XeSS: {xess}" if xess_active else f"FSR 4: {fsr or 'off'}"
            fg_provider = resolve_framegen_provider(doc)
            fg_mult = resolve_framegen_multiplier(doc)
            bits = [
                f"Console: {console or 'series-x'}",
                f"Output: {output or 'default'}",
                upscaler_bit,
                f"Ray Tracing: {'on' if rt != '0' else 'off'}",
            ]
            if fg_provider == "apex":
                bits.append(f"FG: Apex NR {fg_mult}×")
            elif fg_provider == "xefg":
                bits.append(f"FG: XeFG {min(fg_mult, 4)}×")
            elif fg_provider == "fsr":
                bits.append("FG: FSR")
            if preset:
                preset_label = f"custom ({diverged})" if diverged else preset
                bits.insert(0, f"Preset: {preset_label}")
            self._profile_summary.set_label("  ·  ".join(bits))

        for old in self._readiness_rows:
            self._readiness_group.remove(old)
        self._readiness_rows.clear()
        self._readiness_action_buttons.clear()

        if readiness is not None:
            missing = readiness.missing_prepare_steps
            if missing:
                self._readiness_group.set_description(
                    esc(f"{len(missing)} step(s) need to run: {format_step_list(missing)}")
                )
            elif not readiness.game_dir_valid:
                self._readiness_group.set_description(
                    esc("Select your Game Dump Folder above to complete setup checks.")
                )
            else:
                self._readiness_group.set_description(
                    esc("All setup, driver, build, shader, and pipeline checks match this commit.")
                )
            for item in readiness.items:
                row = make_action_row(item.title, item.summary)
                pill_text, pill_cls = _pill_class(item.status)
                pill = Gtk.Label(label=pill_text, valign=Gtk.Align.CENTER)
                pill.add_css_class("status-pill")
                pill.add_css_class(pill_cls)
                row.add_suffix(pill)
                if item.action_label and item.status in (StepStatus.NEEDS_ACTION, StepStatus.WARNING):
                    btn = Gtk.Button(label=item.action_label, valign=Gtk.Align.CENTER)
                    btn.connect("clicked", lambda _b, sid=item.step_id: self._on_quick_step(sid))
                    row.add_suffix(btn)
                    self._readiness_action_buttons.append(btn)
                self._readiness_group.add(row)
                self._readiness_rows.append(row)
        else:
            self._readiness_group.set_description(
                esc("Select your VIctory-xmem repository to run setup and readiness checks.")
            )

        if not self._running:
            self._apply_readiness_to_hero()
        self._sync_action_sensitivity()

    def _apply_readiness_to_hero(self) -> None:
        r = self._readiness
        self._get_code_btn.set_visible(r is None)
        self._play_btn.set_visible(r is not None)
        if r is None:
            self._play_btn.set_sensitive(False)
            self._stale_btn.set_visible(False)
            self._hero_subtitle.set_label(
                "Download VIctory xmem, or pick the folder of a checkout you already have with Change… below."
            )
            return
        if r.can_play:
            self._play_btn.set_sensitive(True)
            self._stale_btn.set_visible(False)
            if r.hdr_missing_surface:
                self._hero_subtitle.set_label(
                    "HDR10 is enabled without Native Wayland or Gamescope HDR — enable Native Wayland below for HDR output."
                )
            elif r.hwrt_enabled and (r.shaders_stale or r.warm_stale):
                self._hero_subtitle.set_label(
                    "Hardware RT is enabled — run Translate Shaders and Warm Pipelines below (or Run Needed Steps) to avoid hitches."
                )
            elif r.shaders_stale or r.warm_stale:
                self._hero_subtitle.set_label(
                    "Ready to play, though shaders or pipelines changed — re-run them below to avoid hitches."
                )
            else:
                self._hero_subtitle.set_label("Ready to launch via ./run.sh play.")
        else:
            self._play_btn.set_sensitive(False)
            drivers_ok = (
                r.mesa_icd_exists
                and not r.mesa_stale
                and r.prefix_exists
                and not r.vkd3d_stale
                and not r.prefix_stale
                and r.msvc_sdk_exists
                and not r.sdk_stale
                and r.dxc_exists
                and not r.dlls_stale
            )
            can_run_stale = r.game_dir_valid and drivers_ok and r.binary.exists and r.binary.is_stale
            self._stale_btn.set_visible(can_run_stale)
            if not r.game_dir_valid:
                self._hero_subtitle.set_label("Set your Game Dump folder (GAME) to enable Play.")
            elif r.mesa_stale:
                self._hero_subtitle.set_label(
                    "Patched Mesa RADV changed on this version — click Run Needed Steps below to rebuild Mesa."
                )
            elif r.vkd3d_stale:
                self._hero_subtitle.set_label(
                    "vkd3d-proton changed on this version — click Run Needed Steps below to rebuild vkd3d."
                )
            elif r.prefix_stale or r.dlls_stale or r.sdk_stale:
                self._hero_subtitle.set_label(
                    "Setup dependencies changed on this version — click Run Needed Steps below."
                )
            elif not r.mesa_icd_exists or not r.binary.exists or not r.prefix_exists:
                self._hero_subtitle.set_label(
                    "Setup or build is incomplete — click Run Needed Steps below before playing."
                )
            elif r.binary.is_stale:
                self._hero_subtitle.set_label(
                    "Checked-out code differs from victory.exe — click Rebuild VIctory below, or use Run Stale Build."
                )
            elif r.framegen_requested and (not r.fsr4_framegen_exists or r.fsr4_stale):
                self._hero_subtitle.set_label(
                    "AMD Frame Generation DLLs are missing or out of date — run Install/Update FSR 4 below."
                )
            elif r.xefg_requested and (not r.xefg_exists or r.xefg_stale):
                self._hero_subtitle.set_label(
                    "Intel XeFG DLLs are missing or out of date — run Install/Update XeFG below."
                )
            elif r.apex_requested and (not r.apex_exists or r.apex_stale):
                self._hero_subtitle.set_label(
                    "Apex NR files are missing or out of date — run Install/Update Apex NR below."
                )
            else:
                self._hero_subtitle.set_label("Check the Setup & Readiness Check below.")

    def update_version_status(self, status: UpdateStatus) -> None:
        sub = status.message
        if status.checked_at_utc:
            sub = f"{sub}  (checked {status.checked_at_utc})"
        self._update_row.set_subtitle(esc(sub))
        self._update_details_btn.set_visible(
            status.state in (UpdateState.UPDATE_AVAILABLE, UpdateState.LOCAL_AHEAD, UpdateState.UP_TO_DATE)
        )

    def show_crash_recovery(self, diagnosis: CrashDiagnosis) -> None:
        """Display the inline Crash Recovery Card with plain-English cause and 1-click fixes."""
        self._recovery_title.set_label(diagnosis.title)
        self._recovery_summary.set_label(diagnosis.summary)
        if diagnosis.evidence:
            self._recovery_evidence.set_label(diagnosis.evidence)
            self._recovery_evidence.set_visible(True)
        else:
            self._recovery_evidence.set_visible(False)

        while (child := self._recovery_actions_box.get_first_child()) is not None:
            self._recovery_actions_box.remove(child)

        for action in diagnosis.actions:
            btn = Gtk.Button(label=action.label)
            btn.add_css_class("pill")
            if action.suggested:
                btn.add_css_class("suggested-action")
            elif action.destructive:
                btn.add_css_class("destructive-action")
            if action.tooltip:
                btn.set_tooltip_text(action.tooltip)
            aid = action.action_id
            btn.connect(
                "clicked",
                lambda _b, action_id=aid: self._on_recovery_action(action_id)
                if self._on_recovery_action is not None
                else None,
            )
            self._recovery_actions_box.append(btn)

        self._recovery_group.set_visible(True)

    def clear_crash_recovery(self) -> None:
        """Hide the inline Crash Recovery Card."""
        self._recovery_group.set_visible(False)

    def update_quick_play_shortcut_status(self, *, installed: bool, repo_ready: bool) -> None:
        self._quick_play_btn.set_sensitive(repo_ready)
        if installed:
            self._quick_play_row.set_subtitle(
                esc("Installed in ~/.local/share/applications — launches VIctory directly via --play")
            )
            self._quick_play_btn.set_label("Manage…")
        else:
            self._quick_play_row.set_subtitle(
                esc("Add a Play VIctory-xmem entry to your desktop launcher (uses --play)")
            )
            self._quick_play_btn.set_label("Create Shortcut…")
