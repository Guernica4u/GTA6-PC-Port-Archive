"""4-step Libadwaita Guided First-Run Onboarding & Runtime Manager dialog."""

from __future__ import annotations

import threading
from collections.abc import Callable
from pathlib import Path
from typing import TYPE_CHECKING

import gi

gi.require_version("Gtk", "4.0")
gi.require_version("Adw", "1")

from gi.repository import Adw, GLib, Gtk

from victory_launcher.core.hardware import MIN_RECOMMENDED_MAP_COUNT, RebarStatus
from victory_launcher.core.runtimes import (
    RuntimeInventory,
    download_and_install_ge_proton,
    fetch_latest_ge_proton_release,
    inspect_runtimes,
)
from victory_launcher.ui.markup import esc, make_action_row

if TYPE_CHECKING:
    from victory_launcher.ui.window import VictoryLauncherWindow


class OnboardingDialog(Adw.Dialog):
    """4-step setup wizard: Repo & Game -> Hardware Preflight -> Runtimes -> Build & Saves."""

    def __init__(
        self,
        win: VictoryLauncherWindow,
        *,
        on_completed: Callable[[], None] | None = None,
    ) -> None:
        super().__init__(
            title="Guided Setup & Runtimes",
            content_width=680,
            content_height=580,
        )
        self._win = win
        self._on_completed = on_completed
        self._step = 0
        self._runtime_inv: RuntimeInventory | None = None
        self._ge_installing = False

        toolbar = Adw.ToolbarView()
        header = Adw.HeaderBar()
        self._step_title = Adw.WindowTitle(title="Guided Setup", subtitle="Step 1 of 4 — Repository & Game Files")
        header.set_title_widget(self._step_title)
        toolbar.add_top_bar(header)

        self._stack = Gtk.Stack(
            transition_type=Gtk.StackTransitionType.SLIDE_LEFT_RIGHT,
            vexpand=True,
            hexpand=True,
        )
        self._stack.add_named(self._build_step_repo(), "step0")
        self._stack.add_named(self._build_step_hardware(), "step1")
        self._stack.add_named(self._build_step_runtimes(), "step2")
        self._stack.add_named(self._build_step_prepare(), "step3")

        scroller = Gtk.ScrolledWindow(hscrollbar_policy=Gtk.PolicyType.NEVER, vexpand=True)
        clamp = Adw.Clamp(maximum_size=620, margin_top=16, margin_bottom=16, margin_start=18, margin_end=18)
        clamp.set_child(self._stack)
        scroller.set_child(clamp)
        toolbar.set_content(scroller)

        # Bottom stepper bar
        footer = Gtk.Box(
            orientation=Gtk.Orientation.HORIZONTAL,
            spacing=10,
            margin_top=10,
            margin_bottom=12,
            margin_start=16,
            margin_end=16,
        )
        self._back_btn = Gtk.Button(label="Back")
        self._back_btn.connect("clicked", lambda _b: self._go_step(self._step - 1))
        footer.append(self._back_btn)

        self._dots_label = Gtk.Label(label="● ○ ○ ○", hexpand=True, halign=Gtk.Align.CENTER)
        self._dots_label.add_css_class("dimmed")
        footer.append(self._dots_label)

        self._next_btn = Gtk.Button(label="Next")
        self._next_btn.add_css_class("suggested-action")
        self._next_btn.connect("clicked", self._on_next_clicked)
        footer.append(self._next_btn)
        toolbar.add_bottom_bar(footer)

        self.set_child(toolbar)
        self.refresh_state()
        self._refresh_runtimes_async()

    # --- Step 1: Repo & Game ---

    def _build_step_repo(self) -> Gtk.Widget:
        box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=16)
        intro = Gtk.Label(
            label=(
                "Point Xmemlauncher to your VIctory-xmem repository (or clone it directly) and select the "
                "unpacked game folder containing game_scarlett_master.exe."
            ),
            xalign=0,
            wrap=True,
        )
        intro.add_css_class("dimmed")
        box.append(intro)

        grp = Adw.PreferencesGroup(title="1. Repository & Game Dump")
        self._repo_row = make_action_row("VIctory-xmem Repository", "Checking…")
        repo_btns = Gtk.Box(orientation=Gtk.Orientation.HORIZONTAL, spacing=6, valign=Gtk.Align.CENTER)
        pick_repo = Gtk.Button(label="Select Folder…")
        pick_repo.connect("clicked", lambda _b: self._win.prompt_choose_repo())
        clone_repo = Gtk.Button(label="Clone Repo…")
        clone_repo.connect("clicked", lambda _b: self._win.prompt_clone_repo())
        repo_btns.append(pick_repo)
        repo_btns.append(clone_repo)
        self._repo_row.add_suffix(repo_btns)
        grp.add(self._repo_row)

        self._game_row = make_action_row("Unpacked Game Folder (GAME=)", "Checking…")
        pick_game = Gtk.Button(label="Select Game Folder…", valign=Gtk.Align.CENTER)
        pick_game.connect("clicked", lambda _b: self._win.prompt_choose_game_dir())
        self._game_row.add_suffix(pick_game)
        grp.add(self._game_row)

        recheck = Gtk.Button(label="Refresh Detection", halign=Gtk.Align.END)
        recheck.add_css_class("flat")
        recheck.connect("clicked", lambda _b: self._refresh_all())
        box.append(grp)
        box.append(recheck)
        return box

    # --- Step 2: Hardware & Linux Preflight ---

    def _build_step_hardware(self) -> Gtk.Widget:
        box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=16)
        intro = Gtk.Label(
            label=(
                "Verify your AMD GPU, Resizable BAR, PCIe lane width, RAM, /dev/ntsync, and vm.max_map_count. "
                "Applying recommendations is strictly opt-in."
            ),
            xalign=0,
            wrap=True,
        )
        intro.add_css_class("dimmed")
        box.append(intro)

        grp = Adw.PreferencesGroup(title="2. Hardware & Linux Kernel Preflight")
        self._hw_gpu_row = make_action_row("GPU & PCIe Bus", "Scanning…")
        self._hw_ram_row = make_action_row("CPU & Memory", "Scanning…")
        self._hw_kernel_row = make_action_row("Linux Kernel Sync & Memory Map", "Scanning…")
        self._hw_rec_row = make_action_row("Hardware Profile Recommendations", "Scanning…")
        self._apply_rec_btn = Gtk.Button(label="Review & Apply…", valign=Gtk.Align.CENTER)
        self._apply_rec_btn.add_css_class("suggested-action")
        self._apply_rec_btn.connect("clicked", lambda _b: self._win._open_hardware_recommendations_dialog())
        self._hw_rec_row.add_suffix(self._apply_rec_btn)
        for r in (self._hw_gpu_row, self._hw_ram_row, self._hw_kernel_row, self._hw_rec_row):
            grp.add(r)
        box.append(grp)
        return box

    # --- Step 3: Verified Runtimes (GE-Proton, FSR 4, XeSS) ---

    def _build_step_runtimes(self) -> Gtk.Widget:
        box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=16)
        intro = Gtk.Label(
            label=(
                "VIctory-xmem requires a modern Wine 9+ / GE-Proton runtime (for Windows 10 DLLs like "
                "bcryptprimitives.dll) and optional upscaler DLLs (AMD FSR 4 and Intel XeSS). "
                "Downloads verify upstream cryptographic checksums fail-closed before extracting."
            ),
            xalign=0,
            wrap=True,
        )
        intro.add_css_class("dimmed")
        box.append(intro)

        grp = Adw.PreferencesGroup(title="3. Proton & Upscaler Runtimes")
        self._proton_row = make_action_row("GE-Proton / Wine Runtime", "Scanning…")
        self._ge_install_btn = Gtk.Button(label="Install Latest GE-Proton", valign=Gtk.Align.CENTER)
        self._ge_install_btn.add_css_class("suggested-action")
        self._ge_install_btn.connect("clicked", lambda _b: self._install_latest_ge_proton())
        self._proton_row.add_suffix(self._ge_install_btn)
        grp.add(self._proton_row)

        self._fsr4_row = make_action_row("AMD FSR 4 & Frame Generation", "Checking…")
        self._fsr4_btn = Gtk.Button(label="Setup FSR 4", valign=Gtk.Align.CENTER)
        self._fsr4_btn.connect("clicked", lambda _b: self._run_setup_step("fsr4"))
        self._fsr4_row.add_suffix(self._fsr4_btn)
        grp.add(self._fsr4_row)

        self._xess_row = make_action_row("Intel XeSS (libxess.dll)", "Checking…")
        self._xess_btn = Gtk.Button(label="Setup XeSS", valign=Gtk.Align.CENTER)
        self._xess_btn.connect("clicked", lambda _b: self._run_setup_step("xess"))
        self._xess_row.add_suffix(self._xess_btn)
        grp.add(self._xess_row)

        self._runtime_progress = Gtk.Label(label="", xalign=0, wrap=True)
        self._runtime_progress.add_css_class("dimmed")
        self._runtime_progress.set_visible(False)

        box.append(grp)
        box.append(self._runtime_progress)
        return box

    # --- Step 4: Prepare, Build & Optional Save Import ---

    def _build_step_prepare(self) -> Gtk.Widget:
        box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=16)
        intro = Gtk.Label(
            label=(
                "Run any remaining setup, driver build, shader translation, and pipeline warming steps, "
                "or import your existing saves from another Linux installation."
            ),
            xalign=0,
            wrap=True,
        )
        intro.add_css_class("dimmed")
        box.append(intro)

        grp = Adw.PreferencesGroup(title="4. Build, Warm & Import Saves")
        self._prep_row = make_action_row("Remaining Setup & Build Steps", "Checking…")
        self._run_missing_btn = Gtk.Button(label="Run All Needed Steps", valign=Gtk.Align.CENTER)
        self._run_missing_btn.add_css_class("suggested-action")
        self._run_missing_btn.connect("clicked", self._on_run_missing_clicked)
        self._prep_row.add_suffix(self._run_missing_btn)
        grp.add(self._prep_row)

        self._saves_row = make_action_row(
            "Import Existing Saves (Optional)",
            "Bring in story saves from another VIctory checkout, VODKA, PengVIn, or backup archive.",
        )
        open_saves_btn = Gtk.Button(label="Open Saves Tab", valign=Gtk.Align.CENTER)
        open_saves_btn.connect("clicked", self._on_open_saves_clicked)
        self._saves_row.add_suffix(open_saves_btn)
        grp.add(self._saves_row)
        box.append(grp)
        return box

    # --- Navigation & State Sync ---

    def _go_step(self, idx: int) -> None:
        self._step = max(0, min(3, idx))
        self._stack.set_visible_child_name(f"step{self._step}")
        titles = (
            "Step 1 of 4 — Repository & Game Files",
            "Step 2 of 4 — Hardware & Linux Preflight",
            "Step 3 of 4 — Runtimes (GE-Proton / FSR 4 / XeSS)",
            "Step 4 of 4 — Build, Warm & Saves",
        )
        self._step_title.set_subtitle(titles[self._step])
        dots = " ".join("●" if i == self._step else "○" for i in range(4))
        self._dots_label.set_label(dots)
        self._back_btn.set_sensitive(self._step > 0)
        self._next_btn.set_label("Finish" if self._step == 3 else "Next")
        self.refresh_state()

    def _on_next_clicked(self, _btn: Gtk.Button) -> None:
        if self._step < 3:
            self._go_step(self._step + 1)
            return
        if self._on_completed is not None:
            self._on_completed()
        self.close()

    def _refresh_all(self) -> None:
        self._win.refresh_all()
        self._refresh_runtimes_async()
        self.refresh_state()

    def refresh_state(self) -> None:
        # Step 1
        repo = self._win._repo
        if repo is not None:
            self._repo_row.set_subtitle(esc(f"Configured: {repo}"))
        else:
            self._repo_row.set_subtitle("Not selected — pick an existing checkout or clone VIctory-xmem.")

        doc = self._win._doc
        game_val = doc.explicit.get("GAME", "") if doc is not None else ""
        if game_val:
            self._game_row.set_subtitle(esc(f"Configured: {game_val}"))
        else:
            self._game_row.set_subtitle("Not set — pick the folder containing game_scarlett_master.exe.")

        # Step 2
        hw = self._win._hw_profile
        if hw is not None:
            gpu = hw.gpu
            pcie_note = f" · {gpu.pcie_label}" if gpu.pcie_label else ""
            rebar_note = f"ReBAR {gpu.rebar.value}" if gpu.rebar is not RebarStatus.UNKNOWN else ""
            self._hw_gpu_row.set_subtitle(
                esc(" · ".join(p for p in (gpu.model, gpu.arch.value, gpu.vram_gb_label, rebar_note) if p) + pcie_note)
            )
            self._hw_ram_row.set_subtitle(
                esc(f"{hw.cpu.model} ({hw.cpu.physical_cores}C/{hw.cpu.logical_threads}T) · {hw.ram_gb_label}")
            )
            kparts = []
            if hw.ntsync_available is True:
                kparts.append("/dev/ntsync active")
            elif hw.ntsync_available is False:
                kparts.append("fsync/esync (/dev/ntsync not loaded)")
            if hw.vm_max_map_count > 0:
                warn = " (below 1,048,576!)" if hw.vm_max_map_count < MIN_RECOMMENDED_MAP_COUNT else " (OK)"
                kparts.append(f"vm.max_map_count={hw.vm_max_map_count:,}{warn}")
            self._hw_kernel_row.set_subtitle(esc(" · ".join(kparts) if kparts else "Not probed"))
        plan = self._win._hw_plan
        if plan is not None:
            changes = len(plan.actionable_changes)
            if changes:
                self._hw_rec_row.set_subtitle(f"{plan.tier_label} — {changes} recommended setting(s) available.")
                self._apply_rec_btn.set_sensitive(True)
            else:
                self._hw_rec_row.set_subtitle(f"{plan.tier_label} — run.conf already matches recommendations.")
                self._apply_rec_btn.set_sensitive(False)

        # Step 4
        rd = self._win._readiness
        if rd is None:
            self._prep_row.set_subtitle("Select a repository in Step 1 first.")
            self._run_missing_btn.set_sensitive(False)
        elif rd.missing_prepare_steps:
            self._prep_row.set_subtitle(f"Needed: {' → '.join(rd.missing_prepare_steps)}")
            self._run_missing_btn.set_sensitive(not self._win._is_anything_running())
        else:
            self._prep_row.set_subtitle("All setup, build, shader, and pipeline checks are ready to play!")
            self._run_missing_btn.set_sensitive(False)

    def _refresh_runtimes_async(self) -> None:
        repo = self._win._repo
        doc = self._win._doc

        def _worker() -> None:
            inv = inspect_runtimes(repo, doc=doc)
            GLib.idle_add(self._apply_runtime_inventory, inv)

        threading.Thread(target=_worker, name="scan-runtimes", daemon=True).start()

    def _apply_runtime_inventory(self, inv: RuntimeInventory) -> bool:
        self._runtime_inv = inv
        if inv.selected_proton is not None and inv.selected_proton.compatible:
            p = inv.selected_proton
            extra = " · amdxc64 OK" if p.has_amdxc64 else ""
            self._proton_row.set_subtitle(esc(f"Ready: {p.name} ({p.source}{extra})"))
            self._ge_install_btn.set_label("Install / Update GE-Proton")
        elif inv.selected_proton is not None:
            self._proton_row.set_subtitle(
                esc(f"Outdated Proton found ({inv.selected_proton.name}, missing bcryptprimitives.dll) — install GE-Proton.")
            )
            self._ge_install_btn.set_label("Install Latest GE-Proton")
        else:
            self._proton_row.set_subtitle("No compatible Proton found — click to download & verify latest GE-Proton.")
            self._ge_install_btn.set_label("Install Latest GE-Proton")

        self._fsr4_row.set_subtitle(
            "Installed in deps/fsr4/ (SHA-256 verified by setup.sh)."
            if inv.fsr4_installed
            else "Not installed yet — click Setup FSR 4 (recommended for AMD RDNA 3/4)."
        )
        self._fsr4_btn.set_sensitive(self._win._repo is not None and not self._win._is_anything_running())

        self._xess_row.set_subtitle(
            "Installed in deps/xess/libxess.dll (SHA-256 verified by setup.sh)."
            if inv.xess_installed
            else "Not installed yet — optional Intel XeSS upscaler."
        )
        self._xess_btn.set_sensitive(self._win._repo is not None and not self._win._is_anything_running())
        return GLib.SOURCE_REMOVE

    def _install_latest_ge_proton(self) -> None:
        if self._ge_installing:
            return
        self._ge_installing = True
        self._ge_install_btn.set_sensitive(False)
        self._runtime_progress.set_visible(True)
        self._runtime_progress.set_label("Checking latest GE-Proton release on GitHub…")

        def _progress(msg: str) -> None:
            GLib.idle_add(self._runtime_progress.set_label, msg)

        def _worker() -> None:
            rel, err = fetch_latest_ge_proton_release()
            if rel is None:
                GLib.idle_add(self._finish_ge_install, False, err)
                return
            ok, msg, _path = download_and_install_ge_proton(rel, on_progress=_progress)
            GLib.idle_add(self._finish_ge_install, ok, msg)

        threading.Thread(target=_worker, name="install-ge-proton", daemon=True).start()

    def _finish_ge_install(self, ok: bool, msg: str) -> bool:
        self._ge_installing = False
        self._ge_install_btn.set_sensitive(True)
        self._runtime_progress.set_label(msg)
        self._win.toast(msg)
        if ok:
            self._refresh_runtimes_async()
            self._win.refresh_all()
        return GLib.SOURCE_REMOVE

    def _run_setup_step(self, step_id: str) -> None:
        self.close()
        self._win.select_section("prepare")
        self._win._run_prepare_step(step_id)

    def _on_run_missing_clicked(self, _btn: Gtk.Button) -> None:
        if self._on_completed is not None:
            self._on_completed()
        self.close()
        self._win.select_section("prepare")
        self._win._run_all_missing_steps()

    def _on_open_saves_clicked(self, _btn: Gtk.Button) -> None:
        if self._on_completed is not None:
            self._on_completed()
        self.close()
        self._win.select_section("saves")
