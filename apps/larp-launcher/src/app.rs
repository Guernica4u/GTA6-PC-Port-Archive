//! Modern App Shell UI, drag-and-drop workflow, Light/Dark theming, and official SDK
//! installers for `larp-launcher`.
//!
//! Copyright (C) 2026 Larp contributors (GPL-3.0-or-later).
//! Neon dark aesthetic inspired by Darner (`GPL-3.0-or-later`).
//! Guided workflow and Authenticode SDK setup inspired by Foxhound (`GPL-3.0-or-later`).
//! Rendered with `eframe` / `egui` (`MIT OR Apache-2.0`).

use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::Instant;

use eframe::egui::{self, Align, Color32, CornerRadius, Id, Layout, RichText, Stroke, StrokeKind, Vec2};

use larp_core::i18n;

use crate::actions::{
    self, DownloadProgress, ElevationOutcome, ExitDiagnosis, LaunchParams, NvProfileAction,
};
use crate::config::{
    BudgetSelection, ConfigLocation, ConsoleSelection, LauncherConfig, OptionalSdkStatus,
    ThemeMode, resolve_dlss_dir, resolve_fsr_dir,
};
use crate::detect::{
    self, GameDirStatus, GpuInfo, GpuVendor, NvHeapStatus, RuntimeStatus,
};
use crate::icons::{self, Icon};
use crate::options::{self, EnvKeyReject, OptionCategory, OptionControl, OptionSpec};
use crate::theme::{self, Palette, SPACE_LG, SPACE_MD, SPACE_SM, alpha};
use crate::ui_kit::{self, Toast};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NavPage {
    Overview,
    Components,
    Options,
    Diagnostics,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SdkKind {
    D3d12,
    Dlss,
    Fsr,
}

enum BgEvent {
    GpuDetected(Option<GpuInfo>),
    NvHeapChecked(NvHeapStatus),
    CacheMeasured(actions::CacheUsage),
    CacheCleared(Result<u64, String>),
    NvFixFinished(NvProfileAction, Result<ElevationOutcome, String>),
    SdkProgress(SdkKind, DownloadProgress),
    SdkFinished(SdkKind, Result<Option<PathBuf>, String>),
    ZipLogsFinished(Result<String, String>),
    GameExited(Result<i32, String>),
}

pub struct LauncherApp {
    launcher_dir: PathBuf,
    config_loc: ConfigLocation,
    cfg: LauncherConfig,

    page: NavPage,
    active_palette: &'static Palette,
    applied_titlebar_dark: Option<bool>,
    window_revealed: bool,

    gpu: Option<GpuInfo>,
    runtime: RuntimeStatus,
    game_status: GameDirStatus,
    dlss_status: OptionalSdkStatus,
    fsr_status: OptionalSdkStatus,
    nv_heap: NvHeapStatus,
    cache_usage: Option<actions::CacheUsage>,

    show_clear_cache_modal: bool,
    d3d12_progress: Option<DownloadProgress>,
    dlss_progress: Option<DownloadProgress>,
    fsr_progress: Option<DownloadProgress>,
    nv_busy: bool,
    zip_busy: bool,
    game_running: bool,

    last_exit_code: Option<i32>,
    zip_result: Option<(bool, String)>,

    opt_category: Option<OptionCategory>,
    opt_search: String,
    custom_env_key: String,
    custom_env_val: String,

    next_toast_id: u64,
    toasts: Vec<Toast>,

    tx: Sender<BgEvent>,
    rx: Receiver<BgEvent>,
}

impl LauncherApp {
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        launcher_dir: PathBuf,
        config_loc: ConfigLocation,
        cfg: LauncherConfig,
    ) -> Self {
        theme::install_egui_themes(&cc.egui_ctx, cfg.theme);
        let active_palette = theme::resolve_palette(&cc.egui_ctx, cfg.theme);

        let (tx, rx) = mpsc::channel();
        let runtime = detect::inspect_runtime(&launcher_dir);
        let runtime_root = runtime.runtime_root().map(PathBuf::from);
        let game_status = detect::inspect_game_dir(cfg.game_dir.as_deref());
        let dlss_status = resolve_dlss_dir(cfg.dlss_dir.as_deref(), runtime_root.as_deref());
        let fsr_status = resolve_fsr_dir(cfg.fsr_dir.as_deref(), runtime_root.as_deref());

        let app = Self {
            launcher_dir,
            config_loc,
            cfg,
            page: NavPage::Overview,
            active_palette,
            applied_titlebar_dark: None,
            window_revealed: false,
            gpu: None,
            runtime,
            game_status,
            dlss_status,
            fsr_status,
            nv_heap: NvHeapStatus::Checking,
            cache_usage: None,
            show_clear_cache_modal: false,
            d3d12_progress: None,
            dlss_progress: None,
            fsr_progress: None,
            nv_busy: false,
            zip_busy: false,
            game_running: false,
            last_exit_code: None,
            zip_result: None,
            opt_category: None,
            opt_search: String::new(),
            custom_env_key: String::new(),
            custom_env_val: String::new(),
            next_toast_id: 1,
            toasts: Vec::new(),
            tx,
            rx,
        };

        app.spawn_gpu_detect(&cc.egui_ctx);
        app.spawn_nv_check(&cc.egui_ctx);
        app.spawn_cache_measure(&cc.egui_ctx);
        app
    }

    fn push_toast(&mut self, ok: bool, message: String) {
        let id = self.next_toast_id;
        self.next_toast_id += 1;
        self.toasts.push(Toast {
            id,
            ok,
            message,
            created_at: Instant::now(),
        });
    }

    fn spawn_gpu_detect(&self, ctx: &egui::Context) {
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        thread::spawn(move || {
            let gpu = detect::detect_gpu();
            let _ = tx.send(BgEvent::GpuDetected(gpu));
            ctx.request_repaint();
        });
    }

    fn spawn_nv_check(&self, ctx: &egui::Context) {
        let Some(larp_exe) = self.runtime.larp_exe.clone() else {
            return;
        };
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        thread::spawn(move || {
            let status = detect::query_nv_heap(&larp_exe);
            let _ = tx.send(BgEvent::NvHeapChecked(status));
            ctx.request_repaint();
        });
    }

    fn spawn_cache_measure(&self, ctx: &egui::Context) {
        let Some(cache_dir) = self.cfg.effective_cache_dir() else {
            return;
        };
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        thread::spawn(move || {
            let usage = actions::measure_cache_usage(&cache_dir);
            let _ = tx.send(BgEvent::CacheMeasured(usage));
            ctx.request_repaint();
        });
    }

    fn save_config(&mut self) {
        if let Err(err) = self.cfg.save(&self.config_loc.path) {
            self.push_toast(false, format!("{err:#}"));
        }
    }

    fn sync_native_theme(&mut self, ctx: &egui::Context, pal: &Palette) {
        if self.applied_titlebar_dark != Some(pal.is_dark) {
            ctx.send_viewport_cmd(egui::ViewportCommand::SetTheme(if pal.is_dark {
                egui::SystemTheme::Dark
            } else {
                egui::SystemTheme::Light
            }));
            theme::apply_native_title_bar_theme(pal);
            self.applied_titlebar_dark = Some(pal.is_dark);
        }
    }

    fn refresh_paths(&mut self, ctx: &egui::Context) {
        self.runtime = detect::inspect_runtime(&self.launcher_dir);
        let runtime_root = self.runtime.runtime_root().map(PathBuf::from);
        self.game_status = detect::inspect_game_dir(self.cfg.game_dir.as_deref());
        self.dlss_status = resolve_dlss_dir(self.cfg.dlss_dir.as_deref(), runtime_root.as_deref());
        self.fsr_status = resolve_fsr_dir(self.cfg.fsr_dir.as_deref(), runtime_root.as_deref());
        self.spawn_cache_measure(ctx);
    }

    fn set_game_dir(&mut self, path: PathBuf, ctx: &egui::Context) {
        let dir = if path.is_file() {
            path.parent().map(PathBuf::from).unwrap_or(path)
        } else {
            path
        };
        self.cfg.game_dir = Some(dir);
        self.save_config();
        self.refresh_paths(ctx);
        match &self.game_status {
            GameDirStatus::ReadyManifest { title_name, title_id, .. } => {
                self.push_toast(
                    true,
                    i18n::format("launcher.game.ready_manifest", &[title_name, title_id]),
                );
            }
            GameDirStatus::ReadyFallback { exe } => {
                let name = exe.file_name().and_then(|n| n.to_str()).unwrap_or_default();
                self.push_toast(
                    true,
                    i18n::format("launcher.game.ready_fallback", &[&name]),
                );
            }
            GameDirStatus::NoExecutable => {
                self.push_toast(false, i18n::text("launcher.game.no_exe").to_owned());
            }
            GameDirStatus::Unset => {}
        }
    }

    fn handle_drag_and_drop(&mut self, ctx: &egui::Context, pal: &Palette) {
        let hovered = ctx.input(|i| !i.raw.hovered_files.is_empty());
        let dropped: Vec<PathBuf> = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .filter_map(|f| f.path.clone())
                .collect()
        });

        if let Some(first) = dropped.into_iter().next() {
            self.set_game_dir(first, ctx);
            return;
        }

        if hovered {
            let rect = ctx.content_rect();
            egui::Area::new(Id::new("drop_overlay"))
                .order(egui::Order::Foreground)
                .fixed_pos(rect.min)
                .show(ctx, |ui| {
                    ui.set_min_size(rect.size());
                    let p = ui.painter();
                    p.rect_filled(rect, CornerRadius::ZERO, alpha(pal.bg_canvas, 220));
                    let box_rect = rect.shrink(28.0);
                    let overlay_bg = if pal.is_dark {
                        pal.bg_card_elevated
                    } else {
                        pal.bg_card
                    };
                    p.rect_filled(box_rect, CornerRadius::same(14), alpha(overlay_bg, 238));
                    p.rect_stroke(
                        box_rect,
                        CornerRadius::same(14),
                        Stroke::new(2.0_f32, pal.accent_cyan),
                        StrokeKind::Inside,
                    );
                    ui.scope_builder(egui::UiBuilder::new().max_rect(box_rect), |ui| {
                        ui.centered_and_justified(|ui| {
                            ui.vertical_centered(|ui| {
                                ui.add_space(box_rect.height() * 0.34);
                                icons::widget(ui, Icon::DropFolder, 48.0, pal.accent_cyan);
                                ui.add_space(12.0);
                                ui.label(
                                    RichText::new(i18n::text("launcher.drop.hint"))
                                        .size(17.0)
                                        .strong()
                                        .color(pal.text_primary),
                                );
                            });
                        });
                    });
                });
        }
    }

    fn drain_events(&mut self, ctx: &egui::Context) {
        while let Ok(ev) = self.rx.try_recv() {
            match ev {
                BgEvent::GpuDetected(gpu) => self.gpu = gpu,
                BgEvent::NvHeapChecked(nv) => self.nv_heap = nv,
                BgEvent::CacheMeasured(usage) => self.cache_usage = Some(usage),
                BgEvent::CacheCleared(res) => {
                    match res {
                        Ok(freed) => {
                            let msg = i18n::format(
                                "launcher.cache.cleared",
                                &[&actions::format_bytes(freed)],
                            );
                            self.push_toast(true, msg);
                        }
                        Err(e) => self.push_toast(false, e),
                    }
                    self.spawn_cache_measure(ctx);
                }
                BgEvent::NvFixFinished(action, res) => {
                    self.nv_busy = false;
                    match res {
                        Ok(ElevationOutcome::Success) => {
                            self.nv_heap = NvHeapStatus::Checking;
                            self.spawn_nv_check(ctx);
                            let msg = match action {
                                NvProfileAction::SetMb(mb) => i18n::format("launcher.nv.ok", &[&mb]),
                                NvProfileAction::Remove => i18n::text("launcher.nv.removed").to_owned(),
                            };
                            self.push_toast(true, msg);
                        }
                        Ok(ElevationOutcome::Cancelled) => {
                            self.push_toast(false, i18n::text("launcher.nv.uac_cancelled").to_owned());
                        }
                        Err(e) => {
                            self.push_toast(false, i18n::format("launcher.nv.fix_err", &[&e]));
                        }
                    }
                }
                BgEvent::SdkProgress(kind, prog) => match kind {
                    SdkKind::D3d12 => self.d3d12_progress = Some(prog),
                    SdkKind::Dlss => self.dlss_progress = Some(prog),
                    SdkKind::Fsr => self.fsr_progress = Some(prog),
                },
                BgEvent::SdkFinished(kind, res) => match kind {
                    SdkKind::D3d12 => {
                        self.d3d12_progress = None;
                        match res {
                            Ok(_) => {
                                self.runtime = detect::inspect_runtime(&self.launcher_dir);
                                self.push_toast(true, i18n::text("launcher.d3d12.ready").to_owned());
                            }
                            Err(e) => {
                                self.push_toast(false, i18n::format("launcher.d3d12.download_err", &[&e]));
                            }
                        }
                    }
                    SdkKind::Dlss => {
                        self.dlss_progress = None;
                        match res {
                            Ok(dir) => {
                                self.cfg.dlss_dir = dir;
                                self.save_config();
                                self.refresh_paths(ctx);
                                self.push_toast(true, i18n::text("launcher.dlss.installed").to_owned());
                            }
                            Err(e) => {
                                self.push_toast(false, i18n::format("launcher.dlss.download_err", &[&e]));
                            }
                        }
                    }
                    SdkKind::Fsr => {
                        self.fsr_progress = None;
                        match res {
                            Ok(dir) => {
                                self.cfg.fsr_dir = dir;
                                self.save_config();
                                self.refresh_paths(ctx);
                                self.push_toast(true, i18n::text("launcher.fsr.installed").to_owned());
                            }
                            Err(e) => {
                                self.push_toast(false, i18n::format("launcher.fsr.download_err", &[&e]));
                            }
                        }
                    }
                },
                BgEvent::ZipLogsFinished(res) => {
                    self.zip_busy = false;
                    match res {
                        Ok(path) => {
                            let msg = i18n::format("launcher.diag.zip_done", &[&path]);
                            self.zip_result = Some((true, msg.clone()));
                            self.push_toast(true, msg);
                        }
                        Err(e) => {
                            let msg = i18n::format("launcher.diag.zip_err", &[&e]);
                            self.zip_result = Some((false, msg.clone()));
                            self.push_toast(false, msg);
                        }
                    }
                }
                BgEvent::GameExited(res) => {
                    self.game_running = false;
                    match res {
                        Ok(code) => {
                            self.last_exit_code = Some(code);
                            ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
                            if code != 0 {
                                self.page = NavPage::Diagnostics;
                                ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                            }
                        }
                        Err(e) => {
                            self.push_toast(false, e);
                            self.page = NavPage::Diagnostics;
                            ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
                            ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                        }
                    }
                    self.spawn_cache_measure(ctx);
                }
            }
        }
    }

    fn trigger_sdk_install(&mut self, ctx: &egui::Context, kind: SdkKind) {
        let busy = match kind {
            SdkKind::D3d12 => self.d3d12_progress.is_some(),
            SdkKind::Dlss => self.dlss_progress.is_some(),
            SdkKind::Fsr => self.fsr_progress.is_some(),
        };
        if busy {
            return;
        }
        let target_root = self
            .runtime
            .runtime_root()
            .map(PathBuf::from)
            .unwrap_or_else(|| self.launcher_dir.clone());
        let initial = DownloadProgress {
            downloaded_bytes: 0,
            total_bytes: None,
        };
        match kind {
            SdkKind::D3d12 => self.d3d12_progress = Some(initial),
            SdkKind::Dlss => self.dlss_progress = Some(initial),
            SdkKind::Fsr => self.fsr_progress = Some(initial),
        }

        let tx = self.tx.clone();
        let ctx = ctx.clone();
        thread::spawn(move || {
            let mut emit = |p: DownloadProgress| {
                let _ = tx.send(BgEvent::SdkProgress(kind, p));
                ctx.request_repaint();
            };
            let res = match kind {
                SdkKind::D3d12 => actions::install_agility_sdk(&target_root, &mut emit)
                    .map(|()| None)
                    .map_err(|e| format!("{e:#}")),
                SdkKind::Dlss => actions::install_nvidia_dlss(&target_root, &mut emit)
                    .map(Some)
                    .map_err(|e| format!("{e:#}")),
                SdkKind::Fsr => actions::install_amd_fsr(&target_root, &mut emit)
                    .map(Some)
                    .map_err(|e| format!("{e:#}")),
            };
            let _ = tx.send(BgEvent::SdkFinished(kind, res));
            ctx.request_repaint();
        });
    }

    fn trigger_nv_action(&mut self, ctx: &egui::Context, action: NvProfileAction) {
        if self.nv_busy {
            return;
        }
        let Some(larp_exe) = self.runtime.larp_exe.clone() else {
            return;
        };
        self.nv_busy = true;
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        thread::spawn(move || {
            let res =
                actions::run_nv_profile_elevated(&larp_exe, action).map_err(|e| format!("{e:#}"));
            let _ = tx.send(BgEvent::NvFixFinished(action, res));
            ctx.request_repaint();
        });
    }

    fn trigger_clear_cache(&mut self, ctx: &egui::Context) {
        let (Some(cache), Some(data)) = (self.cfg.effective_cache_dir(), self.cfg.effective_data_dir())
        else {
            return;
        };
        let game = self.cfg.game_dir.clone();
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        thread::spawn(move || {
            let res = actions::clear_cache(&cache, &data, game.as_deref()).map_err(|e| format!("{e:#}"));
            let _ = tx.send(BgEvent::CacheCleared(res));
            ctx.request_repaint();
        });
    }

    fn trigger_zip_logs(&mut self, ctx: &egui::Context) {
        if self.zip_busy {
            return;
        }
        let (Some(larp_exe), Some(data_dir)) =
            (self.runtime.larp_exe.clone(), self.cfg.effective_data_dir())
        else {
            return;
        };
        self.zip_busy = true;
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        thread::spawn(move || {
            let res = actions::run_zip_logs(&larp_exe, &data_dir).map_err(|e| format!("{e:#}"));
            let _ = tx.send(BgEvent::ZipLogsFinished(res));
            ctx.request_repaint();
        });
    }

    fn launch_blocker(&self) -> Option<String> {
        if self.runtime.larp_exe.is_none() {
            return Some(i18n::text("launcher.larp_exe.missing").to_owned());
        }
        if self.runtime.shader_replace_dir.is_none() {
            return Some(i18n::text("launcher.shader_replace.missing").to_owned());
        }
        if self.runtime.d3d12_core_dll.is_none() {
            return Some(i18n::text("launcher.d3d12.missing").to_owned());
        }
        match &self.game_status {
            GameDirStatus::Unset => Some(i18n::text("launcher.game.missing").to_owned()),
            GameDirStatus::NoExecutable => Some(i18n::text("launcher.game.no_exe").to_owned()),
            GameDirStatus::ReadyManifest { .. } | GameDirStatus::ReadyFallback { .. } => None,
        }
    }

    fn has_health_attention(&self) -> bool {
        self.runtime.larp_exe.is_none()
            || self.runtime.shader_replace_dir.is_none()
            || self.runtime.d3d12_core_dll.is_none()
            || matches!(self.nv_heap, NvHeapStatus::Default512)
            || !matches!(
                self.game_status,
                GameDirStatus::ReadyManifest { .. } | GameDirStatus::ReadyFallback { .. }
            )
    }

    fn has_component_attention(&self) -> bool {
        self.runtime.d3d12_core_dll.is_none()
            || matches!(self.dlss_status, OptionalSdkStatus::Invalid)
            || matches!(self.fsr_status, OptionalSdkStatus::Invalid)
    }

    fn trigger_launch(&mut self, ctx: &egui::Context) {
        if self.game_running || self.launch_blocker().is_some() {
            return;
        }
        let (Some(larp_exe), Some(shader_replace), Some(game_dir), Some(game_exe), Some(data_dir), Some(cache_dir)) = (
            self.runtime.larp_exe.as_ref(),
            self.runtime.shader_replace_dir.as_ref(),
            self.cfg.game_dir.as_ref(),
            self.game_status.executable(),
            self.cfg.effective_data_dir(),
            self.cfg.effective_cache_dir(),
        ) else {
            return;
        };

        let console = actions::effective_console(self.cfg.console_mode, self.gpu.as_ref());
        let stream_budget_mb = actions::effective_stream_budget(self.cfg.stream_budget, self.gpu.as_ref());
        let dlss_dir = self.dlss_status.resolved_path();
        let fsr_dir = self.fsr_status.resolved_path();

        let params = LaunchParams {
            larp_exe,
            game_dir,
            game_exe,
            data_dir: &data_dir,
            cache_dir: &cache_dir,
            dlss_dir,
            fsr_dir,
            shader_replace_dir: shader_replace,
            console,
            stream_budget_mb,
            language: &self.cfg.language,
            env_overrides: &self.cfg.env_overrides,
        };

        match actions::spawn_larp(&params) {
            Ok(mut child) => {
                if self.cfg.close_on_launch {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    return;
                }
                self.game_running = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true));
                let tx = self.tx.clone();
                let ctx = ctx.clone();
                thread::spawn(move || {
                    let res = child
                        .wait()
                        .map(|st| st.code().unwrap_or(-1))
                        .map_err(|e| e.to_string());
                    let _ = tx.send(BgEvent::GameExited(res));
                    ctx.request_repaint();
                });
            }
            Err(e) => {
                self.push_toast(false, format!("{e:#}"));
            }
        }
    }
}

impl eframe::App for LauncherApp {
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        self.active_palette.bg_canvas.to_normalized_gamma_f32()
    }

    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        let pal = theme::resolve_palette(ctx, self.cfg.theme);
        self.active_palette = pal;
        self.sync_native_theme(ctx, pal);
        self.drain_events(ctx);

        // Top 3px Darner-inspired Pink -> Violet -> Cyan accent bar
        egui::TopBottomPanel::top("accent_strip")
            .exact_height(3.0)
            .frame(egui::Frame::NONE)
            .show(ctx, |ui| {
                ui_kit::top_gradient_bar(ui, pal);
            });

        // Fixed 214px Left Sidebar Navigation
        egui::SidePanel::left("sidebar")
            .exact_width(214.0)
            .resizable(false)
            .frame(
                egui::Frame::new()
                    .fill(pal.bg_sidebar)
                    .stroke(Stroke::new(1.0_f32, pal.divider))
                    .inner_margin(egui::Margin::symmetric(14, 16)),
            )
            .show(ctx, |ui| {
                self.draw_sidebar(ui, ctx, pal);
            });

        // Bottom Launch Dock when on Overview
        if self.page == NavPage::Overview {
            egui::TopBottomPanel::bottom("launch_dock")
                .frame(
                    egui::Frame::new()
                        .fill(pal.bg_sidebar)
                        .stroke(Stroke::new(1.0_f32, pal.divider))
                        .inner_margin(egui::Margin::symmetric(20, 12)),
                )
                .show(ctx, |ui| {
                    self.draw_launch_dock(ui, ctx, pal);
                });
        }

        // Main Fluid Workspace
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(pal.bg_canvas).inner_margin(egui::Margin::same(20)))
            .show(ctx, |ui| {
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| match self.page {
                        NavPage::Overview => self.draw_overview_page(ui, ctx, pal),
                        NavPage::Components => self.draw_components_page(ui, ctx, pal),
                        NavPage::Options => self.draw_options_page(ui, pal),
                        NavPage::Diagnostics => self.draw_diagnostics_page(ui, ctx, pal),
                    });
            });

        self.handle_drag_and_drop(ctx, pal);

        if self.show_clear_cache_modal {
            self.draw_clear_cache_modal(ctx, pal);
        }

        ui_kit::toast_overlay(ctx, pal, &mut self.toasts);

        if !self.window_revealed {
            self.window_revealed = true;
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
        }
    }
}

impl LauncherApp {
    fn draw_sidebar(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, pal: &Palette) {
        ui.vertical(|ui| {
            // Brand header
            ui.horizontal(|ui| {
                icons::widget(ui, Icon::Play, 18.0, pal.accent_pink);
                ui.add_space(2.0);
                ui.label(
                    RichText::new(i18n::text("launcher.title"))
                        .size(18.0)
                        .strong()
                        .color(pal.text_primary),
                );
            });
            ui.label(
                RichText::new(i18n::text("launcher.subtitle"))
                    .size(11.5)
                    .color(pal.text_muted),
            );
            if self.config_loc.portable {
                ui.add_space(6.0);
                ui_kit::status_pill(ui, pal, pal.accent_cyan, i18n::text("launcher.portable_badge"));
            }

            ui.add_space(20.0);

            let overview_badge = self.has_health_attention().then_some(pal.state_amber);
            if ui_kit::sidebar_nav_item(
                ui,
                pal,
                "nav_overview",
                Icon::Overview,
                i18n::text("launcher.nav.overview"),
                self.page == NavPage::Overview,
                overview_badge,
            )
            .clicked()
            {
                self.page = NavPage::Overview;
            }

            ui.add_space(4.0);

            let comp_badge = self.has_component_attention().then_some(pal.state_amber);
            if ui_kit::sidebar_nav_item(
                ui,
                pal,
                "nav_components",
                Icon::Folders,
                i18n::text("launcher.nav.components"),
                self.page == NavPage::Components,
                comp_badge,
            )
            .clicked()
            {
                self.page = NavPage::Components;
            }

            ui.add_space(4.0);

            let opt_badge = (!self.cfg.env_overrides.is_empty()).then_some(pal.accent_cyan);
            if ui_kit::sidebar_nav_item(
                ui,
                pal,
                "nav_options",
                Icon::Sliders,
                i18n::text("launcher.nav.options"),
                self.page == NavPage::Options,
                opt_badge,
            )
            .clicked()
            {
                self.page = NavPage::Options;
            }

            ui.add_space(4.0);

            let diag_badge = self
                .last_exit_code
                .is_some_and(|c| c != 0)
                .then_some(pal.state_coral);
            if ui_kit::sidebar_nav_item(
                ui,
                pal,
                "nav_diagnostics",
                Icon::Diagnostics,
                i18n::text("launcher.nav.diagnostics"),
                self.page == NavPage::Diagnostics,
                diag_badge,
            )
            .clicked()
            {
                self.page = NavPage::Diagnostics;
            }
        });

        // Footer: Theme switcher + Language selector
        ui.with_layout(Layout::bottom_up(Align::LEFT), |ui| {
            let current_label = if self.cfg.language.eq_ignore_ascii_case("auto") {
                i18n::text("launcher.lang.auto").to_owned()
            } else {
                i18n::language_name(&self.cfg.language)
                    .unwrap_or(&self.cfg.language)
                    .to_owned()
            };

            let prev = self.cfg.language.clone();
            egui::ComboBox::from_id_salt("sidebar_language")
                .selected_text(current_label)
                .width(184.0)
                .show_ui(ui, |ui| {
                    ui.selectable_value(
                        &mut self.cfg.language,
                        "auto".to_owned(),
                        i18n::text("launcher.lang.auto"),
                    );
                    for (tag, name) in i18n::languages() {
                        ui.selectable_value(
                            &mut self.cfg.language,
                            tag.to_owned(),
                            format!("{name} ({tag})"),
                        );
                    }
                });
            if self.cfg.language != prev {
                i18n::set_language(Some(&self.cfg.language));
                self.save_config();
            }

            ui.horizontal(|ui| {
                icons::widget(ui, Icon::Globe, 13.5, pal.text_muted);
                ui.label(
                    RichText::new(i18n::text("launcher.lang.label"))
                        .size(12.0)
                        .color(pal.text_muted),
                );
            });

            ui.add_space(SPACE_SM);

            let theme_items = [
                (ThemeMode::System, i18n::text("launcher.theme.system")),
                (ThemeMode::Dark, i18n::text("launcher.theme.dark")),
                (ThemeMode::Light, i18n::text("launcher.theme.light")),
            ];
            if ui_kit::compact_segmented_control(
                ui,
                pal,
                "theme_seg",
                &mut self.cfg.theme,
                &theme_items,
            ) {
                theme::set_egui_theme_mode(ctx, self.cfg.theme);
                let next_pal = theme::resolve_palette(ctx, self.cfg.theme);
                self.active_palette = next_pal;
                self.sync_native_theme(ctx, next_pal);
                self.save_config();
                ctx.request_repaint();
            }

            ui.horizontal(|ui| {
                let icon = match self.cfg.theme {
                    ThemeMode::System => Icon::Monitor,
                    ThemeMode::Dark => Icon::Moon,
                    ThemeMode::Light => Icon::Sun,
                };
                icons::widget(ui, icon, 13.5, pal.text_muted);
                ui.label(
                    RichText::new(i18n::text("launcher.theme.label"))
                        .size(12.0)
                        .color(pal.text_muted),
                );
            });
            ui.add_space(4.0);
        });
    }

    fn draw_overview_page(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, pal: &Palette) {
        self.draw_title_hero_card(ui, ctx, pal);
        ui.add_space(SPACE_MD);
        self.draw_health_overview_card(ui, ctx, pal);
        ui.add_space(SPACE_MD);
        self.draw_console_presets_card(ui, pal);
    }

    fn draw_title_hero_card(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, pal: &Palette) {
        let ready = matches!(
            self.game_status,
            GameDirStatus::ReadyManifest { .. } | GameDirStatus::ReadyFallback { .. }
        );
        let border = if ready {
            pal.border_subtle
        } else {
            alpha(pal.state_amber, 130)
        };

        ui_kit::full_card(ui, pal, border, |ui| {
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(i18n::text("launcher.card.title_hero"))
                        .size(12.5)
                        .color(pal.text_muted),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui_kit::secondary_button(
                        ui,
                        pal,
                        Icon::Folders,
                        i18n::text("launcher.title_change"),
                        !self.game_running,
                    )
                    .clicked()
                        && let Some(picked) = actions::pick_folder(self.cfg.game_dir.as_deref())
                    {
                        self.set_game_dir(picked, ctx);
                    }
                });
            });

            ui.add_space(6.0);

            match &self.game_status {
                GameDirStatus::ReadyManifest {
                    title_name,
                    title_id,
                    ..
                } => {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(
                            RichText::new(title_name)
                                .size(20.0)
                                .strong()
                                .color(pal.text_primary),
                        );
                        ui.add_space(6.0);
                        ui_kit::status_pill(ui, pal, pal.state_mint, &format!("ID {title_id}"));
                    });
                    if let Some(dir) = &self.cfg.game_dir {
                        ui.add_space(4.0);
                        ui.label(
                            RichText::new(dir.display().to_string())
                                .size(12.0)
                                .color(pal.text_muted),
                        );
                    }
                }
                GameDirStatus::ReadyFallback { exe } => {
                    let name = exe.file_name().and_then(|n| n.to_str()).unwrap_or_default();
                    ui.horizontal_wrapped(|ui| {
                        ui.label(RichText::new(name).size(18.0).strong().color(pal.text_primary));
                        ui.add_space(6.0);
                        ui_kit::status_pill(
                            ui,
                            pal,
                            pal.state_mint,
                            i18n::text("launcher.status.ready"),
                        );
                    });
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new(i18n::format("launcher.game.ready_fallback", &[&name]))
                            .size(12.0)
                            .color(pal.text_muted),
                    );
                }
                GameDirStatus::Unset | GameDirStatus::NoExecutable => {
                    let msg = if matches!(self.game_status, GameDirStatus::NoExecutable) {
                        i18n::text("launcher.game.no_exe")
                    } else {
                        i18n::text("launcher.drop.idle_cta")
                    };
                    let color = if matches!(self.game_status, GameDirStatus::NoExecutable) {
                        pal.state_coral
                    } else {
                        pal.text_secondary
                    };
                    if ui_kit::clickable_drop_zone(
                        ui,
                        pal,
                        "game_dir_drop_zone",
                        Icon::DropFolder,
                        msg,
                        color,
                        !self.game_running,
                    )
                    .clicked()
                        && let Some(picked) = actions::pick_folder(self.cfg.game_dir.as_deref())
                    {
                        self.set_game_dir(picked, ctx);
                    }
                }
            }
        });
    }

    fn draw_health_overview_card(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, pal: &Palette) {
        ui_kit::full_card(ui, pal, pal.border_subtle, |ui| {
            ui.horizontal(|ui| {
                icons::widget(ui, Icon::Chip, 16.0, pal.accent_cyan);
                ui.label(
                    RichText::new(i18n::text("launcher.health.title"))
                        .size(14.5)
                        .strong()
                        .color(pal.text_primary),
                );
            });
            ui.add_space(8.0);

            match &self.gpu {
                Some(gpu) => {
                    ui.label(
                        RichText::new(i18n::format("launcher.gpu.line", &[&gpu.name, &gpu.vram_mb]))
                            .size(13.0)
                            .color(pal.text_secondary),
                    );
                    if gpu.has_multiple_gpus {
                        ui.add_space(2.0);
                        ui.label(
                            RichText::new(i18n::text("launcher.gpu.dual_hint"))
                                .size(12.0)
                                .color(pal.state_amber),
                        );
                    }
                }
                None => {
                    ui.label(
                        RichText::new(i18n::text("launcher.gpu.unknown"))
                            .size(13.0)
                            .color(pal.text_muted),
                    );
                }
            }

            ui.add_space(10.0);

            ui.horizontal_wrapped(|ui| {
                if self.runtime.larp_exe.is_none() {
                    ui_kit::status_pill(
                        ui,
                        pal,
                        pal.state_coral,
                        i18n::text("launcher.larp_exe.missing"),
                    );
                } else {
                    match self.runtime.shader_replace_dir.is_some() {
                        true => ui_kit::status_pill(
                            ui,
                            pal,
                            pal.state_mint,
                            &i18n::format(
                                "launcher.shader_replace.ready",
                                &[&self.runtime.shader_replace_count],
                            ),
                        ),
                        false => ui_kit::status_pill(
                            ui,
                            pal,
                            pal.state_coral,
                            i18n::text("launcher.status.attention"),
                        ),
                    }

                    if self.runtime.d3d12_core_dll.is_some() {
                        ui_kit::status_pill(
                            ui,
                            pal,
                            pal.state_mint,
                            i18n::text("launcher.d3d12.ready"),
                        );
                    } else {
                        ui_kit::status_pill(ui, pal, pal.state_amber, "D3D12 1.620.2");
                    }
                }

                let show_nv = self
                    .gpu
                    .as_ref()
                    .is_none_or(|g| g.vendor == GpuVendor::Nvidia);
                if show_nv {
                    match &self.nv_heap {
                        NvHeapStatus::Checking => {
                            ui_kit::status_pill(
                                ui,
                                pal,
                                pal.text_muted,
                                i18n::text("launcher.nv.checking"),
                            );
                        }
                        NvHeapStatus::Configured(mb) => {
                            ui_kit::status_pill(
                                ui,
                                pal,
                                pal.state_mint,
                                &i18n::format("launcher.nv.ok", &[mb]),
                            );
                        }
                        NvHeapStatus::Default512 => {
                            ui_kit::status_pill(
                                ui,
                                pal,
                                pal.state_amber,
                                i18n::text("launcher.nv.status_default"),
                            );
                        }
                        NvHeapStatus::NotNvidia => {
                            ui_kit::status_pill(
                                ui,
                                pal,
                                pal.text_muted,
                                i18n::text("launcher.nv.not_nvidia"),
                            );
                        }
                        NvHeapStatus::Unknown(_) => {}
                    }
                }

                if self.dlss_status.resolved_path().is_some() {
                    ui_kit::status_pill(ui, pal, pal.accent_cyan, "DLSS");
                }
                if self.fsr_status.resolved_path().is_some() {
                    ui_kit::status_pill(ui, pal, pal.accent_cyan, "FSR");
                }
            });

            if self.runtime.larp_exe.is_some() && self.runtime.shader_replace_dir.is_none() {
                ui.add_space(10.0);
                ui_kit::full_inset(ui, pal, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        icons::widget(ui, Icon::AlertTriangle, 16.0, pal.state_coral);
                        ui.label(
                            RichText::new(i18n::text("launcher.shader_replace.missing"))
                                .size(12.5)
                                .color(pal.state_coral),
                        );
                    });
                });
            }

            if self.runtime.larp_exe.is_some() && self.runtime.d3d12_core_dll.is_none() {
                ui.add_space(10.0);
                self.draw_inline_d3d12_fix(ui, ctx, pal);
            }

            let show_nv_controls = self.runtime.larp_exe.is_some()
                && !matches!(self.nv_heap, NvHeapStatus::NotNvidia)
                && self
                    .gpu
                    .as_ref()
                    .is_none_or(|g| g.vendor == GpuVendor::Nvidia);
            if show_nv_controls {
                ui.add_space(10.0);
                self.draw_nv_heap_panel(ui, ctx, pal);
            }
        });
    }

    fn draw_nv_heap_panel(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, pal: &Palette) {
        let rec_mb = detect::recommend_profile(self.gpu.as_ref()).nv_heap_mb;
        let is_default = matches!(self.nv_heap, NvHeapStatus::Default512);
        let active_mb = match self.nv_heap {
            NvHeapStatus::Configured(mb) => Some(mb),
            _ => None,
        };

        ui_kit::full_inset(ui, pal, |ui| {
            ui.horizontal_wrapped(|ui| {
                icons::widget(
                    ui,
                    if is_default {
                        Icon::AlertTriangle
                    } else {
                        Icon::ShieldCheck
                    },
                    16.0,
                    if is_default {
                        pal.state_amber
                    } else {
                        pal.accent_cyan
                    },
                );
                ui.label(
                    RichText::new(i18n::text("launcher.nv.section_title"))
                        .size(13.0)
                        .strong()
                        .color(pal.text_primary),
                );
                match &self.nv_heap {
                    NvHeapStatus::Configured(mb) => {
                        ui_kit::status_pill(
                            ui,
                            pal,
                            pal.state_mint,
                            &i18n::format("launcher.nv.status_set", &[mb]),
                        );
                    }
                    NvHeapStatus::Default512 => {
                        ui_kit::status_pill(
                            ui,
                            pal,
                            pal.state_amber,
                            i18n::text("launcher.nv.status_default"),
                        );
                    }
                    NvHeapStatus::Checking => {
                        ui_kit::status_pill(
                            ui,
                            pal,
                            pal.text_muted,
                            i18n::text("launcher.nv.checking"),
                        );
                    }
                    NvHeapStatus::NotNvidia | NvHeapStatus::Unknown(_) => {}
                }
            });

            if is_default {
                ui.add_space(4.0);
                ui.label(
                    RichText::new(i18n::format("launcher.nv.warn_default", &[&rec_mb]))
                        .size(12.0)
                        .color(pal.state_amber),
                );
            }

            ui.add_space(8.0);
            ui.horizontal_wrapped(|ui| {
                for mb in [1024u32, 2048u32] {
                    let text = i18n::format("launcher.nv.apply_mb", &[&mb]);
                    let is_current = active_mb == Some(mb);
                    let highlight = if is_current {
                        Some(pal.accent_cyan)
                    } else if is_default && rec_mb == mb {
                        Some(pal.state_amber)
                    } else {
                        None
                    };
                    let clicked = match highlight {
                        Some(color) => ui_kit::action_button(
                            ui,
                            pal,
                            Icon::ShieldCheck,
                            &text,
                            color,
                            !self.nv_busy && !is_current,
                        )
                        .clicked(),
                        None => ui_kit::secondary_button(
                            ui,
                            pal,
                            Icon::ShieldCheck,
                            &text,
                            !self.nv_busy,
                        )
                        .clicked(),
                    };
                    if clicked {
                        self.trigger_nv_action(ctx, NvProfileAction::SetMb(mb));
                    }
                }

                if ui_kit::secondary_button(
                    ui,
                    pal,
                    Icon::Close,
                    i18n::text("launcher.nv.remove_btn"),
                    !self.nv_busy && active_mb.is_some(),
                )
                .clicked()
                {
                    self.trigger_nv_action(ctx, NvProfileAction::Remove);
                }
            });
        });
    }

    fn draw_inline_d3d12_fix(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, pal: &Palette) {
        ui_kit::full_inset(ui, pal, |ui| {
            if let Some(prog) = self.d3d12_progress {
                let text = format_download_label("launcher.d3d12.downloading", prog);
                ui_kit::progress_bar(ui, pal, prog.downloaded_bytes, prog.total_bytes, &text);
            } else {
                ui.horizontal_wrapped(|ui| {
                    icons::widget(ui, Icon::AlertTriangle, 16.0, pal.state_amber);
                    ui.label(
                        RichText::new(i18n::text("launcher.d3d12.missing"))
                            .size(12.5)
                            .color(pal.state_amber),
                    );
                });
                ui.add_space(6.0);
                if ui_kit::action_button(
                    ui,
                    pal,
                    Icon::Download,
                    i18n::text("launcher.d3d12.download_btn"),
                    pal.accent_cyan,
                    true,
                )
                .clicked()
                {
                    self.trigger_sdk_install(ctx, SdkKind::D3d12);
                }
            }
        });
    }

    fn draw_console_presets_card(&mut self, ui: &mut egui::Ui, pal: &Palette) {
        ui_kit::full_card(ui, pal, pal.border_subtle, |ui| {
            ui.label(
                RichText::new(i18n::text("launcher.card.presets_title"))
                    .size(14.5)
                    .strong()
                    .color(pal.text_primary),
            );
            ui.add_space(10.0);

            let rec = detect::recommend_profile(self.gpu.as_ref());
            let rec_console_name = match rec.console {
                ConsoleSelection::SeriesX | ConsoleSelection::Auto => "Xbox Series X",
                ConsoleSelection::SeriesS => "Xbox Series S",
            };
            let rec_budget_label = match rec.stream_budget {
                BudgetSelection::Mb(mb) => i18n::format("launcher.budget.mb", &[&mb]),
                BudgetSelection::Default | BudgetSelection::Auto => {
                    i18n::text("launcher.budget.default").to_owned()
                }
            };

            ui.label(
                RichText::new(i18n::text("launcher.card.console"))
                    .size(12.5)
                    .color(pal.text_muted),
            );
            ui.add_space(6.0);

            let prev_console = self.cfg.console_mode;
            let avail = ui.available_width();
            let card_w = ((avail - SPACE_SM * 2.0) / 3.0).max(160.0);

            ui.horizontal(|ui| {
                let auto_title = i18n::format("launcher.console.auto", &[&rec_console_name]);
                if ui_kit::console_preset_card(
                    ui,
                    pal,
                    "preset_auto",
                    card_w,
                    &auto_title,
                    i18n::text("launcher.card.preset_desc_auto"),
                    None,
                    self.cfg.console_mode == ConsoleSelection::Auto,
                ) {
                    self.cfg.console_mode = ConsoleSelection::Auto;
                }
                if ui_kit::console_preset_card(
                    ui,
                    pal,
                    "preset_x",
                    card_w,
                    "Xbox Series X",
                    i18n::text("launcher.card.preset_desc_x"),
                    (rec.console == ConsoleSelection::SeriesX).then_some(rec_console_name),
                    self.cfg.console_mode == ConsoleSelection::SeriesX,
                ) {
                    self.cfg.console_mode = ConsoleSelection::SeriesX;
                }
                if ui_kit::console_preset_card(
                    ui,
                    pal,
                    "preset_s",
                    card_w,
                    "Xbox Series S",
                    i18n::text("launcher.card.preset_desc_s"),
                    (rec.console == ConsoleSelection::SeriesS).then_some(rec_console_name),
                    self.cfg.console_mode == ConsoleSelection::SeriesS,
                ) {
                    self.cfg.console_mode = ConsoleSelection::SeriesS;
                }
            });

            if self.cfg.console_mode != prev_console {
                self.save_config();
            }

            ui.add_space(SPACE_MD);
            ui.label(
                RichText::new(i18n::text("launcher.budget.label"))
                    .size(12.5)
                    .color(pal.text_muted),
            );
            ui.add_space(6.0);

            let auto_budget_text = i18n::format("launcher.budget.auto", &[&rec_budget_label]);
            let mb3000 = i18n::format("launcher.budget.mb", &[&3000u64]);
            let mb2500 = i18n::format("launcher.budget.mb", &[&2500u64]);
            let mb1500 = i18n::format("launcher.budget.mb", &[&1500u64]);
            let budget_items = [
                (BudgetSelection::Auto, auto_budget_text.as_str()),
                (BudgetSelection::Default, i18n::text("launcher.budget.default")),
                (BudgetSelection::Mb(3000), mb3000.as_str()),
                (BudgetSelection::Mb(2500), mb2500.as_str()),
                (BudgetSelection::Mb(1500), mb1500.as_str()),
            ];
            if ui_kit::segmented_control(
                ui,
                pal,
                "budget_seg",
                &mut self.cfg.stream_budget,
                &budget_items,
            ) {
                self.save_config();
            }

            ui.add_space(SPACE_SM);
            ui.label(
                RichText::new(i18n::text("launcher.launch.hint_first_compile"))
                    .size(12.0)
                    .color(pal.text_muted),
            );
        });
    }

    fn draw_launch_dock(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, pal: &Palette) {
        let blocker = self.launch_blocker();
        ui.vertical(|ui| {
            if let Some(reason) = &blocker {
                ui.horizontal_wrapped(|ui| {
                    icons::widget(ui, Icon::AlertTriangle, 14.0, pal.state_amber);
                    ui.label(
                        RichText::new(i18n::format("launcher.launch.blocked", &[reason]))
                            .size(12.0)
                            .color(pal.state_amber),
                    );
                });
                ui.add_space(6.0);
            }

            ui.horizontal(|ui| {
                let prev_close = self.cfg.close_on_launch;
                if ui_kit::toggle_switch(
                    ui,
                    pal,
                    "close_on_launch",
                    &mut self.cfg.close_on_launch,
                    i18n::text("launcher.close_on_launch"),
                ) && self.cfg.close_on_launch != prev_close
                {
                    self.save_config();
                }

                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let can_launch = !self.game_running && blocker.is_none();
                    let label = if self.game_running {
                        i18n::text("launcher.launch.running")
                    } else {
                        i18n::text("launcher.launch.btn")
                    };
                    if ui_kit::gradient_cta_button(ui, pal, label, can_launch, self.game_running)
                        .clicked()
                    {
                        self.trigger_launch(ctx);
                    }
                });
            });
        });
    }

    fn draw_components_page(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, pal: &Palette) {
        ui_kit::full_card(ui, pal, pal.border_subtle, |ui| {
            ui.label(
                RichText::new(i18n::text("launcher.paths.title"))
                    .size(15.0)
                    .strong()
                    .color(pal.text_primary),
            );
            ui.add_space(SPACE_MD);

            let game_display = self
                .cfg
                .game_dir
                .as_ref()
                .map(|p| p.display().to_string())
                .unwrap_or_default();
            if let Some(picked) = self.draw_folder_row(
                ui,
                pal,
                i18n::text("launcher.game.label"),
                &game_display,
                false,
            ) && let Some(dir) = picked
            {
                self.set_game_dir(dir, ctx);
            }

            ui.add_space(SPACE_SM);

            let data_display = self
                .cfg
                .effective_data_dir()
                .map(|p| p.display().to_string())
                .unwrap_or_default();
            if let Some(picked) = self.draw_folder_row(
                ui,
                pal,
                i18n::text("launcher.data.label"),
                &data_display,
                self.cfg.data_dir.is_some(),
            ) {
                self.cfg.data_dir = picked;
                self.save_config();
                self.refresh_paths(ctx);
            }

            ui.add_space(SPACE_SM);

            let cache_display = self
                .cfg
                .effective_cache_dir()
                .map(|p| p.display().to_string())
                .unwrap_or_default();
            if let Some(picked) = self.draw_folder_row(
                ui,
                pal,
                i18n::text("launcher.cache.label"),
                &cache_display,
                self.cfg.cache_dir.is_some(),
            ) {
                self.cfg.cache_dir = picked;
                self.save_config();
                self.refresh_paths(ctx);
            }

            ui.add_space(SPACE_SM);
            ui.horizontal(|ui| {
                let usage_line = match self.cache_usage {
                    Some(usage) if usage.pipelines_bytes > 0 => i18n::format(
                        "launcher.cache.bytes_with_pipelines",
                        &[
                            &actions::format_bytes(usage.clearable_bytes),
                            &actions::format_bytes(usage.pipelines_bytes),
                        ],
                    ),
                    Some(usage) => i18n::format(
                        "launcher.cache.bytes",
                        &[&actions::format_bytes(usage.clearable_bytes)],
                    ),
                    None => i18n::format("launcher.cache.bytes", &[&"..."]),
                };
                ui.label(
                    RichText::new(usage_line)
                        .size(12.5)
                        .color(pal.text_muted),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let can_clear = !self.game_running && self.cfg.effective_cache_dir().is_some();
                    if ui_kit::action_button(
                        ui,
                        pal,
                        Icon::Trash,
                        i18n::text("launcher.cache.clear_btn"),
                        pal.danger_fill,
                        can_clear,
                    )
                    .clicked()
                    {
                        self.show_clear_cache_modal = true;
                    }
                });
            });
        });

        ui.add_space(SPACE_LG);

        ui_kit::full_card(ui, pal, pal.border_subtle, |ui| {
            ui.label(
                RichText::new(i18n::text("launcher.sdk.title"))
                    .size(15.0)
                    .strong()
                    .color(pal.text_primary),
            );
            ui.label(
                RichText::new(i18n::text("launcher.sdk.subtitle"))
                    .size(12.0)
                    .color(pal.text_muted),
            );
            ui.add_space(SPACE_MD);

            self.draw_d3d12_sdk_row(ui, ctx, pal);
            ui.add_space(SPACE_SM);

            self.draw_upscaler_sdk_row(
                ui,
                ctx,
                pal,
                SdkKind::Dlss,
                i18n::text("launcher.dlss.title"),
                i18n::text("launcher.dlss.source_tag"),
                &self.dlss_status.clone(),
                self.cfg.dlss_dir.is_some(),
                self.dlss_progress,
            );
            ui.add_space(SPACE_SM);

            self.draw_upscaler_sdk_row(
                ui,
                ctx,
                pal,
                SdkKind::Fsr,
                i18n::text("launcher.fsr.title"),
                i18n::text("launcher.fsr.source_tag"),
                &self.fsr_status.clone(),
                self.cfg.fsr_dir.is_some(),
                self.fsr_progress,
            );
        });
    }

    fn draw_folder_row(
        &mut self,
        ui: &mut egui::Ui,
        pal: &Palette,
        label: &str,
        display: &str,
        can_reset: bool,
    ) -> Option<Option<PathBuf>> {
        let mut changed = None;
        ui_kit::full_inset(ui, pal, |ui| {
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(label)
                        .size(13.0)
                        .strong()
                        .color(pal.text_primary),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if can_reset
                        && ui_kit::secondary_button(
                            ui,
                            pal,
                            Icon::Close,
                            i18n::text("launcher.clear_field"),
                            true,
                        )
                        .clicked()
                    {
                        changed = Some(None);
                    }
                    if ui_kit::secondary_button(
                        ui,
                        pal,
                        Icon::Folders,
                        i18n::text("launcher.browse"),
                        true,
                    )
                    .clicked()
                    {
                        let initial = (!display.is_empty()).then(|| PathBuf::from(display));
                        if let Some(picked) = actions::pick_folder(initial.as_deref()) {
                            changed = Some(Some(picked));
                        }
                    }
                    if !display.is_empty()
                        && ui_kit::secondary_button(
                            ui,
                            pal,
                            Icon::ExternalLink,
                            i18n::text("launcher.action.open_folder"),
                            true,
                        )
                        .clicked()
                        && let Err(e) = actions::open_folder(&PathBuf::from(display))
                    {
                        self.push_toast(false, format!("{e:#}"));
                    }
                });
            });
            ui.add_space(6.0);
            if display.is_empty() {
                ui_kit::readonly_path_box(ui, pal, i18n::text("launcher.path.unset"), true);
            } else {
                ui_kit::readonly_path_box(ui, pal, display, false);
            }
        });
        changed
    }

    fn draw_d3d12_sdk_row(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, pal: &Palette) {
        ui_kit::full_inset(ui, pal, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new(i18n::text("launcher.d3d12.title"))
                        .size(13.5)
                        .strong()
                        .color(pal.text_primary),
                );
                if self.runtime.d3d12_core_dll.is_some() {
                    ui_kit::status_pill(
                        ui,
                        pal,
                        pal.state_mint,
                        i18n::text("launcher.status.ready"),
                    );
                } else {
                    ui_kit::status_pill(
                        ui,
                        pal,
                        pal.state_amber,
                        i18n::text("launcher.status.not_installed"),
                    );
                }
            });
            ui.add_space(2.0);
            ui.label(
                RichText::new(i18n::text("launcher.d3d12.source_tag"))
                    .size(11.5)
                    .color(pal.text_muted),
            );
            ui.add_space(8.0);
            if let Some(prog) = self.d3d12_progress {
                let text = format_download_label("launcher.d3d12.downloading", prog);
                ui_kit::progress_bar(ui, pal, prog.downloaded_bytes, prog.total_bytes, &text);
            } else if ui_kit::action_button(
                ui,
                pal,
                Icon::Download,
                i18n::text("launcher.d3d12.download_btn"),
                pal.accent_cyan,
                self.runtime.larp_exe.is_some(),
            )
            .clicked()
            {
                self.trigger_sdk_install(ctx, SdkKind::D3d12);
            }
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_upscaler_sdk_row(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        pal: &Palette,
        kind: SdkKind,
        title: &str,
        source_tag: &str,
        status: &OptionalSdkStatus,
        has_explicit: bool,
        progress: Option<DownloadProgress>,
    ) {
        let prefix = match kind {
            SdkKind::Dlss => "launcher.dlss",
            SdkKind::Fsr => "launcher.fsr",
            SdkKind::D3d12 => "launcher.d3d12",
        };
        let (pill_color, pill_text, detail_text) = match status {
            OptionalSdkStatus::Ready(p) | OptionalSdkStatus::AutoDetected(p) => (
                pal.state_mint,
                i18n::text("launcher.status.ready"),
                Some(p.display().to_string()),
            ),
            OptionalSdkStatus::Invalid => (
                pal.state_coral,
                i18n::text("launcher.status.attention"),
                Some(i18n::text(&format!("{prefix}.status_invalid")).to_owned()),
            ),
            OptionalSdkStatus::Unconfigured => (
                pal.text_muted,
                i18n::text("launcher.status.not_installed"),
                None,
            ),
        };

        ui_kit::full_inset(ui, pal, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new(title)
                        .size(13.5)
                        .strong()
                        .color(pal.text_primary),
                );
                ui_kit::status_pill(ui, pal, pill_color, pill_text);
            });
            ui.add_space(2.0);
            ui.label(RichText::new(source_tag).size(11.5).color(pal.text_muted));
            if let Some(detail) = &detail_text {
                ui.add_space(2.0);
                ui.label(
                    RichText::new(detail)
                        .size(11.5)
                        .color(if matches!(status, OptionalSdkStatus::Invalid) {
                            pal.state_coral
                        } else {
                            pal.text_secondary
                        }),
                );
            }

            ui.add_space(8.0);
            if let Some(prog) = progress {
                let label = format_download_label(&format!("{prefix}.downloading"), prog);
                ui_kit::progress_bar(ui, pal, prog.downloaded_bytes, prog.total_bytes, &label);
            } else {
                ui.horizontal_wrapped(|ui| {
                    let btn_color = if kind == SdkKind::Dlss {
                        pal.accent_cyan
                    } else {
                        pal.accent_pink
                    };
                    if ui_kit::action_button(
                        ui,
                        pal,
                        Icon::Download,
                        i18n::text(&format!("{prefix}.download_btn")),
                        btn_color,
                        true,
                    )
                    .clicked()
                    {
                        self.trigger_sdk_install(ctx, kind);
                    }

                    if ui_kit::secondary_button(
                        ui,
                        pal,
                        Icon::Folders,
                        i18n::text(&format!("{prefix}.manual_btn")),
                        true,
                    )
                    .clicked()
                    {
                        let initial = status.resolved_path();
                        if let Some(picked) = actions::pick_folder(initial) {
                            match kind {
                                SdkKind::Dlss => self.cfg.dlss_dir = Some(picked),
                                SdkKind::Fsr => self.cfg.fsr_dir = Some(picked),
                                SdkKind::D3d12 => {}
                            }
                            self.save_config();
                            self.refresh_paths(ctx);
                        }
                    }

                    if has_explicit
                        && ui_kit::secondary_button(
                            ui,
                            pal,
                            Icon::Close,
                            i18n::text("launcher.clear_field"),
                            true,
                        )
                        .clicked()
                    {
                        match kind {
                            SdkKind::Dlss => self.cfg.dlss_dir = None,
                            SdkKind::Fsr => self.cfg.fsr_dir = None,
                            SdkKind::D3d12 => {}
                        }
                        self.save_config();
                        self.refresh_paths(ctx);
                    }
                });
            }
        });
    }

    fn draw_options_page(&mut self, ui: &mut egui::Ui, pal: &Palette) {
        let active_count = self.cfg.env_overrides.len();
        ui_kit::full_card(ui, pal, pal.border_subtle, |ui| {
            ui.horizontal_wrapped(|ui| {
                icons::widget(ui, Icon::Sliders, 16.0, pal.accent_cyan);
                ui.label(
                    RichText::new(i18n::text("launcher.opt.title"))
                        .size(15.0)
                        .strong()
                        .color(pal.text_primary),
                );
                if active_count > 0 {
                    let count_text = i18n::format("launcher.opt.active_count", &[&active_count]);
                    ui_kit::status_pill(ui, pal, pal.accent_cyan, &count_text);
                } else {
                    ui_kit::status_pill(
                        ui,
                        pal,
                        pal.text_muted,
                        i18n::text("launcher.opt.all_default"),
                    );
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui_kit::secondary_button(
                        ui,
                        pal,
                        Icon::Close,
                        i18n::text("launcher.opt.reset_all"),
                        !self.game_running && active_count > 0,
                    )
                    .clicked()
                    {
                        self.cfg.env_overrides.clear();
                        self.save_config();
                        self.push_toast(true, i18n::text("launcher.opt.reset_done").to_owned());
                    }
                });
            });
            ui.add_space(4.0);
            ui.label(
                RichText::new(i18n::text("launcher.opt.subtitle"))
                    .size(12.5)
                    .color(pal.text_secondary),
            );
            ui.add_space(SPACE_SM);

            ui.horizontal_wrapped(|ui| {
                let mut draw_filter = |cat: Option<OptionCategory>, label: &str| {
                    let selected = self.opt_category == cat;
                    let fill = if selected {
                        alpha(pal.accent_cyan, if pal.is_dark { 36 } else { 24 })
                    } else {
                        pal.bg_input
                    };
                    let stroke = if selected {
                        pal.accent_cyan
                    } else {
                        pal.border_subtle
                    };
                    let fg = if selected {
                        pal.text_primary
                    } else {
                        pal.text_secondary
                    };
                    let btn = egui::Button::new(RichText::new(label).size(12.0).color(fg))
                        .fill(fill)
                        .stroke(Stroke::new(1.0_f32, stroke))
                        .corner_radius(CornerRadius::same(12));
                    if ui.add(btn).clicked() {
                        self.opt_category = cat;
                    }
                };
                draw_filter(None, i18n::text("launcher.opt.cat.all"));
                for &cat in OptionCategory::ALL {
                    draw_filter(Some(cat), i18n::text(cat.i18n_key()));
                }
            });

            ui.add_space(SPACE_SM);
            ui.horizontal(|ui| {
                let edit = egui::TextEdit::singleline(&mut self.opt_search)
                    .hint_text(i18n::text("launcher.opt.search_hint"))
                    .desired_width((ui.available_width() - 96.0).max(180.0));
                ui.add(edit);
                if !self.opt_search.is_empty()
                    && ui_kit::secondary_button(
                        ui,
                        pal,
                        Icon::Close,
                        i18n::text("launcher.clear_field"),
                        true,
                    )
                    .clicked()
                {
                    self.opt_search.clear();
                }
            });
        });

        let query = self.opt_search.trim().to_ascii_lowercase();
        let mut any_rendered = false;

        for &cat in OptionCategory::ALL {
            if self.opt_category.is_some_and(|selected| selected != cat) {
                continue;
            }
            let matching: Vec<&OptionSpec> = options::OPTIONS
                .iter()
                .filter(|opt| opt.category == cat && option_matches(opt, &query))
                .collect();
            if matching.is_empty() {
                continue;
            }
            any_rendered = true;
            ui.add_space(SPACE_MD);
            ui_kit::full_card(ui, pal, pal.border_subtle, |ui| {
                ui.label(
                    RichText::new(i18n::text(cat.i18n_key()))
                        .size(14.5)
                        .strong()
                        .color(pal.text_primary),
                );
                ui.add_space(SPACE_SM);

                for (idx, opt) in matching.iter().enumerate() {
                    if idx > 0 {
                        ui.add_space(6.0);
                        ui.separator();
                        ui.add_space(6.0);
                    }
                    self.draw_option_row(ui, pal, opt);
                }
            });
        }

        let show_custom = self.opt_category.is_none()
            || query.is_empty()
            || self
                .cfg
                .env_overrides
                .iter()
                .any(|(k, v)| {
                    !options::is_known_option(k)
                        && (k.to_ascii_lowercase().contains(&query)
                            || v.to_ascii_lowercase().contains(&query))
                });
        if show_custom && self.opt_category.is_none() {
            any_rendered = true;
            ui.add_space(SPACE_MD);
            self.draw_custom_env_card(ui, pal);
        }

        if !any_rendered {
            ui.add_space(SPACE_MD);
            ui_kit::full_card(ui, pal, pal.border_subtle, |ui| {
                ui.label(
                    RichText::new(i18n::text("launcher.opt.no_matches"))
                        .size(13.0)
                        .color(pal.text_muted),
                );
            });
        }
    }

    fn draw_option_row(&mut self, ui: &mut egui::Ui, pal: &Palette, opt: &OptionSpec) {
        let current = self
            .cfg
            .env_overrides
            .get(opt.env_key)
            .cloned()
            .unwrap_or_default();
        let is_overridden = !current.is_empty();

        ui.horizontal_wrapped(|ui| {
            ui.label(
                RichText::new(i18n::text(opt.label_key))
                    .size(13.5)
                    .strong()
                    .color(pal.text_primary),
            );
            let pill_color = if is_overridden {
                pal.accent_cyan
            } else {
                pal.text_muted
            };
            egui::Frame::new()
                .fill(alpha(pill_color, if pal.is_dark { 24 } else { 16 }))
                .stroke(Stroke::new(1.0_f32, alpha(pill_color, 95)))
                .corner_radius(CornerRadius::same(6))
                .inner_margin(egui::Margin::symmetric(6, 2))
                .show(ui, |ui| {
                    ui.label(
                        RichText::new(opt.env_key)
                            .monospace()
                            .size(11.0)
                            .color(pill_color),
                    );
                });

            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if self.game_running {
                    ui.disable();
                }
                match opt.control {
                    OptionControl::Choice(items) => {
                        let selected_label = items
                            .iter()
                            .find(|item| item.value == current)
                            .map(|item| item.label.resolve().to_owned())
                            .unwrap_or_else(|| current.clone());
                        let mut next_value = current.clone();
                        egui::ComboBox::from_id_salt(("opt_combo", opt.env_key))
                            .selected_text(selected_label)
                            .width(190.0)
                            .show_ui(ui, |ui| {
                                for item in items {
                                    ui.selectable_value(
                                        &mut next_value,
                                        item.value.to_owned(),
                                        item.label.resolve(),
                                    );
                                }
                            });
                        if next_value != current {
                            self.set_env_override(opt.env_key, &next_value);
                        }
                    }
                    OptionControl::Text { placeholder } => {
                        if is_overridden
                            && ui_kit::secondary_button(
                                ui,
                                pal,
                                Icon::Close,
                                i18n::text("launcher.clear_field"),
                                !self.game_running,
                            )
                            .clicked()
                        {
                            self.set_env_override(opt.env_key, "");
                        } else {
                            let mut buf = current.clone();
                            let resp = ui.add(
                                egui::TextEdit::singleline(&mut buf)
                                    .hint_text(placeholder)
                                    .desired_width(130.0),
                            );
                            if resp.changed() {
                                self.set_env_override(opt.env_key, &buf);
                            }
                        }
                    }
                    OptionControl::Folder => {
                        if is_overridden
                            && ui_kit::secondary_button(
                                ui,
                                pal,
                                Icon::Close,
                                i18n::text("launcher.clear_field"),
                                !self.game_running,
                            )
                            .clicked()
                        {
                            self.set_env_override(opt.env_key, "");
                        }
                        if ui_kit::secondary_button(
                            ui,
                            pal,
                            Icon::Folders,
                            i18n::text("launcher.browse"),
                            !self.game_running,
                        )
                        .clicked()
                        {
                            let initial = is_overridden.then(|| PathBuf::from(&current));
                            if let Some(picked) = actions::pick_folder(initial.as_deref()) {
                                self.set_env_override(opt.env_key, &picked.display().to_string());
                            }
                        }
                        let mut buf = current.clone();
                        let resp = ui.add(
                            egui::TextEdit::singleline(&mut buf)
                                .hint_text(i18n::text("launcher.path.unset"))
                                .desired_width(200.0),
                        );
                        if resp.changed() {
                            self.set_env_override(opt.env_key, &buf);
                        }
                    }
                }
            });
        });

        ui.add_space(4.0);
        ui.add(
            egui::Label::new(
                RichText::new(i18n::text(opt.desc_key))
                    .size(12.0)
                    .color(pal.text_secondary),
            )
            .wrap(),
        );
    }

    fn draw_custom_env_card(&mut self, ui: &mut egui::Ui, pal: &Palette) {
        ui_kit::full_card(ui, pal, pal.border_subtle, |ui| {
            ui.label(
                RichText::new(i18n::text("launcher.opt.custom.title"))
                    .size(14.5)
                    .strong()
                    .color(pal.text_primary),
            );
            ui.add_space(4.0);
            ui.add(
                egui::Label::new(
                    RichText::new(i18n::text("launcher.opt.custom.desc"))
                        .size(12.0)
                        .color(pal.text_secondary),
                )
                .wrap(),
            );
            ui.add_space(SPACE_SM);

            let custom_entries: Vec<(String, String)> = self
                .cfg
                .env_overrides
                .iter()
                .filter(|(k, _)| !options::is_known_option(k))
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect();

            for (k, v) in custom_entries {
                ui_kit::full_inset(ui, pal, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(format!("{k} = {v}"))
                                .monospace()
                                .size(12.5)
                                .color(pal.text_primary),
                        );
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui_kit::secondary_button(
                                ui,
                                pal,
                                Icon::Close,
                                i18n::text("launcher.clear_field"),
                                !self.game_running,
                            )
                            .clicked()
                            {
                                self.set_env_override(&k, "");
                            }
                        });
                    });
                });
                ui.add_space(4.0);
            }

            ui.horizontal_wrapped(|ui| {
                if self.game_running {
                    ui.disable();
                }
                ui.add(
                    egui::TextEdit::singleline(&mut self.custom_env_key)
                        .hint_text(i18n::text("launcher.opt.custom.key_hint"))
                        .desired_width(180.0),
                );
                ui.add(
                    egui::TextEdit::singleline(&mut self.custom_env_val)
                        .hint_text(i18n::text("launcher.opt.custom.val_hint"))
                        .desired_width(180.0),
                );
                if ui_kit::action_button(
                    ui,
                    pal,
                    Icon::Sliders,
                    i18n::text("launcher.opt.custom.add_btn"),
                    pal.accent_cyan,
                    !self.game_running,
                )
                .clicked()
                {
                    let key = self.custom_env_key.trim().to_ascii_uppercase();
                    let val = self.custom_env_val.trim().to_owned();
                    match (options::validate_env_key(&key), val.is_empty()) {
                        (Ok(()), false) => {
                            self.cfg.env_overrides.insert(key.clone(), val.clone());
                            self.custom_env_key.clear();
                            self.custom_env_val.clear();
                            self.save_config();
                            self.push_toast(
                                true,
                                i18n::format("launcher.opt.custom.added", &[&key, &val]),
                            );
                        }
                        (Err(EnvKeyReject::F10Managed), _) => {
                            self.push_toast(
                                false,
                                i18n::format("launcher.opt.custom.f10_managed", &[&key]),
                            );
                        }
                        (Err(EnvKeyReject::LauncherManaged), _) => {
                            self.push_toast(
                                false,
                                i18n::format("launcher.opt.custom.launcher_managed", &[&key]),
                            );
                        }
                        (Ok(()), true) | (Err(EnvKeyReject::InvalidFormat), _) => {
                            self.push_toast(
                                false,
                                i18n::text("launcher.opt.custom.invalid_key").to_owned(),
                            );
                        }
                    }
                }
            });
        });
    }

    fn set_env_override(&mut self, key: &str, value: &str) {
        let trimmed = value.trim();
        if trimmed.is_empty() {
            self.cfg.env_overrides.remove(key);
        } else {
            self.cfg
                .env_overrides
                .insert(key.to_owned(), trimmed.to_owned());
        }
        self.save_config();
    }

    fn draw_diagnostics_page(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, pal: &Palette) {
        ui_kit::full_card(ui, pal, pal.border_subtle, |ui| {
            ui.label(
                RichText::new(i18n::text("launcher.diag.last_status"))
                    .size(15.0)
                    .strong()
                    .color(pal.text_primary),
            );
            ui.add_space(SPACE_MD);

            match self.last_exit_code {
                None => {
                    ui_kit::full_inset(ui, pal, |ui| {
                        ui.label(
                            RichText::new(i18n::text("launcher.diag.no_run")).color(pal.text_muted),
                        );
                    });
                }
                Some(code) => {
                    let diag = actions::classify_exit_code(code);
                    let accent = if diag == ExitDiagnosis::Clean {
                        pal.state_mint
                    } else {
                        pal.state_coral
                    };
                    let msg = match diag {
                        ExitDiagnosis::Clean => i18n::text("launcher.diag.exit_ok").to_owned(),
                        ExitDiagnosis::DeviceRemoved => {
                            i18n::format("launcher.diag.exit_device_removed", &[&code])
                        }
                        ExitDiagnosis::AccessViolation => {
                            i18n::format("launcher.diag.exit_access_violation", &[&code])
                        }
                        ExitDiagnosis::WaterTarget => {
                            i18n::format("launcher.diag.exit_water_target", &[&code])
                        }
                        ExitDiagnosis::Breakpoint => {
                            i18n::format("launcher.diag.exit_breakpoint", &[&code])
                        }
                        ExitDiagnosis::Other => {
                            let hex = actions::format_exit_hex(code);
                            i18n::format("launcher.diag.exit_other", &[&code, &hex])
                        }
                    };

                    ui_kit::full_inset(ui, pal, |ui| {
                        ui.horizontal(|ui| {
                            icons::widget(
                                ui,
                                if diag == ExitDiagnosis::Clean {
                                    Icon::ShieldCheck
                                } else {
                                    Icon::AlertTriangle
                                },
                                18.0,
                                accent,
                            );
                            ui.add_space(4.0);
                            ui.add(
                                egui::Label::new(RichText::new(msg).size(13.0).color(accent))
                                    .selectable(true)
                                    .wrap(),
                            );
                        });

                        if diag == ExitDiagnosis::DeviceRemoved
                            && matches!(self.nv_heap, NvHeapStatus::Default512)
                        {
                            ui.add_space(8.0);
                            if ui_kit::action_button(
                                ui,
                                pal,
                                Icon::ShieldCheck,
                                i18n::text("launcher.diag.quick_fix_nv"),
                                pal.state_amber,
                                !self.nv_busy,
                            )
                            .clicked()
                            {
                                let mb = detect::recommend_profile(self.gpu.as_ref()).nv_heap_mb;
                                self.trigger_nv_action(ctx, NvProfileAction::SetMb(mb));
                            }
                        } else if diag == ExitDiagnosis::AccessViolation {
                            ui.add_space(8.0);
                            if ui_kit::action_button(
                                ui,
                                pal,
                                Icon::Trash,
                                i18n::text("launcher.diag.quick_fix_cache"),
                                pal.state_amber,
                                !self.game_running,
                            )
                            .clicked()
                            {
                                self.show_clear_cache_modal = true;
                            }
                        }
                    });
                }
            }
        });

        ui.add_space(SPACE_LG);

        ui_kit::full_card(ui, pal, pal.border_subtle, |ui| {
            ui.label(
                RichText::new(i18n::text("launcher.diag.tools_title"))
                    .size(15.0)
                    .strong()
                    .color(pal.text_primary),
            );
            ui.add_space(SPACE_MD);

            ui.horizontal_wrapped(|ui| {
                let can_zip = !self.zip_busy && self.runtime.larp_exe.is_some();
                if ui_kit::action_button(
                    ui,
                    pal,
                    Icon::Archive,
                    i18n::text("launcher.diag.zip_btn"),
                    pal.accent_cyan,
                    can_zip,
                )
                .clicked()
                {
                    self.trigger_zip_logs(ctx);
                }

                if ui_kit::secondary_button(
                    ui,
                    pal,
                    Icon::ExternalLink,
                    i18n::text("launcher.diag.open_logs"),
                    true,
                )
                .clicked()
                {
                    let dir = actions::logs_folder_for(
                        self.runtime.larp_exe.as_deref(),
                        &self.launcher_dir,
                    );
                    if let Err(e) = actions::open_folder(&dir) {
                        self.push_toast(false, format!("{e:#}"));
                    }
                }

                if let Some(data_dir) = self.cfg.effective_data_dir()
                    && ui_kit::secondary_button(
                        ui,
                        pal,
                        Icon::ExternalLink,
                        i18n::text("launcher.diag.open_data"),
                        true,
                    )
                    .clicked()
                    && let Err(e) = actions::open_folder(&data_dir)
                {
                    self.push_toast(false, format!("{e:#}"));
                }
            });

            if let Some((ok, msg)) = &self.zip_result {
                ui.add_space(SPACE_MD);
                ui_kit::full_inset(ui, pal, |ui| {
                    ui.add(
                        egui::Label::new(
                            RichText::new(msg)
                                .size(12.5)
                                .color(if *ok { pal.state_mint } else { pal.state_coral }),
                        )
                        .selectable(true)
                        .wrap(),
                    );
                });
            }
        });
    }

    fn draw_clear_cache_modal(&mut self, ctx: &egui::Context, pal: &Palette) {
        let Some(cache_dir) = self.cfg.effective_cache_dir() else {
            self.show_clear_cache_modal = false;
            return;
        };

        let screen = ctx.content_rect();
        let scrim_alpha = if pal.is_dark { 165 } else { 110 };
        egui::Area::new(Id::new("modal_scrim"))
            .order(egui::Order::Middle)
            .fixed_pos(screen.min)
            .show(ctx, |ui| {
                ui.set_min_size(screen.size());
                let resp = ui.allocate_rect(screen, egui::Sense::click());
                ui.painter()
                    .rect_filled(screen, CornerRadius::ZERO, alpha(Color32::BLACK, scrim_alpha));
                if resp.clicked() {
                    self.show_clear_cache_modal = false;
                }
            });

        let dialog_fill = if pal.is_dark {
            pal.bg_card_elevated
        } else {
            pal.bg_card
        };
        egui::Area::new(Id::new("clear_cache_dialog"))
            .order(egui::Order::Foreground)
            .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
            .show(ctx, |ui| {
                ui.set_max_width(460.0);
                egui::Frame::new()
                    .fill(dialog_fill)
                    .stroke(Stroke::new(1.0_f32, pal.border_active))
                    .corner_radius(CornerRadius::same(12))
                    .inner_margin(egui::Margin::same(20))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            icons::widget(ui, Icon::Trash, 18.0, pal.state_coral);
                            ui.label(
                                RichText::new(i18n::text("launcher.cache.confirm_title"))
                                    .size(16.0)
                                    .strong()
                                    .color(pal.text_primary),
                            );
                        });
                        ui.add_space(10.0);
                        ui.label(
                            RichText::new(i18n::format(
                                "launcher.cache.confirm_body",
                                &[&cache_dir.display().to_string()],
                            ))
                            .size(13.0)
                            .color(pal.text_secondary),
                        );
                        ui.add_space(16.0);
                        ui.horizontal(|ui| {
                            if ui_kit::secondary_button(
                                ui,
                                pal,
                                Icon::Close,
                                i18n::text("launcher.cancel"),
                                true,
                            )
                            .clicked()
                            {
                                self.show_clear_cache_modal = false;
                            }
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if ui_kit::action_button(
                                    ui,
                                    pal,
                                    Icon::Trash,
                                    i18n::text("launcher.cache.confirm_btn"),
                                    pal.danger_fill,
                                    true,
                                )
                                .clicked()
                                {
                                    self.show_clear_cache_modal = false;
                                    self.trigger_clear_cache(ctx);
                                }
                            });
                        });
                    });
            });
    }
}

fn option_matches(opt: &OptionSpec, query: &str) -> bool {
    if query.is_empty() {
        return true;
    }
    opt.env_key.to_ascii_lowercase().contains(query)
        || i18n::text(opt.label_key).to_ascii_lowercase().contains(query)
        || i18n::text(opt.desc_key).to_ascii_lowercase().contains(query)
}

fn format_download_label(msg_key: &str, prog: DownloadProgress) -> String {
    let dl = actions::format_bytes(prog.downloaded_bytes);
    let detail = match prog.total_bytes {
        Some(total) if total > 0 => {
            let pct = ((prog.downloaded_bytes.saturating_mul(100)) / total).min(100);
            i18n::format(
                "launcher.progress.detail",
                &[&dl, &actions::format_bytes(total), &pct],
            )
        }
        _ => i18n::format("launcher.progress.indeterminate", &[&dl]),
    };
    i18n::format(msg_key, &[&detail])
}
