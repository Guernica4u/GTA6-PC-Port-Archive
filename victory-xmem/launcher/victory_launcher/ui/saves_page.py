"""Native Libadwaita Saves & Profiles page: slot inspector, atomic backups, profiles, import, and sync."""

from __future__ import annotations

from collections.abc import Callable
from datetime import datetime
from pathlib import Path

import gi

gi.require_version("Gtk", "4.0")
gi.require_version("Adw", "1")

from gi.repository import Adw, Gtk

from victory_launcher.core.cache_status import format_bytes
from victory_launcher.core.saves import (
    ExternalSaveSource,
    SaveBackupInfo,
    SaveProfilesState,
    SavesInventory,
    SyncFolderStatus,
)
from victory_launcher.ui.markup import esc, make_action_row, make_switch_row
from victory_launcher.ui.responsive import ResponsivePage


def _format_timestamp(ts: float) -> str:
    if ts <= 0:
        return "Unknown date"
    try:
        return datetime.fromtimestamp(ts).strftime("%Y-%m-%d %H:%M")
    except (OSError, OverflowError, ValueError):
        return "Unknown date"


class SavesPage(Gtk.Box):
    """Manage VIctory-xmem story saves, atomic backups, profiles, cross-emulator imports, and sync."""

    def __init__(
        self,
        *,
        on_backup_now: Callable[[str], None],
        on_restore_backup: Callable[[SaveBackupInfo], None],
        on_delete_backup: Callable[[SaveBackupInfo], None],
        on_toggle_auto_backup: Callable[[bool], None],
        on_create_profile: Callable[[str, bool], None],
        on_switch_profile: Callable[[str], None],
        on_delete_profile: Callable[[str], None],
        on_import_source: Callable[[Path, str], None],
        on_pick_import_folder: Callable[[], None],
        on_pick_import_archive: Callable[[], None],
        on_choose_sync_dir: Callable[[], None],
        on_clear_sync_dir: Callable[[], None],
        on_push_sync: Callable[[], None],
        on_pull_sync: Callable[[], None],
        on_open_saves_dir: Callable[[], None],
        on_refresh: Callable[[], None],
    ) -> None:
        super().__init__(orientation=Gtk.Orientation.VERTICAL, vexpand=True, hexpand=True)
        self._on_backup_now = on_backup_now
        self._on_restore_backup = on_restore_backup
        self._on_delete_backup = on_delete_backup
        self._on_toggle_auto_backup = on_toggle_auto_backup
        self._on_create_profile = on_create_profile
        self._on_switch_profile = on_switch_profile
        self._on_delete_profile = on_delete_profile
        self._on_import_source = on_import_source
        self._on_pick_import_folder = on_pick_import_folder
        self._on_pick_import_archive = on_pick_import_archive
        self._on_choose_sync_dir = on_choose_sync_dir
        self._on_clear_sync_dir = on_clear_sync_dir
        self._on_push_sync = on_push_sync
        self._on_pull_sync = on_pull_sync

        self._loading = False
        self._game_running = False
        self._has_repo = False
        self._slot_rows: list[Gtk.Widget] = []
        self._profile_rows: list[Gtk.Widget] = []
        self._backup_rows: list[Gtk.Widget] = []
        self._import_rows: list[Gtk.Widget] = []
        self._mutating_widgets: list[Gtk.Widget] = []

        page = ResponsivePage()
        self.append(page)

        # --- Hero / Summary Card ---
        hero = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=12)
        hero.add_css_class("card")
        hero.add_css_class("hero-card")

        top_row = Gtk.Box(orientation=Gtk.Orientation.HORIZONTAL, spacing=12)
        title_box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=4, hexpand=True)
        heading = Gtk.Label(label="Saves & Profiles", xalign=0)
        heading.add_css_class("title-2")
        self._hero_subtitle = Gtk.Label(
            label="Read-only story slot inspection, atomic backups, named save profiles, and cross-emulator import.",
            xalign=0,
            wrap=True,
        )
        self._hero_subtitle.add_css_class("dimmed")
        title_box.append(heading)
        title_box.append(self._hero_subtitle)
        top_row.append(title_box)

        refresh_btn = Gtk.Button(icon_name="view-refresh-symbolic", tooltip_text="Rescan Saves", valign=Gtk.Align.START)
        refresh_btn.add_css_class("flat")
        refresh_btn.connect("clicked", lambda _b: on_refresh())
        top_row.append(refresh_btn)
        hero.append(top_row)

        pills = Gtk.FlowBox(
            selection_mode=Gtk.SelectionMode.NONE,
            row_spacing=6,
            column_spacing=8,
            homogeneous=False,
        )
        self._profile_pill = self._make_pill("Profile: Main Story", "pill-running")
        self._slots_pill = self._make_pill("0 story slots", "pill-neutral")
        self._backups_pill = self._make_pill("0 backups", "pill-neutral")
        self._size_pill = self._make_pill("0 B", "pill-neutral")
        for pill in (self._profile_pill, self._slots_pill, self._backups_pill, self._size_pill):
            pills.append(pill)
        hero.append(pills)

        actions = Gtk.FlowBox(
            selection_mode=Gtk.SelectionMode.NONE,
            row_spacing=8,
            column_spacing=8,
            homogeneous=False,
        )
        self._backup_btn = Gtk.Button(label="Backup Now")
        self._backup_btn.add_css_class("suggested-action")
        self._backup_btn.add_css_class("pill")
        self._backup_btn.connect("clicked", lambda _b: self._on_backup_now(""))
        actions.append(self._backup_btn)

        self._backup_note_btn = Gtk.Button(label="Backup With Note…")
        self._backup_note_btn.add_css_class("pill")
        self._backup_note_btn.connect("clicked", lambda _b: self._prompt_backup_with_note())
        actions.append(self._backup_note_btn)

        self._import_btn = Gtk.Button(label="Import Folder…")
        self._import_btn.add_css_class("pill")
        self._import_btn.connect("clicked", lambda _b: self._on_pick_import_folder())
        actions.append(self._import_btn)

        self._import_archive_btn = Gtk.Button(label="Import Archive…")
        self._import_archive_btn.add_css_class("pill")
        self._import_archive_btn.connect("clicked", lambda _b: self._on_pick_import_archive())
        actions.append(self._import_archive_btn)

        self._open_dir_btn = Gtk.Button(label="Open Saves Folder")
        self._open_dir_btn.add_css_class("pill")
        self._open_dir_btn.connect("clicked", lambda _b: on_open_saves_dir())
        actions.append(self._open_dir_btn)

        hero.append(actions)
        page.add(hero)

        # --- Sync Warning Card (revealed when sync folder has newer saves) ---
        self._sync_alert = Gtk.Box(orientation=Gtk.Orientation.HORIZONTAL, spacing=12)
        self._sync_alert.add_css_class("mod-callout-warn")
        self._sync_alert.set_visible(False)
        sync_icon = Gtk.Image.new_from_icon_name("dialog-warning-symbolic")
        sync_icon.set_valign(Gtk.Align.CENTER)
        self._sync_alert.append(sync_icon)
        self._sync_alert_label = Gtk.Label(xalign=0, wrap=True, hexpand=True)
        self._sync_alert.append(self._sync_alert_label)
        self._sync_alert_btn = Gtk.Button(label="Preview & Import", valign=Gtk.Align.CENTER)
        self._sync_alert_btn.add_css_class("suggested-action")
        self._sync_alert_btn.connect("clicked", lambda _b: self._on_pull_sync())
        self._sync_alert.append(self._sync_alert_btn)
        page.add(self._sync_alert)

        # --- Active Story Slots ---
        self._slots_group = Adw.PreferencesGroup(
            title="Active Story Save Slots",
            description="Inspected read-only from XGameSave containers (never modifies active saves).",
        )
        page.add(self._slots_group)

        # --- Named Save Profiles ---
        self._profiles_group = Adw.PreferencesGroup(
            title="Save Profiles",
            description="Switch cleanly between separate playthroughs, modded sandboxes, or benchmark saves.",
        )
        self._new_profile_btn = Gtk.Button(label="New Profile…", valign=Gtk.Align.CENTER)
        self._new_profile_btn.add_css_class("flat")
        self._new_profile_btn.connect("clicked", lambda _b: self._prompt_new_profile())
        self._profiles_group.set_header_suffix(self._new_profile_btn)
        page.add(self._profiles_group)

        # --- Backups & 1-Click Restore ---
        self._backups_group = Adw.PreferencesGroup(
            title=esc("Atomic Backups & 1-Click Restore"),
            description=(
                "Safety backups run automatically before updates, branch switches, rollbacks, restores, and imports. "
                "Keeps the 10 newest managed backups plus every backup under 24 hours old."
            ),
        )
        self._auto_backup_row = make_switch_row(
            "Auto-Backup Before Play",
            "Take an automatic atomic snapshot right before launching the game.",
        )
        self._auto_backup_row.connect("notify::active", self._on_auto_backup_switched)
        self._backups_group.add(self._auto_backup_row)
        page.add(self._backups_group)

        # --- Cross-Emulator Import & Sync Folder ---
        self._import_group = Adw.PreferencesGroup(
            title=esc("Cross-Emulator Import & Sync Folder"),
            description=(
                "Auto-detects compatible Linux save folders from other checkouts or launchers, "
                "and checks an optional Syncthing / Nextcloud folder for newer saves."
            ),
        )
        self._sync_row = make_action_row(
            "Sync Folder (Syncthing / Nextcloud)",
            "Not configured — optional folder monitored for newer saves.",
        )
        self._sync_pill = self._make_pill("Not Set", "pill-neutral")
        sync_btn_box = Gtk.Box(orientation=Gtk.Orientation.HORIZONTAL, spacing=6, valign=Gtk.Align.CENTER)
        sync_btn_box.append(self._sync_pill)
        self._sync_push_btn = Gtk.Button(label="Push", tooltip_text="Copy local saves into sync folder")
        self._sync_push_btn.add_css_class("flat")
        self._sync_push_btn.connect("clicked", lambda _b: self._on_push_sync())
        self._sync_pull_btn = Gtk.Button(label="Import", tooltip_text="Preview & import saves from sync folder")
        self._sync_pull_btn.add_css_class("flat")
        self._sync_pull_btn.connect("clicked", lambda _b: self._on_pull_sync())
        self._sync_choose_btn = Gtk.Button(label="Choose…")
        self._sync_choose_btn.connect("clicked", lambda _b: self._on_choose_sync_dir())
        self._sync_clear_btn = Gtk.Button(icon_name="edit-clear-symbolic", tooltip_text="Clear Sync Folder")
        self._sync_clear_btn.add_css_class("flat")
        self._sync_clear_btn.connect("clicked", lambda _b: self._on_clear_sync_dir())
        for btn in (self._sync_push_btn, self._sync_pull_btn, self._sync_choose_btn, self._sync_clear_btn):
            sync_btn_box.append(btn)
        self._sync_row.add_suffix(sync_btn_box)
        self._import_group.add(self._sync_row)
        page.add(self._import_group)

        self._sync_action_sensitivity()

    @staticmethod
    def _make_pill(text: str, style_cls: str) -> Gtk.Label:
        lbl = Gtk.Label(label=text, valign=Gtk.Align.CENTER)
        lbl.add_css_class("status-pill")
        lbl.add_css_class(style_cls)
        return lbl

    def set_auto_backup_on_play(self, enabled: bool) -> None:
        self._loading = True
        try:
            self._auto_backup_row.set_active(bool(enabled))
        finally:
            self._loading = False

    def set_game_running(self, running: bool) -> None:
        self._game_running = running
        self._sync_action_sensitivity()

    def _sync_action_sensitivity(self) -> None:
        can_mutate = self._has_repo and not self._game_running
        for w in (
            self._backup_btn,
            self._backup_note_btn,
            self._import_btn,
            self._import_archive_btn,
            self._new_profile_btn,
            self._sync_alert_btn,
            self._sync_push_btn,
            self._sync_pull_btn,
            self._sync_choose_btn,
            self._sync_clear_btn,
        ):
            w.set_sensitive(can_mutate)
        self._open_dir_btn.set_sensitive(self._has_repo)
        for w in self._mutating_widgets:
            w.set_sensitive(can_mutate)

    def _on_auto_backup_switched(self, *_args: object) -> None:
        if self._loading:
            return
        self._on_toggle_auto_backup(bool(self._auto_backup_row.get_active()))

    def update_state(
        self,
        *,
        has_repo: bool,
        inventory: SavesInventory | None,
        profiles: SaveProfilesState | None,
        backups: list[SaveBackupInfo],
        external_sources: list[ExternalSaveSource],
        sync_status: SyncFolderStatus | None,
    ) -> None:
        self._has_repo = has_repo
        self._mutating_widgets.clear()

        if not has_repo or inventory is None:
            self._hero_subtitle.set_label("Select your VIctory-xmem repository to inspect and back up game saves.")
            self._profile_pill.set_label("No repo")
            self._slots_pill.set_label("0 story slots")
            self._backups_pill.set_label("0 backups")
            self._size_pill.set_label("0 B")
            self._sync_alert.set_visible(False)
            self._clear_rows(self._slots_group, self._slot_rows)
            self._clear_rows(self._profiles_group, self._profile_rows)
            self._clear_rows(self._backups_group, self._backup_rows)
            self._clear_rows(self._import_group, self._import_rows)
            self._sync_action_sensitivity()
            return

        active_profile_name = "Main Story"
        if profiles is not None:
            for p in profiles.profiles:
                if p.is_active:
                    active_profile_name = p.name
                    break

        self._hero_subtitle.set_label(f"Active saves folder: {inventory.saves_dir}")
        self._profile_pill.set_label(f"Profile: {active_profile_name}")
        n_slots = inventory.readable_slot_count
        self._slots_pill.set_label(f"{n_slots} story slot" if n_slots == 1 else f"{n_slots} story slots")
        n_bak = len(backups)
        self._backups_pill.set_label(f"{n_bak} backup" if n_bak == 1 else f"{n_bak} backups")
        self._size_pill.set_label(format_bytes(inventory.total_bytes))

        # --- Sync Alert & Row ---
        self._render_sync_status(sync_status)

        # --- Active Story Slots ---
        self._clear_rows(self._slots_group, self._slot_rows)
        if not inventory.slots:
            empty_row = make_action_row(
                "No story saves found yet",
                "Play the game to create a save, or import saves from another Linux installation below.",
            )
            self._slots_group.add(empty_row)
            self._slot_rows.append(empty_row)
        else:
            for slot in inventory.slots:
                title = f"{slot.friendly_slot_label}"
                if slot.display_name:
                    title = f"{slot.friendly_slot_label} — {slot.display_name}"
                parts = [slot.container_name]
                if slot.is_legacy:
                    parts.append("Legacy format")
                elif slot.version is not None:
                    parts.append(f"v{slot.version}")
                parts.append(format_bytes(slot.size_bytes))
                parts.append(_format_timestamp(slot.mtime))
                row = make_action_row(title, " · ".join(parts))
                if slot.integrity == "ok":
                    pill = self._make_pill("OK", "pill-ok")
                elif slot.integrity == "fallback":
                    pill = self._make_pill("Fallback OK", "pill-warning")
                else:
                    pill = self._make_pill("Corrupt", "pill-error")
                row.add_suffix(pill)
                self._slots_group.add(row)
                self._slot_rows.append(row)

        if inventory.other_containers:
            other_row = make_action_row(
                "Profile & Settings Containers",
                f"Present: {', '.join(inventory.other_containers)} (kept untouched unless restoring or importing).",
            )
            other_row.add_suffix(self._make_pill("Intact", "pill-ok"))
            self._slots_group.add(other_row)
            self._slot_rows.append(other_row)

        # --- Save Profiles ---
        self._clear_rows(self._profiles_group, self._profile_rows)
        if profiles is not None:
            for prof in profiles.profiles:
                slot_txt = f"{prof.slot_count} story slot(s)"
                sub_parts = [slot_txt, format_bytes(prof.size_bytes)]
                if prof.newest_mtime > 0:
                    sub_parts.append(f"Last saved {_format_timestamp(prof.newest_mtime)}")
                row = make_action_row(prof.name, " · ".join(sub_parts))
                if prof.is_active:
                    row.add_suffix(self._make_pill("Active", "pill-ok"))
                else:
                    box = Gtk.Box(orientation=Gtk.Orientation.HORIZONTAL, spacing=6, valign=Gtk.Align.CENTER)
                    sw_btn = Gtk.Button(label="Switch")
                    sw_btn.add_css_class("suggested-action")
                    sw_btn.connect("clicked", lambda _b, slug=prof.slug: self._on_switch_profile(slug))
                    del_btn = Gtk.Button(icon_name="user-trash-symbolic", tooltip_text=f"Delete {prof.name}")
                    del_btn.add_css_class("flat")
                    del_btn.connect("clicked", lambda _b, slug=prof.slug, pname=prof.name: self._confirm_delete_profile(slug, pname))
                    box.append(sw_btn)
                    box.append(del_btn)
                    self._mutating_widgets.extend([sw_btn, del_btn])
                    row.add_suffix(box)
                self._profiles_group.add(row)
                self._profile_rows.append(row)

        # --- Backups ---
        self._clear_rows(self._backups_group, self._backup_rows)
        if not backups:
            no_bak = make_action_row(
                "No backups yet",
                "Click Backup Now to take your first atomic snapshot before installing mods or updating.",
            )
            self._backups_group.add(no_bak)
            self._backup_rows.append(no_bak)
        else:
            for bak in backups:
                title = bak.note if bak.note else bak.reason
                sub_parts = [_format_timestamp(bak.created_ts)]
                if bak.note and bak.reason and bak.note != bak.reason:
                    sub_parts.append(bak.reason)
                if bak.slots >= 0:
                    sub_parts.append(f"{bak.slots} story slot(s)")
                else:
                    sub_parts.append("tar.gz archive")
                if bak.size_bytes > 0:
                    sub_parts.append(format_bytes(bak.size_bytes))
                if bak.source_commit:
                    sub_parts.append(f"commit {bak.source_commit}")
                row = make_action_row(title, " · ".join(sub_parts))
                box = Gtk.Box(orientation=Gtk.Orientation.HORIZONTAL, spacing=6, valign=Gtk.Align.CENTER)
                rest_btn = Gtk.Button(label="Restore")
                rest_btn.connect("clicked", lambda _b, info=bak: self._on_restore_backup(info))
                box.append(rest_btn)
                self._mutating_widgets.append(rest_btn)
                if bak.kind == "managed_v1":
                    del_btn = Gtk.Button(icon_name="user-trash-symbolic", tooltip_text="Delete Backup")
                    del_btn.add_css_class("flat")
                    del_btn.connect("clicked", lambda _b, info=bak: self._on_delete_backup(info))
                    box.append(del_btn)
                    self._mutating_widgets.append(del_btn)
                row.add_suffix(box)
                self._backups_group.add(row)
                self._backup_rows.append(row)

        # --- Auto-Detected External Sources ---
        self._clear_rows(self._import_group, self._import_rows)
        if not external_sources:
            none_row = make_action_row(
                "No other Linux save installations detected",
                "Use Import Folder… or Import Archive… above to import saves from any directory, .tar.gz, or .zip.",
            )
            self._import_group.add(none_row)
            self._import_rows.append(none_row)
        else:
            for src in external_sources:
                parts = [f"{src.slot_count} story slot(s)", _format_timestamp(src.newest_mtime)]
                if src.latest_label:
                    parts.append(src.latest_label)
                parts.append(str(src.saves_root))
                row = make_action_row(f"Detected: {src.label}", " · ".join(parts))
                imp_btn = Gtk.Button(label="Preview & Import", valign=Gtk.Align.CENTER)
                imp_btn.connect(
                    "clicked",
                    lambda _b, p=src.saves_root, lbl=src.label: self._on_import_source(p, lbl),
                )
                self._mutating_widgets.append(imp_btn)
                row.add_suffix(imp_btn)
                self._import_group.add(row)
                self._import_rows.append(row)

        self._sync_action_sensitivity()

    def _render_sync_status(self, sync_status: SyncFolderStatus | None) -> None:
        for cls in ("pill-ok", "pill-warning", "pill-error", "pill-neutral"):
            self._sync_pill.remove_css_class(cls)
        if sync_status is None or sync_status.status == "unconfigured":
            self._sync_row.set_subtitle(
                "Not configured — point to a Syncthing or Nextcloud folder to check for newer saves across PCs."
            )
            self._sync_pill.set_label("Not Set")
            self._sync_pill.add_css_class("pill-neutral")
            self._sync_push_btn.set_visible(False)
            self._sync_pull_btn.set_visible(False)
            self._sync_clear_btn.set_visible(False)
            self._sync_alert.set_visible(False)
            return

        path_txt = str(sync_status.sync_dir) if sync_status.sync_dir else ""
        self._sync_row.set_subtitle(f"{sync_status.summary}\n{path_txt}" if path_txt else sync_status.summary)
        self._sync_clear_btn.set_visible(True)
        self._sync_push_btn.set_visible(sync_status.status not in ("missing", "overlap"))
        self._sync_pull_btn.set_visible(sync_status.sync_slots > 0 and sync_status.status not in ("missing", "overlap"))

        if sync_status.status == "in_sync":
            self._sync_pill.set_label("In Sync")
            self._sync_pill.add_css_class("pill-ok")
            self._sync_alert.set_visible(False)
        elif sync_status.status == "sync_newer":
            self._sync_pill.set_label("Sync Newer")
            self._sync_pill.add_css_class("pill-warning")
            self._sync_alert_label.set_label(sync_status.summary)
            self._sync_alert.set_visible(True)
        elif sync_status.status in ("local_newer", "sync_empty"):
            self._sync_pill.set_label("Local Newer")
            self._sync_pill.add_css_class("pill-neutral")
            self._sync_alert.set_visible(False)
        else:
            self._sync_pill.set_label("Check Folder")
            self._sync_pill.add_css_class("pill-error")
            self._sync_alert.set_visible(False)

    @staticmethod
    def _clear_rows(group: Adw.PreferencesGroup, rows: list[Gtk.Widget]) -> None:
        for row in rows:
            group.remove(row)
        rows.clear()

    # --- Inline Dialog Helpers ---

    def _prompt_backup_with_note(self) -> None:
        dlg = Adw.AlertDialog.new(
            "Backup Saves With Note",
            "Create a complete atomic snapshot of your active saves right now.",
        )
        entry = Gtk.Entry(placeholder_text="e.g., Before installing ViceNet mod")
        entry.set_activates_default(True)
        dlg.set_extra_child(entry)
        dlg.add_response("cancel", "Cancel")
        dlg.add_response("save", "Create Backup")
        dlg.set_response_appearance("save", Adw.ResponseAppearance.SUGGESTED)
        dlg.set_default_response("save")
        dlg.set_close_response("cancel")

        def _on_resp(_d: Adw.AlertDialog, resp: str) -> None:
            if resp == "save":
                self._on_backup_now(entry.get_text().strip())

        dlg.connect("response", _on_resp)
        dlg.present(self)

    def _prompt_new_profile(self) -> None:
        dlg = Adw.AlertDialog.new(
            "Create Save Profile",
            "Keep separate playthroughs, modded sandboxes, or benchmark saves isolated from your main story.",
        )
        box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=10)
        entry = Gtk.Entry(placeholder_text="Profile name (e.g., Modded Sandbox)")
        entry.set_activates_default(True)
        clone_check = Gtk.CheckButton(label="Clone current active saves into this profile")
        box.append(entry)
        box.append(clone_check)
        dlg.set_extra_child(box)
        dlg.add_response("cancel", "Cancel")
        dlg.add_response("create", "Create Profile")
        dlg.set_response_appearance("create", Adw.ResponseAppearance.SUGGESTED)
        dlg.set_default_response("create")
        dlg.set_close_response("cancel")

        def _on_resp(_d: Adw.AlertDialog, resp: str) -> None:
            if resp == "create":
                self._on_create_profile(entry.get_text().strip(), bool(clone_check.get_active()))

        dlg.connect("response", _on_resp)
        dlg.present(self)

    def _confirm_delete_profile(self, slug: str, name: str) -> None:
        dlg = Adw.AlertDialog.new(
            f"Delete Save Profile “{name}”?",
            "This permanently removes the stored saves inside this inactive profile. Active saves and backups are not affected.",
        )
        dlg.add_response("cancel", "Cancel")
        dlg.add_response("delete", "Delete Profile")
        dlg.set_response_appearance("delete", Adw.ResponseAppearance.DESTRUCTIVE)
        dlg.set_default_response("cancel")
        dlg.set_close_response("cancel")

        def _on_resp(_d: Adw.AlertDialog, resp: str) -> None:
            if resp == "delete":
                self._on_delete_profile(slug)

        dlg.connect("response", _on_resp)
        dlg.present(self)
