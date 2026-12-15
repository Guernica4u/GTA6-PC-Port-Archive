"""Controller coordinating the Mods tab, Mod Profiles, update checks, and PipeWire Spotify bridge."""

from __future__ import annotations

import threading
from pathlib import Path
from typing import TYPE_CHECKING

import gi

gi.require_version("Gtk", "4.0")
gi.require_version("Adw", "1")

from gi.repository import Adw, Gio, GLib, Gtk

from victory_launcher import host
from victory_launcher.core.commands import HostCommand, mod_install_command, mod_uninstall_command
from victory_launcher.core.log_filter import LogLineBatcher
from victory_launcher.core.mod_profiles import (
    ModProfile,
    apply_mod_profile,
    delete_mod_profile,
    list_mod_profiles,
    save_mod_profile,
)
from victory_launcher.core.mods import (
    InstalledModRecord,
    LocalModRecord,
    ModsCatalog,
    ModUpdateInfo,
    check_mod_updates,
    delete_local_mod,
    format_mods_for_diagnostics,
    import_local_mod,
    load_mods_catalog,
    mods_dir_path,
    set_local_mod_enabled,
    set_mod_enabled,
)
from victory_launcher.core.spotify_bridge import (
    SPOTIFY_MOD_ID,
    SpotifyBridgeStatus,
    build_spotify_bridge_command,
)
from victory_launcher.ui.mods_page import ModsPage

if TYPE_CHECKING:
    from victory_launcher.ui.window import VictoryLauncherWindow


class ModController:
    """Owns ModsPage interactions, install/uninstall tasks, Mod Profiles, and the Spotify PipeWire bridge."""

    def __init__(self, win: VictoryLauncherWindow) -> None:
        self._win = win
        self.catalog: ModsCatalog = load_mods_catalog(None)
        self.installed: dict[str, InstalledModRecord] = {}
        self.local_mods: list[LocalModRecord] = []
        self.mod_updates: dict[str, ModUpdateInfo] = {}
        self.mod_profiles: list[ModProfile] = []
        self.task: host.StreamingTask | None = None
        self._task_log_batcher: LogLineBatcher | None = None
        self._spotify_tools: tuple[bool, bool, bool] = (False, False, False)
        self._spotify_task: host.StreamingTask | None = None

        self.page = ModsPage(
            on_install_mod=self.install_mod,
            on_uninstall_mod=self.uninstall_mod,
            on_cancel_task=self.cancel_task,
            on_open_mods_dir=self.open_mods_dir,
            on_open_game_settings=lambda: self._win.select_section("settings"),
            on_choose_game_dir=self._win.prompt_choose_game_dir,
            on_refresh=self._win.refresh_all,
            on_toggle_bypass=self.set_mods_bypass,
            on_toggle_mod=self.toggle_catalog_mod,
            on_toggle_local_mod=self.toggle_local_mod,
            on_delete_local_mod=self.prompt_delete_local_mod,
            on_import_local_mod=self.prompt_import_local_mod,
            on_check_mod_updates=self.check_updates_async,
            on_save_mod_profile=self.save_profile,
            on_apply_mod_profile=self.apply_profile,
            on_delete_mod_profile=self.delete_profile,
            on_toggle_spotify_bridge=self.toggle_spotify_bridge,
        )
        self.page.update_state(None, self.catalog, {})

    @property
    def is_running(self) -> bool:
        return self.task is not None and self.task.is_running

    def set_spotify_tools(self, playerctl_ok: bool, pactl_ok: bool, parec_ok: bool) -> None:
        self._spotify_tools = (playerctl_ok, pactl_ok, parec_ok)

    def current_spotify_status(self) -> SpotifyBridgeStatus:
        rec = self.installed.get(SPOTIFY_MOD_ID)
        mod_installed = rec is not None and rec.enabled
        return SpotifyBridgeStatus(
            playerctl_ok=self._spotify_tools[0],
            pactl_ok=self._spotify_tools[1],
            parec_ok=self._spotify_tools[2],
            spotify_mod_installed=mod_installed,
            enabled=self._win._cfg.enable_spotify_bridge,
        )

    def clear_no_repo(self) -> None:
        self.catalog = load_mods_catalog(None)
        self.installed = {}
        self.local_mods = []
        self.mod_profiles = []
        self.page.update_state(None, self.catalog, {})

    def apply_refresh(
        self,
        repo: Path,
        catalog: ModsCatalog,
        installed: dict[str, InstalledModRecord],
        local_mods: list[LocalModRecord],
        mod_profiles: list[ModProfile],
        *,
        mods_bypassed: bool,
        game_dir_valid: bool,
    ) -> None:
        self.catalog = catalog
        self.installed = installed
        self.local_mods = local_mods
        self.mod_profiles = mod_profiles
        self.page.update_state(
            repo,
            catalog,
            installed,
            local_mods=local_mods,
            mod_updates=self.mod_updates,
            mod_profiles=mod_profiles,
            spotify_status=self.current_spotify_status(),
            mods_bypassed=mods_bypassed,
            game_dir_valid=game_dir_valid,
        )

    def active_mod_names(self) -> list[str]:
        names: list[str] = []
        for mod_id, rec in sorted(self.installed.items()):
            if rec.enabled:
                entry = self.catalog.mod_by_id(mod_id)
                names.append(entry.name if entry is not None else mod_id)
        for lmod in self.local_mods:
            if lmod.enabled:
                names.append(lmod.display_name)
        return names

    def diagnostic_lines(self, *, bypassed: bool) -> list[str]:
        return format_mods_for_diagnostics(
            self.catalog,
            self.installed,
            self.local_mods,
            bypassed=bypassed,
        )

    # --- Managed PipeWire Spotify Radio Bridge ---

    def maybe_start_spotify_bridge(self, *, safe_mode_no_mods: bool) -> None:
        self.stop_spotify_bridge()
        if safe_mode_no_mods or self._win._repo is None:
            return
        st = self.current_spotify_status()
        if not (st.enabled and st.tools_ready and st.spotify_mod_installed):
            return
        cmd = build_spotify_bridge_command(self._win._repo)
        task = host.StreamingTask(
            "Spotify PipeWire Bridge",
            cmd,
            on_line=lambda _l: None,
            on_exit=lambda _c: None,
        )
        self._spotify_task = task
        task.start()
        self._win._dashboard.append_log("[mods] Started PipeWire Spotify Radio metadata bridge.\n")

    def stop_spotify_bridge(self) -> None:
        task = self._spotify_task
        self._spotify_task = None
        if task is not None and task.is_running:
            task.terminate()

    def toggle_spotify_bridge(self, enabled: bool) -> None:
        self._win._cfg.enable_spotify_bridge = enabled
        self._win._cfg.save()
        if not enabled:
            self.stop_spotify_bridge()
        self._win.toast(
            "Spotify Radio PipeWire bridge will start automatically with Play."
            if enabled
            else "Disabled Spotify Radio PipeWire bridge."
        )

    # --- Mod Profiles ---

    def save_profile(self, name: str) -> None:
        if self._win._repo is None:
            return
        ok, msg, _prof = save_mod_profile(self._win._repo, name, self.installed, self.local_mods)
        self._win.toast(msg)
        if ok:
            self._win.refresh_all()

    def apply_profile(self, slug: str) -> None:
        if self._win._repo is None:
            return
        if self._win._is_anything_running():
            self._win.toast("Close the running game or task before switching mod profiles.")
            return
        ok, msg = apply_mod_profile(self._win._repo, slug, self.catalog, self.installed, self.local_mods)
        self._win.toast(msg)
        self._win.refresh_all()

    def delete_profile(self, slug: str) -> None:
        if self._win._repo is None:
            return
        ok, msg = delete_mod_profile(self._win._repo, slug)
        self._win.toast(msg)
        if ok:
            self._win.refresh_all()

    # --- Catalog & Local Mod Operations ---

    def open_mods_dir(self) -> None:
        if self._win._repo is None:
            self._win.toast("Select your VIctory-xmem repository first.")
            return
        mdir = mods_dir_path(self._win._repo)
        ok, detail = host.open_directory(mdir, create=True)
        self._win.toast("Opened local/mods folder." if ok else detail)

    def set_mods_bypass(self, bypass: bool) -> None:
        if self._win._repo is None or self._win._doc is None:
            return
        self._win._save_run_conf_edits({"VICTORY_NO_MODS": "1" if bypass else None})

    def install_mod(self, mod_id: str, with_deps: bool, replace_conflicts: bool) -> None:
        if self._win._repo is None:
            self._win.toast("Select your VIctory-xmem repository first.")
            return
        if self._win._is_anything_running():
            self._win.toast("Wait for the current game or task to finish before installing mods.")
            return
        mod = self.catalog.mod_by_id(mod_id)
        mod_name = mod.name if mod is not None else mod_id
        game_dir = self._win._doc.explicit.get("GAME", "") if self._win._doc else ""
        try:
            cmd = mod_install_command(
                self._win._repo,
                mod_id,
                with_deps=with_deps,
                replace_conflicts=replace_conflicts,
                game_dir=game_dir,
            )
        except ValueError as exc:
            self._win.toast(str(exc))
            return
        self._start_task(mod_id, f"Installing {mod_name}", cmd)

    def uninstall_mod(self, mod_id: str, force: bool) -> None:
        if self._win._repo is None:
            self._win.toast("Select your VIctory-xmem repository first.")
            return
        if self._win._is_anything_running():
            self._win.toast("Wait for the current game or task to finish before uninstalling mods.")
            return
        mod = self.catalog.mod_by_id(mod_id)
        mod_name = mod.name if mod is not None else mod_id
        game_dir = self._win._doc.explicit.get("GAME", "") if self._win._doc else ""
        try:
            cmd = mod_uninstall_command(
                self._win._repo,
                mod_id,
                force=force,
                game_dir=game_dir,
            )
        except ValueError as exc:
            self._win.toast(str(exc))
            return
        self._start_task(mod_id, f"Uninstalling {mod_name}", cmd)

    def _start_task(self, mod_id: str, label: str, cmd: HostCommand) -> None:
        self.page.set_mod_task_state(busy=True, mod_id=mod_id, label=label)
        self._win._dashboard.append_log(f"\n=== {label} ===\n")
        batcher = LogLineBatcher()
        self._task_log_batcher = batcher

        def _on_line(line: str) -> None:
            if batcher.push(line):
                GLib.timeout_add(50, self._flush_task_output, batcher)

        def _on_exit(code: int) -> None:
            GLib.idle_add(self._on_task_exit, label, code, batcher)

        task = host.StreamingTask(label, cmd, on_line=_on_line, on_exit=_on_exit)
        self.task = task
        task.start()
        self._win._sync_running_ui()

    def _flush_task_output(self, batcher: LogLineBatcher) -> bool:
        if batcher is not self._task_log_batcher:
            return GLib.SOURCE_REMOVE
        lines, has_more = batcher.drain(max_lines=500)
        if lines:
            self.page.append_task_logs(lines)
            self._win._dashboard.append_logs(lines)
        return GLib.SOURCE_CONTINUE if has_more else GLib.SOURCE_REMOVE

    def _on_task_exit(self, label: str, code: int, batcher: LogLineBatcher | None = None) -> bool:
        active_batcher = batcher if batcher is not None else self._task_log_batcher
        if active_batcher is not None:
            remaining = active_batcher.drain_all()
            if remaining:
                self.page.append_task_logs(remaining)
                self._win._dashboard.append_logs(remaining)
            if self._task_log_batcher is active_batcher:
                self._task_log_batcher = None
        self.task = None
        self.page.set_mod_task_state(busy=False)
        self._win._dashboard.append_log(f"=== {label} exited with code {code} ===\n")
        self._win._sync_running_ui()
        if code == 0:
            self._win.toast(f"{label} completed.")
        elif code in (143, -15):
            self._win.toast(f"{label} cancelled.")
        else:
            self._win.toast(f"{label} failed (exit {code}) — check the log.")
        self._win.refresh_all()
        return GLib.SOURCE_REMOVE

    def cancel_task(self) -> None:
        if self.task is not None and self.task.is_running:
            self.task.terminate()

    def toggle_catalog_mod(self, mod_id: str, enabled: bool, disable_conflicts: list[str]) -> None:
        if self._win._repo is None:
            return
        if self._win._is_anything_running():
            self._win.toast("Close the running game or task before toggling mods.")
            return
        for cid in disable_conflicts:
            set_mod_enabled(self._win._repo, cid, False, installed=self.installed)
        ok, msg = set_mod_enabled(self._win._repo, mod_id, enabled, installed=self.installed)
        self._win.toast(msg if ok else f"Mod toggle failed: {msg}")
        self._win.refresh_all()

    def toggle_local_mod(self, path: Path, enabled: bool) -> None:
        if self._win._is_anything_running():
            self._win.toast("Close the running game or task before toggling mods.")
            return
        ok, msg, _ = set_local_mod_enabled(path, enabled)
        self._win.toast(msg if ok else f"Local mod toggle failed: {msg}")
        self._win.refresh_all()

    def prompt_delete_local_mod(self, path: Path) -> None:
        if self._win._is_anything_running():
            self._win.toast("Close the running game or task before removing mods.")
            return
        dlg = Adw.AlertDialog(
            heading=f"Delete {path.name}?",
            body=f"This removes {path.name} from your local mods folder permanently.",
        )
        dlg.add_response("cancel", "Cancel")
        dlg.add_response("delete", "Delete")
        dlg.set_response_appearance("delete", Adw.ResponseAppearance.DESTRUCTIVE)
        dlg.set_default_response("cancel")
        dlg.set_close_response("cancel")

        def _on_resp(_d: Adw.AlertDialog, resp: str) -> None:
            if resp == "delete":
                ok, msg = delete_local_mod(path)
                self._win.toast(msg if ok else f"Delete failed: {msg}")
                self._win.refresh_all()

        dlg.connect("response", _on_resp)
        dlg.present(self._win)

    def prompt_import_local_mod(self) -> None:
        if self._win._repo is None:
            self._win.toast("Select your VIctory-xmem repository first.")
            return
        if self._win._is_anything_running():
            self._win.toast("Close the running game or task before importing mods.")
            return
        dlg = Gtk.FileDialog(title="Add Local Mod (.asi, .dll, .luau)")
        filt = Gtk.FileFilter()
        filt.set_name("Mod files (*.asi, *.dll, *.luau)")
        for pat in ("*.asi", "*.ASI", "*.dll", "*.DLL", "*.luau", "*.LUAU"):
            filt.add_pattern(pat)
        store = Gio.ListStore.new(Gtk.FileFilter)
        store.append(filt)
        dlg.set_filters(store)

        def _on_open(dialog: Gtk.FileDialog, result: Gio.AsyncResult) -> None:
            try:
                gfile = dialog.open_finish(result)
            except GLib.Error:
                return
            if gfile is None or self._win._repo is None:
                return
            raw_path = gfile.get_path()
            if not raw_path:
                self._win.toast("Could not access the chosen file path.")
                return
            ok, msg, _dest, insp = import_local_mod(self._win._repo, Path(raw_path))
            if ok and insp is not None and insp.inferred_framework in {"vicehook", "vise", "kerosene"}:
                self._win.toast(f"{msg} ({insp.badge_label})")
            else:
                self._win.toast(msg)
            self._win.refresh_all()

        dlg.open(self._win, None, _on_open)

    def check_updates_async(self) -> None:
        if self._win._repo is None or not self.installed:
            self._win.toast("No installed catalog mods to check.")
            return
        catalog = self.catalog
        installed = dict(self.installed)
        self.page.set_checking_updates(True)

        def _worker() -> None:
            updates = check_mod_updates(catalog, installed)
            GLib.idle_add(self._apply_updates, updates)

        threading.Thread(target=_worker, name="check-mod-updates", daemon=True).start()

    def _apply_updates(self, updates: dict[str, ModUpdateInfo]) -> bool:
        self.mod_updates = updates
        self.page.set_mod_updates(updates)
        count = sum(1 for u in updates.values() if u.has_update)
        errs = sum(1 for u in updates.values() if u.error)
        if count:
            noun = "update" if count == 1 else "updates"
            self._win.toast(f"Found {count} mod {noun} available.")
        elif errs and errs == len(updates):
            self._win.toast("Could not reach GitHub to check mod updates.")
        else:
            self._win.toast("All installed catalog mods are up to date.")
        return GLib.SOURCE_REMOVE
