"""Controller coordinating the Saves & Profiles page, dialogs, and automatic safety backups."""

from __future__ import annotations

import threading
from collections.abc import Callable
from pathlib import Path
from typing import TYPE_CHECKING

import gi

gi.require_version("Gtk", "4.0")
gi.require_version("Adw", "1")

from gi.repository import Adw, Gio, GLib, Gtk

from victory_launcher import host
from victory_launcher.core.saves import (
    BackupResult,
    ExternalSaveSource,
    ImportPreview,
    ImportResult,
    RestoreResult,
    SaveBackupInfo,
    SaveProfileOpResult,
    SaveProfilesState,
    SavesInventory,
    SyncFolderStatus,
    check_sync_folder,
    create_backup,
    create_save_profile,
    delete_backup,
    delete_save_profile,
    discover_external_save_sources,
    execute_save_import,
    inspect_saves,
    list_backups,
    list_save_profiles,
    preview_save_import,
    push_saves_to_sync_folder,
    resolve_saves_dir,
    resolve_title_dir,
    restore_backup,
    switch_save_profile,
)
from victory_launcher.ui import dialogs
from victory_launcher.ui.saves_page import SavesPage

if TYPE_CHECKING:
    from victory_launcher.ui.window import VictoryLauncherWindow


class SavesController:
    """Owns SavesPage state, background I/O, dialogs, undo-restore, and safety backup hooks."""

    def __init__(self, win: VictoryLauncherWindow) -> None:
        self._win = win
        self._last_undo_backup_id: str = ""
        self._sync_status: SyncFolderStatus | None = None
        self.page = SavesPage(
            on_backup_now=self.create_manual_backup,
            on_restore_backup=self.prompt_restore_backup,
            on_delete_backup=self.prompt_delete_backup,
            on_toggle_auto_backup=self._on_toggle_auto_backup,
            on_create_profile=self.create_profile,
            on_switch_profile=self.switch_profile,
            on_delete_profile=self.delete_profile,
            on_import_source=self.preview_import_async,
            on_pick_import_folder=self.pick_import_folder,
            on_pick_import_archive=self.pick_import_archive,
            on_choose_sync_dir=self.choose_sync_dir,
            on_clear_sync_dir=self.clear_sync_dir,
            on_push_sync=self.push_to_sync_folder,
            on_pull_sync=self.pull_from_sync_folder,
            on_open_saves_dir=self._win.open_profile_dir,
            on_refresh=self.refresh_async,
        )
        self.page.set_auto_backup_on_play(self._win._cfg.auto_backup_saves_on_play)

    @property
    def sync_status(self) -> SyncFolderStatus | None:
        return self._sync_status

    def _title_dir(self) -> Path | None:
        if self._win._repo is None:
            return None
        return resolve_title_dir(self._win._repo, self._win._doc)

    def _saves_dir(self) -> Path | None:
        if self._win._repo is None:
            return None
        return resolve_saves_dir(self._win._repo, self._win._doc)

    def _head_short_sha(self) -> str:
        hist = self._win._version_history
        return hist.head.short_sha if (hist is not None and hist.head is not None) else ""

    def set_game_running(self, running: bool) -> None:
        self.page.set_game_running(running)

    def clear_no_repo(self) -> None:
        self._sync_status = None
        self.page.update_state(
            has_repo=False,
            inventory=None,
            profiles=None,
            backups=[],
            external_sources=[],
            sync_status=None,
        )

    def refresh_async(self) -> None:
        repo = self._win._repo
        doc = self._win._doc
        if repo is None:
            self.clear_no_repo()
            return
        sync_dir = self._win._cfg.save_sync_dir

        def _worker() -> None:
            title_dir = resolve_title_dir(repo, doc)
            saves_dir = title_dir / "saves"
            inv = inspect_saves(saves_dir)
            profs = list_save_profiles(title_dir)
            baks = list_backups(title_dir, repo=repo)
            ext = discover_external_save_sources(title_dir)
            sync = check_sync_folder(saves_dir, sync_dir)
            GLib.idle_add(self._apply_refresh, repo, inv, profs, baks, ext, sync)

        threading.Thread(target=_worker, name="scan-saves", daemon=True).start()

    def _apply_refresh(
        self,
        repo: Path,
        inv: SavesInventory,
        profs: SaveProfilesState,
        baks: list[SaveBackupInfo],
        ext: list[ExternalSaveSource],
        sync: SyncFolderStatus,
    ) -> bool:
        if self._win._repo != repo:
            return GLib.SOURCE_REMOVE
        self._sync_status = sync
        self.page.update_state(
            has_repo=True,
            inventory=inv,
            profiles=profs,
            backups=baks,
            external_sources=ext,
            sync_status=sync,
        )
        return GLib.SOURCE_REMOVE

    # --- Automatic Safety Backup Hook ---

    def run_with_safety_backup(
        self,
        reason: str,
        on_ready: Callable[[], None],
        *,
        abort_on_error: bool = True,
    ) -> None:
        """Take an automatic atomic safety backup off the main thread, then invoke `on_ready()`."""
        repo = self._win._repo
        doc = self._win._doc
        if repo is None:
            on_ready()
            return
        commit = self._head_short_sha()

        def _worker() -> None:
            title_dir = resolve_title_dir(repo, doc)
            res = create_backup(
                title_dir,
                reason=reason,
                source_commit=commit,
                require_existing=False,
            )
            GLib.idle_add(self._after_safety_backup, res, on_ready, abort_on_error)

        threading.Thread(target=_worker, name="safety-save-backup", daemon=True).start()

    def _after_safety_backup(
        self,
        res: BackupResult,
        on_ready: Callable[[], None],
        abort_on_error: bool,
    ) -> bool:
        if not res.ok:
            self._win.toast(f"Safety save backup failed: {res.message}")
            if abort_on_error:
                return GLib.SOURCE_REMOVE
        elif not res.skipped:
            self._win._dashboard.append_log(f"[saves] {res.message}\n")
        on_ready()
        return GLib.SOURCE_REMOVE

    def check_before_play(self, proceed: Callable[[], None]) -> None:
        """Warn if sync folder has newer saves, and run optional pre-play backup before launching."""
        def _after_sync_check() -> None:
            if self._win._cfg.auto_backup_saves_on_play:
                self.run_with_safety_backup("Before Play", proceed, abort_on_error=False)
            else:
                proceed()

        sync = self._sync_status
        if sync is not None and sync.status == "sync_newer" and sync.sync_saves_dir is not None:
            dlg = Adw.AlertDialog.new(
                "Newer Saves Found in Sync Folder",
                f"{sync.summary}\n\nImport those saves first, or continue playing with your local saves?",
            )
            dlg.add_response("cancel", "Cancel")
            dlg.add_response("play", "Play Local Anyway")
            dlg.add_response("import", "Review & Import First")
            dlg.set_response_appearance("import", Adw.ResponseAppearance.SUGGESTED)
            dlg.set_default_response("import")
            dlg.set_close_response("cancel")

            def _on_resp(_d: Adw.AlertDialog, resp: str) -> None:
                if resp == "import":
                    self._win.select_section("saves")
                    self.pull_from_sync_folder()
                elif resp == "play":
                    _after_sync_check()

            dlg.connect("response", _on_resp)
            dlg.present(self._win)
            return

        _after_sync_check()

    # --- Manual Backups & Restore ---

    def _on_toggle_auto_backup(self, enabled: bool) -> None:
        self._win._cfg.auto_backup_saves_on_play = enabled
        self._win._cfg.save()

    def create_manual_backup(self, note: str = "") -> None:
        title_dir = self._title_dir()
        if title_dir is None:
            self._win.toast("Select your VIctory-xmem repository first.")
            return
        if self._win._is_anything_running():
            self._win.toast("Stop the running game before backing up active saves.")
            return
        commit = self._head_short_sha()

        def _worker() -> None:
            res = create_backup(
                title_dir,
                reason="Manual backup",
                note=note,
                source_commit=commit,
                require_existing=True,
            )
            GLib.idle_add(self._after_manual_backup, res)

        threading.Thread(target=_worker, name="manual-save-backup", daemon=True).start()

    def _after_manual_backup(self, res: BackupResult) -> bool:
        self._win.toast(res.message)
        self.refresh_async()
        return GLib.SOURCE_REMOVE

    def prompt_restore_backup(self, info: SaveBackupInfo) -> None:
        if self._win._is_anything_running():
            self._win.toast("Stop the running game before restoring saves.")
            return
        label = info.note if info.note else info.reason
        slot_note = f"{info.slots} story slot(s)" if info.slots >= 0 else "archive contents"
        dlg = Adw.AlertDialog.new(
            "Restore This Save Backup?",
            (
                f"Replace your active saves with “{label}” ({slot_note})?\n\n"
                "Your current active saves will automatically be backed up first so you can undo this restore in one click."
            ),
        )
        dlg.add_response("cancel", "Cancel")
        dlg.add_response("restore", "Restore Backup")
        dlg.set_response_appearance("restore", Adw.ResponseAppearance.SUGGESTED)
        dlg.set_default_response("cancel")
        dlg.set_close_response("cancel")

        def _on_resp(_d: Adw.AlertDialog, resp: str) -> None:
            if resp == "restore":
                self._execute_restore(info)

        dlg.connect("response", _on_resp)
        dlg.present(self._win)

    def _execute_restore(self, info: SaveBackupInfo) -> None:
        title_dir = self._title_dir()
        if title_dir is None:
            return
        archive_path = info.path if info.kind == "tar_gz" else None

        def _worker() -> None:
            res = restore_backup(title_dir, info.backup_id, archive_path=archive_path)
            GLib.idle_add(self._after_restore, res)

        threading.Thread(target=_worker, name="restore-save-backup", daemon=True).start()

    def _after_restore(self, res: RestoreResult) -> bool:
        if res.ok and res.undo_backup_id:
            self._last_undo_backup_id = res.undo_backup_id
            self._win.toast(res.message, button_label="Undo", action_name="win.undo-save-swap")
        else:
            self._win.toast(res.message)
        self.refresh_async()
        return GLib.SOURCE_REMOVE

    def undo_last_swap(self) -> None:
        title_dir = self._title_dir()
        backup_id = self._last_undo_backup_id
        if title_dir is None or not backup_id:
            return
        if self._win._is_anything_running():
            self._win.toast("Stop the running game before undoing a save swap.")
            return
        self._last_undo_backup_id = ""

        def _worker() -> None:
            res = restore_backup(title_dir, backup_id)
            GLib.idle_add(self._after_undo, res)

        threading.Thread(target=_worker, name="undo-save-swap", daemon=True).start()

    def _after_undo(self, res: RestoreResult) -> bool:
        self._win.toast("Undid previous save restore/import." if res.ok else res.message)
        self.refresh_async()
        return GLib.SOURCE_REMOVE

    def prompt_delete_backup(self, info: SaveBackupInfo) -> None:
        label = info.note if info.note else info.reason
        dlg = Adw.AlertDialog.new(
            "Delete Backup?",
            f"Permanently delete backup “{label}” ({info.backup_id})?",
        )
        dlg.add_response("cancel", "Cancel")
        dlg.add_response("delete", "Delete")
        dlg.set_response_appearance("delete", Adw.ResponseAppearance.DESTRUCTIVE)
        dlg.set_default_response("cancel")
        dlg.set_close_response("cancel")

        def _on_resp(_d: Adw.AlertDialog, resp: str) -> None:
            if resp == "delete":
                title_dir = self._title_dir()
                if title_dir is None:
                    return
                ok, msg = delete_backup(title_dir, info.backup_id)
                self._win.toast(msg)
                if ok:
                    self.refresh_async()

        dlg.connect("response", _on_resp)
        dlg.present(self._win)

    # --- Save Profiles ---

    def create_profile(self, name: str, clone_current: bool) -> None:
        title_dir = self._title_dir()
        if title_dir is None:
            return
        if self._win._is_anything_running():
            self._win.toast("Stop the running game before changing save profiles.")
            return

        def _worker() -> None:
            res = create_save_profile(title_dir, name, clone_current=clone_current)
            GLib.idle_add(self._after_profile_op, res)

        threading.Thread(target=_worker, name="create-save-profile", daemon=True).start()

    def switch_profile(self, target_slug: str) -> None:
        title_dir = self._title_dir()
        if title_dir is None:
            return
        if self._win._is_anything_running():
            self._win.toast("Stop the running game before switching save profiles.")
            return

        def _worker() -> None:
            res = switch_save_profile(title_dir, target_slug)
            GLib.idle_add(self._after_profile_op, res)

        threading.Thread(target=_worker, name="switch-save-profile", daemon=True).start()

    def delete_profile(self, slug: str) -> None:
        title_dir = self._title_dir()
        if title_dir is None:
            return
        if self._win._is_anything_running():
            self._win.toast("Stop the running game before deleting save profiles.")
            return

        def _worker() -> None:
            res = delete_save_profile(title_dir, slug)
            GLib.idle_add(self._after_profile_op, res)

        threading.Thread(target=_worker, name="delete-save-profile", daemon=True).start()

    def _after_profile_op(self, res: SaveProfileOpResult) -> bool:
        self._win.toast(res.message)
        self.refresh_async()
        return GLib.SOURCE_REMOVE

    # --- Cross-Emulator Import ---

    def pick_import_folder(self) -> None:
        if self._win._is_anything_running():
            self._win.toast("Stop the running game before importing saves.")
            return
        dialogs.choose_folder(
            self._win,
            title="Select Folder Containing Saves (Checkout, Data Dir, or saves/)",
            initial_path=str(Path.home()),
            on_selected=lambda p: self.preview_import_async(p, p.name),
        )

    def pick_import_archive(self) -> None:
        if self._win._is_anything_running():
            self._win.toast("Stop the running game before importing saves.")
            return
        dlg = Gtk.FileDialog(title="Select Save Backup Archive (.tar.gz or .zip)")
        filt = Gtk.FileFilter()
        filt.set_name("Save archives (*.tar.gz, *.tgz, *.zip)")
        for pat in ("*.tar.gz", "*.tgz", "*.tar", "*.zip"):
            filt.add_pattern(pat)
        store = Gio.ListStore.new(Gtk.FileFilter)
        store.append(filt)
        dlg.set_filters(store)

        def _on_open(dialog: Gtk.FileDialog, result: Gio.AsyncResult) -> None:
            try:
                gfile = dialog.open_finish(result)
            except GLib.Error:
                return
            if gfile is None:
                return
            raw = gfile.get_path()
            if not raw:
                self._win.toast("Could not access the chosen archive path.")
                return
            resolved = host.resolve_portal_path(Path(raw)) or Path(raw)
            self.preview_import_async(resolved, resolved.name)

        dlg.open(self._win, None, _on_open)

    def preview_import_async(self, source_path: Path, source_label: str) -> None:
        title_dir = self._title_dir()
        if title_dir is None:
            return
        if self._win._is_anything_running():
            self._win.toast("Stop the running game before importing saves.")
            return

        def _worker() -> None:
            prev = preview_save_import(
                source_path,
                title_dir,
                source_label=source_label,
                merge_existing_story_slots=True,
            )
            GLib.idle_add(self._present_import_preview, prev)

        threading.Thread(target=_worker, name="preview-save-import", daemon=True).start()

    def _present_import_preview(self, prev: ImportPreview) -> bool:
        if not prev.ok:
            self._win.toast(prev.error or "Could not preview save import.")
            return GLib.SOURCE_REMOVE

        lines = [
            f"Source: {prev.source_label}",
            f"Incoming story slots: {len(prev.incoming_slots)}",
        ]
        if prev.new_slots:
            names = ", ".join(s.friendly_slot_label for s in prev.new_slots[:5])
            lines.append(f"• Will add ({len(prev.new_slots)}): {names}")
        if prev.overwrite_slots:
            names = ", ".join(s.friendly_slot_label for s in prev.overwrite_slots[:5])
            lines.append(f"• Will overwrite ({len(prev.overwrite_slots)}): {names}")
        if prev.preserved_slots:
            names = ", ".join(s.friendly_slot_label for s in prev.preserved_slots[:5])
            lines.append(f"• Untouched local slots kept when merging ({len(prev.preserved_slots)}): {names}")
        lines.append("")
        lines.append("Your current saves are automatically backed up first so you can undo in one click.")

        dlg = Adw.AlertDialog.new("Import Saves?", "\n".join(lines))
        merge_check = Gtk.CheckButton(
            label="Keep untouched local story slots (merge instead of full replace)",
            active=True,
        )
        dlg.set_extra_child(merge_check)
        dlg.add_response("cancel", "Cancel")
        dlg.add_response("import", "Import Saves")
        dlg.set_response_appearance("import", Adw.ResponseAppearance.SUGGESTED)
        dlg.set_default_response("import")
        dlg.set_close_response("cancel")

        def _on_resp(_d: Adw.AlertDialog, resp: str) -> None:
            if resp == "import":
                self._execute_import(
                    prev.source_path,
                    prev.source_label,
                    merge=bool(merge_check.get_active()),
                )

        dlg.connect("response", _on_resp)
        dlg.present(self._win)
        return GLib.SOURCE_REMOVE

    def _execute_import(self, source_path: Path, source_label: str, *, merge: bool) -> None:
        title_dir = self._title_dir()
        if title_dir is None:
            return

        def _worker() -> None:
            res = execute_save_import(
                source_path,
                title_dir,
                source_label=source_label,
                merge_existing_story_slots=merge,
            )
            GLib.idle_add(self._after_import, res)

        threading.Thread(target=_worker, name="exec-save-import", daemon=True).start()

    def _after_import(self, res: ImportResult) -> bool:
        if res.ok and res.undo_backup_id:
            self._last_undo_backup_id = res.undo_backup_id
            self._win.toast(res.message, button_label="Undo", action_name="win.undo-save-swap")
        else:
            self._win.toast(res.message)
        self.refresh_async()
        return GLib.SOURCE_REMOVE

    # --- Sync Folder (Syncthing / Nextcloud) ---

    def choose_sync_dir(self) -> None:
        dialogs.choose_folder(
            self._win,
            title="Select Save Sync Folder (Syncthing / Nextcloud)",
            initial_path=self._win._cfg.save_sync_dir or str(Path.home()),
            on_selected=self._set_sync_dir,
        )

    def _set_sync_dir(self, path: Path) -> None:
        if host.is_flatpak_portal_path(path):
            self._win.toast("Flatpak returned a sandbox-only path. Pick a host folder inside your home directory.")
            return
        self._win._cfg.save_sync_dir = str(path.resolve())
        self._win._cfg.save()
        self._win.toast(f"Sync folder set to {path.name}")
        self.refresh_async()

    def clear_sync_dir(self) -> None:
        self._win._cfg.save_sync_dir = ""
        self._win._cfg.save()
        self._win.toast("Cleared save sync folder.")
        self.refresh_async()

    def push_to_sync_folder(self) -> None:
        saves_dir = self._saves_dir()
        sync_dir = self._win._cfg.save_sync_dir
        if saves_dir is None or not sync_dir:
            return
        if self._win._is_anything_running():
            self._win.toast("Stop the running game before pushing saves to the sync folder.")
            return

        def _worker() -> None:
            ok, msg = push_saves_to_sync_folder(saves_dir, sync_dir)
            GLib.idle_add(self._after_sync_push, ok, msg)

        threading.Thread(target=_worker, name="push-sync-saves", daemon=True).start()

    def _after_sync_push(self, _ok: bool, msg: str) -> bool:
        self._win.toast(msg)
        self.refresh_async()
        return GLib.SOURCE_REMOVE

    def pull_from_sync_folder(self) -> None:
        if self._sync_status is None or self._sync_status.sync_saves_dir is None:
            self._win.toast("No synced saves available to import.")
            return
        self.preview_import_async(self._sync_status.sync_saves_dir, "Sync Folder")
