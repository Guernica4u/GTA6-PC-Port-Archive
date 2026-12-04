//! The launcher's window, drawn by us (GDI+ for artwork, sharp matte Tactical
//! Slate panels, dropdown popups, and vector shapes; GDI for ClearType text).
//!
//! Designed in the **Tactical Slate** aesthetic matching the in-game F1 & F3
//! overlays: matte obsidian surfaces, architectural `1px` hairlines, sharp
//! `2px` geometry, and disciplined Amber accents — full-bleed
//! waterfront artwork with the embedded ReVIctory emblem on Play, a 4-column
//! hairline telemetry strip + command bar, structured single-column AAA
//! Settings with inline descriptions, and a dedicated Save Profiles manager.

use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};

use victory_core::i18n::{Language, Message, language, set_language, tr};
use victory_core::{message_format, ui_format};
use anyhow::Result;
use windows_sys::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::Graphics::GdiPlus::*;
use windows_sys::Win32::System::Com::{COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx};
use windows_sys::Win32::System::Console::{FreeConsole, GetConsoleProcessList};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Controls::EM_SETCUEBANNER;
use windows_sys::Win32::UI::Controls::Dialogs::{
    GetOpenFileNameW, OFN_FILEMUSTEXIST, OFN_HIDEREADONLY, OFN_NOCHANGEDIR, OPENFILENAMEW,
};
use windows_sys::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_SYSTEM_AWARE, GetDpiForSystem, SetProcessDpiAwarenessContext,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    EnableWindow, ReleaseCapture, SetFocus, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent, VK_ESCAPE, VK_RETURN,
};
use windows_sys::Win32::UI::Shell::{SHCreateMemStream, ShellExecuteW};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use super::agility::{self, PromptChoice};
use super::choices::{
    CAPS, Choices, INPLACE_MODES, OUTPUT_RESOLUTIONS, PROFILES, THREAD_PROFILES, extra, logical_cpus,
    thread_counts, threads_for,
};
use super::pagefile::{self, PagefileHealth, PagefileInfo};
use super::profile_dialog;
use super::{
    BUSY, CANCELLED, CANCELLED_CODE, CacheHealth, Job, Progress, TITLE, cancel, detected_gpus, fmt_num, font_face, home, keep, kept,
    load_save_profiles, message_box, probe_cache, selected_gpu, start, wide,
};
use victory_hle::profiles::{self, ProfileInfo};
use victory_shader::emit::host::{AdapterInfo, GpuVendor};

/// A job is over: its exit code, and what it was.
pub(super) const DONE: u32 = WM_APP + 1;
/// Startup check for Windows 10 D3D12 Agility SDK requirement.
const AGILITY_CHECK: u32 = WM_APP + 2;
/// Background D3D12 Agility SDK download & extraction finished.
const AGILITY_DONE: u32 = WM_APP + 3;
static AGILITY_RESULT: Mutex<Option<Result<PathBuf, String>>> = Mutex::new(None);
const MOUSE_LEAVE: u32 = 0x2a3;
const EXE: i32 = 100;
const EXTRA: i32 = 101;

const WIDTH: i32 = 1152;
const HEIGHT: i32 = 648;
const TOP_H: i32 = 46;
const DOCK_Y: i32 = 572;
const DOCK_H: i32 = HEIGHT - DOCK_Y;

// Embedded waterfront background and ReVIctory emblem.
const BACKGROUND_BYTES: &[u8] = include_bytes!("../../assets/background.jpg");
const LOGO_BYTES: &[u8] = include_bytes!("../../assets/logo.png");

// Tactical Slate palette (matched to the in-game F1 & F3 overlays).
// 0xRRGGBB for GDI text; 0xAARRGGBB for GDI+ fills & hairlines.
const NIGHT_RGB: u32 = 0x0b0c0f;
const STAGE_RGB: u32 = 0x0e1014;
const FIELD_RGB: u32 = 0x101319;
const INK: u32 = 0xeef1f6;
const SUBTEXT: u32 = 0xaeb7c6;
const DIM: u32 = 0x7c8696;
const FAINT: u32 = 0x5c6475;
const INK_DARK: u32 = 0x0b0c0f;

// Disciplined Vice Amber accent & semantic status colors.
const ACCENT: u32 = 0xf0b23a;
const ACCENT_HOT: u32 = 0xf7c35c;
const GOOD: u32 = 0x4bc27b;
const AMBER: u32 = 0xf0b23a;
const CLOSE_HOT: u32 = 0xb8323c;
const DANGER_FG: u32 = 0xe05b66;
const AMD_RED: u32 = 0xe35461;
const NVIDIA_GREEN: u32 = 0x5cc96e;
const INTEL_BLUE: u32 = 0x5ca8f0;

const TOP_BAR_ARGB: u32 = 0xff0b0c0f;
const DOCK_BAR_ARGB: u32 = 0xff0b0c0f;
const STAGE_BG_ARGB: u32 = 0xff0e1014;
const SIDEBAR_BG_ARGB: u32 = 0xff0b0c0f;
const PANEL_BG_ARGB: u32 = 0xff13161d;
const PANEL_HOVER_ARGB: u32 = 0xff191d27;
const INPUT_BG_ARGB: u32 = 0xff101319;
const DROPDOWN_BG_ARGB: u32 = 0xf8101319;
const HAIRLINE_ARGB: u32 = 0xff22252d;
const HAIRLINE_SOFT_ARGB: u32 = 0xff1b1e26;
const BORDER_CRISP_ARGB: u32 = 0xff2e3442;
const BORDER_HOT_ARGB: u32 = 0xff4c5569;

// Profiles list geometry inside Tab::Profiles.
const PROF_LIST_X: i32 = 76;
const PROF_LIST_Y: i32 = 128;
const PROF_LIST_W: i32 = 1000;
const PROF_ROW_H: i32 = 56;
const PROF_ROW_GAP: i32 = 6;
const PROF_VISIBLE_ROWS: usize = 5;

// Dropdown popup layout constants.
const DROP_ITEM_H: i32 = 30;
const DROP_MAX_VISIBLE: usize = 8;
const DROP_PAD: i32 = 4;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Tab {
    Play,
    Settings,
    Profiles,
}

impl Tab {
    const ALL: [Tab; 3] = [Tab::Play, Tab::Settings, Tab::Profiles];

    fn prev(self) -> Tab {
        let i = Self::ALL.iter().position(|&t| t == self).unwrap_or(0);
        Self::ALL[(i + Self::ALL.len() - 1) % Self::ALL.len()]
    }

    fn next(self) -> Tab {
        let i = Self::ALL.iter().position(|&t| t == self).unwrap_or(0);
        Self::ALL[(i + 1) % Self::ALL.len()]
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum SettingsSub {
    Display,
    Upscaling,
    Engine,
    Game,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Scope {
    Global,
    /// Bottom launch dock shared by Settings and Profiles (Play uses its own bottom command bar).
    Dock,
    Tab(Tab),
    Settings(SettingsSub),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum What {
    // Top bar & window controls
    TabPlay,
    TabSettings,
    TabProfiles,
    GpuSelect,
    Language,
    Minimize,
    Close,
    // Play (Hero Hub) telemetry strip & command bar
    HomeProfileManage,
    HomeProfile,
    HomeDisplayCard,
    HomeHealthCard,
    HomeStatusArea,
    HomePlay,
    // Shared Settings/Profiles bottom command bar
    DockStatusArea,
    DockPlay,
    // Settings left sub-navigation
    SubDisplay,
    SubUpscaling,
    SubEngine,
    SubGame,
    // Settings -> Display & Output
    Resolution,
    Ultrawide,
    Cap,
    Borderless,
    Console,
    // Settings -> Upscaling & Quality
    Fsr,
    FsrVersion,
    Framegen,
    FramegenVersion,
    RayTracing,
    PcQuality,
    // Settings -> Engine & Memory
    PresetFast,
    Safe,
    Defaults,
    Threads,
    Inplace,
    AdvancedToggle,
    Fast,
    Stream,
    Soft,
    GpuOpt,
    Log,
    ToolsLogs,
    ToolsPagefile,
    // Settings -> Game & Cache
    Browse,
    SkipIntro,
    Prepare,
    Shaders,
    Warm,
    WarmAll,
    // Profiles tab
    ProfileNew,
    ProfileDuplicate,
    ProfileRename,
    ProfileFolder,
    ProfileDelete,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Tab,
    SubTab,
    GpuPill,
    WinBtn,
    HomeCard,
    HomeCardLink,
    /// Compact inline dropdown button (no row label; used in Play telemetry strip).
    CompactDropdown,
    /// Settings row with label (+ optional inline description) on the left and a flat dropdown on the right.
    Dropdown,
    /// Settings row with label (+ optional inline description) on the left and an `OFF | ON` toggle on the right.
    Switch,
    Button,
    BottomLink,
}

struct Widget {
    what: What,
    scope: Scope,
    kind: Kind,
    label: &'static str,
    help: &'static str,
    at: [i32; 4],
}

const fn disp_row(what: What, kind: Kind, label: &'static str, y: i32, help: &'static str) -> Widget {
    Widget { what, scope: Scope::Settings(SettingsSub::Display), kind, label, help, at: [260, y, 856, 56] }
}

const fn upsc_row(what: What, kind: Kind, label: &'static str, y: i32, help: &'static str) -> Widget {
    Widget { what, scope: Scope::Settings(SettingsSub::Upscaling), kind, label, help, at: [260, y, 856, 52] }
}

const fn eng_left(what: What, kind: Kind, label: &'static str, y: i32, h: i32, help: &'static str) -> Widget {
    Widget { what, scope: Scope::Settings(SettingsSub::Engine), kind, label, help, at: [260, y, 416, h] }
}

const fn button(what: What, scope: Scope, label: &'static str, at: [i32; 4], help: &'static str) -> Widget {
    Widget { what, scope, kind: Kind::Button, label, help, at }
}

const WIDGETS: [Widget; 54] = [
    // --- Global top bar (46px high, sharp hairline-separated cells) ---
    Widget { what: What::TabPlay, scope: Scope::Global, kind: Kind::Tab, label: "launcher.play", help: "launcher.tab_play.help", at: [192, 0, 114, 46] },
    Widget { what: What::TabSettings, scope: Scope::Global, kind: Kind::Tab, label: "launcher.settings", help: "launcher.tab_settings.help", at: [306, 0, 124, 46] },
    Widget { what: What::TabProfiles, scope: Scope::Global, kind: Kind::Tab, label: "launcher.profiles", help: "launcher.tab_profiles.help", at: [430, 0, 124, 46] },
    Widget { what: What::Language, scope: Scope::Global, kind: Kind::CompactDropdown, label: "launcher.language", help: "launcher.language.help", at: [630, 0, 164, TOP_H] },
    Widget { what: What::GpuSelect, scope: Scope::Global, kind: Kind::GpuPill, label: "launcher.gpu.brand", help: "launcher.gpu_select.help", at: [794, 0, 270, 46] },
    Widget { what: What::Minimize, scope: Scope::Global, kind: Kind::WinBtn, label: "launcher.window.minimize_symbol", help: "launcher.minimize.help", at: [1064, 0, 44, 46] },
    Widget { what: What::Close, scope: Scope::Global, kind: Kind::WinBtn, label: "launcher.window.close_symbol", help: "launcher.close.help", at: [1108, 0, 44, 46] },
    // --- Play tab (Full-width hairline telemetry strip + bottom command bar) ---
    Widget { what: What::HomeProfileManage, scope: Scope::Tab(Tab::Play), kind: Kind::HomeCardLink, label: "launcher.profile.label", help: "launcher.home_profile_manage.help", at: [0, 478, 336, 36] },
    Widget { what: What::HomeProfile, scope: Scope::Tab(Tab::Play), kind: Kind::CompactDropdown, label: "launcher.profile.label", help: "launcher.home_profile.help", at: [22, 518, 292, 34] },
    Widget { what: What::HomeDisplayCard, scope: Scope::Tab(Tab::Play), kind: Kind::HomeCard, label: "launcher.display_and_upscaling", help: "launcher.home_display_card.help", at: [336, 478, 346, 94] },
    Widget { what: What::HomeHealthCard, scope: Scope::Tab(Tab::Play), kind: Kind::HomeCard, label: "launcher.shader_and_pipeline_cache", help: "launcher.home_health_card.help", at: [682, 478, 280, 94] },
    Widget { what: What::HomeStatusArea, scope: Scope::Tab(Tab::Play), kind: Kind::BottomLink, label: "launcher.system_status", help: "launcher.home_status_area.help", at: [24, 578, 850, 64] },
    button(What::HomePlay, Scope::Tab(Tab::Play), "launcher.launch", [896, 587, 228, 46], "launcher.home_play.help"),
    // --- Shared bottom command bar (Settings & Profiles) ---
    Widget { what: What::DockStatusArea, scope: Scope::Dock, kind: Kind::BottomLink, label: "launcher.system_status", help: "launcher.dock_status_area.help", at: [24, 578, 850, 64] },
    button(What::DockPlay, Scope::Dock, "launcher.launch", [896, 587, 228, 46], "launcher.home_play.help"),
    // --- Settings left navigation rail (4 clean single-column categories) ---
    Widget { what: What::SubDisplay, scope: Scope::Tab(Tab::Settings), kind: Kind::SubTab, label: "launcher.display_and_output", help: "launcher.sub_display.help", at: [0, 86, 226, 40] },
    Widget { what: What::SubUpscaling, scope: Scope::Tab(Tab::Settings), kind: Kind::SubTab, label: "launcher.upscaling_and_quality", help: "launcher.sub_upscaling.help", at: [0, 126, 226, 40] },
    Widget { what: What::SubEngine, scope: Scope::Tab(Tab::Settings), kind: Kind::SubTab, label: "launcher.engine_and_memory", help: "launcher.sub_engine.help", at: [0, 166, 226, 40] },
    Widget { what: What::SubGame, scope: Scope::Tab(Tab::Settings), kind: Kind::SubTab, label: "launcher.game_and_cache", help: "launcher.sub_game.help", at: [0, 206, 226, 40] },
    // --- Settings -> Display & Output (Single-column AAA video-menu rows) ---
    disp_row(What::Resolution, Kind::Dropdown, "launcher.output_resolution", 106, "launcher.resolution.help"),
    disp_row(What::Ultrawide, Kind::Switch, "launcher.ultrawide_hor_patch", 164, "launcher.ultrawide.help"),
    disp_row(What::Cap, Kind::Dropdown, "launcher.frame_cap", 222, "launcher.cap.help"),
    disp_row(What::Borderless, Kind::Switch, "launcher.borderless_fullscreen", 280, "launcher.borderless.help"),
    disp_row(What::Console, Kind::Dropdown, "launcher.console_target", 338, "launcher.console.help"),
    // --- Settings -> Upscaling & Quality (Single-column AAA rows) ---
    upsc_row(What::Fsr, Kind::Dropdown, "launcher.upscaler_tier", 104, "launcher.fsr.help"),
    upsc_row(What::FsrVersion, Kind::Dropdown, "launcher.upscaler_engine", 158, "launcher.fsr_version.help"),
    upsc_row(What::Framegen, Kind::Switch, "common.framegen.label", 212, "launcher.framegen.help"),
    upsc_row(What::FramegenVersion, Kind::Dropdown, "launcher.generated_by", 266, "launcher.framegen_version.help"),
    upsc_row(What::RayTracing, Kind::Switch, "launcher.ray_traced_lighting", 320, "launcher.ray_tracing.help"),
    upsc_row(What::PcQuality, Kind::Switch, "launcher.pc_high_quality_preset", 374, "launcher.pc_quality.help"),
    // --- Settings -> Engine & Memory (Left column: Renderer & Engine) ---
    button(What::PresetFast, Scope::Settings(SettingsSub::Engine), "launcher.fast_rec", [260, 112, 140, 34], "launcher.preset_fast.help"),
    button(What::Safe, Scope::Settings(SettingsSub::Engine), "launcher.safe_mode.button", [408, 112, 126, 34], "launcher.safe.help"),
    button(What::Defaults, Scope::Settings(SettingsSub::Engine), "launcher.defaults", [542, 112, 134, 34], "launcher.defaults.help"),
    eng_left(What::Threads, Kind::Dropdown, "launcher.worker_threads", 158, 48, "launcher.threads.help"),
    eng_left(What::Inplace, Kind::Dropdown, "launcher.in_place_memory", 210, 48, "launcher.inplace.help"),
    button(What::AdvancedToggle, Scope::Settings(SettingsSub::Engine), "launcher.individual_renderer_flags", [260, 270, 416, 34], "launcher.advanced_toggle.help"),
    eng_left(What::Fast, Kind::Switch, "launcher.fast_renderer", 312, 42, "launcher.fast.help"),
    eng_left(What::Stream, Kind::Switch, "launcher.larger_streaming_limits", 356, 42, "launcher.stream.help"),
    eng_left(What::Soft, Kind::Switch, "launcher.software_page_table", 400, 42, "launcher.soft.help"),
    eng_left(What::GpuOpt, Kind::Switch, "launcher.extra_gpu_optimizations", 444, 42, "launcher.gpu_opt.help"),
    // --- Settings -> Engine & Memory (Right column: Diagnostics & Overrides) ---
    Widget { what: What::Log, scope: Scope::Settings(SettingsSub::Engine), kind: Kind::Switch, label: "launcher.write_run_logs", help: "launcher.log.help", at: [700, 112, 416, 48] },
    button(What::ToolsLogs, Scope::Settings(SettingsSub::Engine), "launcher.open_logs_folder", [700, 172, 202, 34], "launcher.tools_logs.help"),
    button(What::ToolsPagefile, Scope::Settings(SettingsSub::Engine), "launcher.pagefile_setup", [914, 172, 202, 34], "launcher.tools_pagefile.help"),
    // --- Settings -> Game & Cache ---
    button(What::Browse, Scope::Settings(SettingsSub::Game), "launcher.browse", [1004, 116, 112, 38], "launcher.browse.help"),
    Widget { what: What::SkipIntro, scope: Scope::Settings(SettingsSub::Game), kind: Kind::Switch, label: "launcher.skip_starting_intro", help: "launcher.skip_intro.help", at: [260, 172, 418, 52] },
    Widget { what: What::Prepare, scope: Scope::Settings(SettingsSub::Game), kind: Kind::Switch, label: "launcher.auto_warm_before_playing", help: "launcher.prepare.help", at: [698, 172, 418, 52] },
    button(What::Shaders, Scope::Settings(SettingsSub::Game), "launcher.translate_shaders", [260, 452, 274, 40], "launcher.shaders.help"),
    button(What::Warm, Scope::Settings(SettingsSub::Game), "launcher.warm_used", [551, 452, 274, 40], "launcher.warm.help"),
    button(What::WarmAll, Scope::Settings(SettingsSub::Game), "launcher.warm_all", [842, 452, 274, 40], "launcher.warm_all.help"),
    // --- Profiles tab ---
    button(What::ProfileNew, Scope::Tab(Tab::Profiles), "launcher.new_profile", [936, 68, 140, 34], "launcher.profile_new.help"),
    button(What::ProfileDuplicate, Scope::Tab(Tab::Profiles), "launcher.duplicate", [564, 493, 116, 36], "launcher.profile_duplicate.help"),
    button(What::ProfileRename, Scope::Tab(Tab::Profiles), "common.rename", [688, 493, 110, 36], "launcher.profile_rename.help"),
    button(What::ProfileFolder, Scope::Tab(Tab::Profiles), "launcher.open_folder", [806, 493, 134, 36], "launcher.profile_folder.help"),
    button(What::ProfileDelete, Scope::Tab(Tab::Profiles), "launcher.delete", [948, 493, 112, 36], "launcher.profile_delete.help"),
];

/// Decoded GDI+ bitmaps kept for the process's life.
struct Assets {
    background: usize,
    logo: usize,
    logo_w: u32,
    logo_h: u32,
}

static ASSETS: OnceLock<Assets> = OnceLock::new();

fn decode_bitmap(bytes: &[u8]) -> (usize, u32, u32) {
    // SAFETY: `SHCreateMemStream` copies `bytes` into an in-memory COM IStream;
    // GDI+ decodes the image and takes its own ref if needed, then we release ours.
    unsafe {
        let stream = SHCreateMemStream(bytes.as_ptr(), bytes.len() as u32);
        if stream.is_null() {
            return (0, 0, 0);
        }
        let mut bmp: *mut GpBitmap = null_mut();
        let ok = GdipCreateBitmapFromStream(stream, &mut bmp) == Ok && !bmp.is_null();
        let vtbl = *(stream as *const *const *const c_void);
        let release: unsafe extern "system" fn(*mut c_void) -> u32 = std::mem::transmute(*vtbl.add(2));
        release(stream);
        if !ok {
            return (0, 0, 0);
        }
        let (mut w, mut h) = (0u32, 0u32);
        GdipGetImageWidth(bmp.cast(), &mut w);
        GdipGetImageHeight(bmp.cast(), &mut h);
        (bmp as usize, w, h)
    }
}

fn assets() -> &'static Assets {
    ASSETS.get_or_init(|| {
        let (background, _, _) = decode_bitmap(BACKGROUND_BYTES);
        let (logo, logo_w, logo_h) = decode_bitmap(LOGO_BYTES);
        Assets { background, logo, logo_w, logo_h }
    })
}

#[derive(Clone, Debug)]
struct OpenDropdown {
    what: What,
    popup_rect: [i32; 4],
    items: Vec<String>,
    selected: usize,
    hot_item: Option<usize>,
    scroll: usize,
}

impl OpenDropdown {
    fn visible_count(&self) -> usize {
        self.items.len().min(DROP_MAX_VISIBLE)
    }

    fn max_scroll(&self) -> usize {
        self.items.len().saturating_sub(self.visible_count())
    }

    fn item_at(&self, x: i32, y: i32) -> Option<usize> {
        let [px, py, pw, ph] = self.popup_rect;
        if !(px..px + pw).contains(&x) || !(py..py + ph).contains(&y) {
            return None;
        }
        let rel_y = y - (py + DROP_PAD);
        if rel_y < 0 {
            return None;
        }
        let idx = self.scroll + (rel_y / DROP_ITEM_H) as usize;
        (idx < self.items.len() && idx < self.scroll + self.visible_count()).then_some(idx)
    }

    fn contains(&self, x: i32, y: i32) -> bool {
        let [px, py, pw, ph] = self.popup_rect;
        (px..px + pw).contains(&x) && (py..py + ph).contains(&y)
    }
}

#[derive(Clone, Default)]
enum Status {
    #[default]
    Idle,
    Notice(Message),
    Running(Job),
    Finished { code: u32, play: bool },
}

impl Status {
    fn is_error(&self) -> bool {
        matches!(self, Self::Finished { code, .. } if !matches!(*code, 0 | CANCELLED_CODE))
    }

    fn text(&self) -> String {
        match self {
            Self::Idle => String::new(),
            Self::Notice(message) => message.to_string(),
            Self::Running(job) => format!("{} ...", job.name()),
            Self::Finished { code: 0, play } => tr(if *play { "launcher.the_game_has_ended" } else { "launcher.done" }).to_owned(),
            Self::Finished { code: CANCELLED_CODE, .. } => tr("launcher.cancelled").to_owned(),
            Self::Finished { code: u32::MAX, .. } => tr("launcher.not_started").to_owned(),
            Self::Finished { code, .. } => ui_format!("launcher.run.exit_code", code = code),
        }
    }
}

struct State {
    choices: Choices,
    tab: Tab,
    settings_sub: SettingsSub,
    advanced_engine: bool,
    hot: Option<usize>,
    hot_profile_row: Option<usize>,
    profile_scroll: usize,
    open_dropdown: Option<OpenDropdown>,
    /// Last focused/hovered setting on the active settings sub-tab (drives the contextual help panel).
    selected: Option<usize>,
    status: Status,
    cache: CacheHealth,
    progress: Option<Progress>,
    gpu: Option<AdapterInfo>,
    gpus: Vec<AdapterInfo>,
    pagefile: PagefileInfo,
    title_data_dir: Option<PathBuf>,
    profiles: Vec<ProfileInfo>,
}

impl State {
    fn select_language(
        &mut self,
        next: Language,
        persist: impl FnOnce(Language) -> std::io::Result<()>,
    ) -> std::io::Result<()> {
        self.open_dropdown = None;
        // A failed save already changed the active language. Reselecting it must retry the write.
        persist(next)
    }
}

static STATE: Mutex<Option<State>> = Mutex::new(None);
static DPI: AtomicU32 = AtomicU32::new(96);

fn with<R>(f: impl FnOnce(&mut State) -> R) -> Option<R> {
    STATE.lock().unwrap_or_else(|e| e.into_inner()).as_mut().map(f)
}

fn px(v: i32) -> i32 {
    v * DPI.load(Ordering::Relaxed) as i32 / 96
}

fn colour(rgb: u32) -> COLORREF {
    (rgb & 0xff) << 16 | rgb & 0xff00 | rgb >> 16
}

fn is_advanced_flag(what: What) -> bool {
    matches!(what, What::Fast | What::Stream | What::Soft | What::GpuOpt)
}

fn widget_visible(w: &Widget, s: &State) -> bool {
    if w.what == What::GpuSelect && s.gpu.is_none() {
        return false;
    }
    if is_advanced_flag(w.what) && !s.advanced_engine {
        return false;
    }
    match w.scope {
        Scope::Global => true,
        Scope::Dock => s.tab != Tab::Play,
        Scope::Tab(t) => s.tab == t,
        Scope::Settings(sub) => s.tab == Tab::Settings && s.settings_sub == sub,
    }
}

fn first_inspectable(sub: SettingsSub) -> Option<usize> {
    WIDGETS.iter().position(|w| {
        w.scope == Scope::Settings(sub) && matches!(w.kind, Kind::Dropdown | Kind::Switch | Kind::Button)
    })
}

fn upscaler_render_size(profile_idx: usize, (w, h): (u32, u32)) -> Option<(u32, u32)> {
    let scale: f32 = match profile_idx {
        1 => 2.0 / 3.0,
        2 => 1.0 / 1.7,
        3 => 0.5,
        4 => 1.0 / 3.0,
        _ => return None,
    };
    Some(((w as f32 * scale) as u32, (h as f32 * scale) as u32))
}

fn aspect_label(w: u32, h: u32) -> &'static str {
    let ratio = w as f64 / h.max(1) as f64;
    if (ratio - 16.0 / 9.0).abs() < 0.03 {
        tr("launcher.16_9_standard")
    } else if (ratio - 16.0 / 10.0).abs() < 0.03 {
        tr("launcher.16_10_widescreen")
    } else if (ratio - 21.0 / 9.0).abs() < 0.12 {
        tr("launcher.21_9_ultrawide")
    } else if (ratio - 32.0 / 9.0).abs() < 0.15 {
        tr("launcher.32_9_super_uw")
    } else if ratio > 16.0 / 9.0 {
        tr("launcher.ultrawide")
    } else {
        tr("launcher.custom")
    }
}

/// The texts a dropdown offers, and which index is active.
fn values(what: What, c: &Choices) -> (Vec<String>, usize) {
    values_for(what, c, &[])
}

fn values_for(what: What, c: &Choices, save_profiles: &[ProfileInfo]) -> (Vec<String>, usize) {
    let labels = |ids: &[&str], at: usize| (ids.iter().map(|id| tr(id).to_owned()).collect(), at);
    let options = |names: &[&str], at: usize| (names.iter().map(|name| (*name).to_owned()).collect(), at);
    match what {
        What::Language => (
            Language::ALL.iter().map(|lang| lang.name().to_owned()).collect(),
            Language::ALL.iter().position(|&lang| lang == language()).unwrap_or(0),
        ),
        What::Fsr => {
            let out = c.effective_output();
            if out == (3840, 2160) {
                labels(&PROFILES.map(|(_, name)| name), c.fsr)
            } else {
                let names = PROFILES
                    .iter()
                    .enumerate()
                    .map(|(i, (_, fallback))| match (i, upscaler_render_size(i, out)) {
                        (1, Some((rw, rh))) => ui_format!("launcher.upscaler.quality", rw = rw, rh = rh),
                        (2, Some((rw, rh))) => ui_format!("launcher.upscaler.balanced", rw = rw, rh = rh),
                        (3, Some((rw, rh))) => ui_format!("launcher.upscaler.performance", rw = rw, rh = rh),
                        (4, Some((rw, rh))) => ui_format!("launcher.upscaler.ultra_performance", rw = rw, rh = rh),
                        _ => tr(fallback).to_owned(),
                    })
                    .collect();
                (names, c.fsr.min(PROFILES.len() - 1))
            }
        }
        What::FsrVersion => {
            if c.nvidia {
                options(&["FSR 4", "FSR 3.1", "NVIDIA DLSS"], if c.dlss { 2 } else { usize::from(!c.fsr4) })
            } else {
                options(&["FSR 4", "FSR 3.1"], usize::from(!c.fsr4))
            }
        }
        What::FramegenVersion => {
            if c.nvidia {
                options(
                    &["FSR 4", "FSR 3.1", tr("launcher.dlss_fg_2x"), tr("launcher.dlss_fg_3x"), tr("launcher.dlss_fg_4x")],
                    match c.dlss_fg {
                        2 => 2,
                        3 => 3,
                        4 => 4,
                        _ => usize::from(c.framegen_3),
                    },
                )
            } else {
                options(&["FSR 4", "FSR 3.1"], usize::from(c.framegen_3))
            }
        }
        What::Resolution => {
            let mut names: Vec<String> = OUTPUT_RESOLUTIONS
                .iter()
                .map(|(k, label)| {
                    if let Some(held) = c.series_s_output_label(k) {
                        // (Series S mode: what a start gets in place of this entry.)
                        held
                    } else if *k == "native"
                        && let Some((mw, mh)) = victory_loader::resolution::primary_monitor_size()
                    {
                        ui_format!("launcher.native_mw_x_mh", mw = mw, mh = mh)
                    } else {
                        tr(label).to_owned()
                    }
                })
                .collect();
            let cur = c.output.trim();
            let at = if cur.is_empty() || cur.eq_ignore_ascii_case("3840x2160") {
                0
            } else if cur.eq_ignore_ascii_case("auto") {
                1
            } else if let Some(pos) = OUTPUT_RESOLUTIONS
                .iter()
                .position(|(k, _)| !k.is_empty() && k.eq_ignore_ascii_case(cur))
            {
                pos
            } else {
                names.push(ui_format!("launcher.cur_custom", cur = cur));
                names.len() - 1
            };
            (names, at)
        }
        What::Console => options(&["Xbox Series X", "Xbox Series S"], usize::from(c.series_s)),
        What::Inplace => labels(&INPLACE_MODES, usize::from(c.inplace.min(2))),
        What::Threads => {
            let cpus = logical_cpus();
            let names: Vec<String> = THREAD_PROFILES
                .iter()
                .enumerate()
                .map(|(i, (_, label))| {
                    let (thin, wide) = threads_for(i, cpus);
                    ui_format!("launcher.label_thin_thin_wide_wide", label = tr(label), thin = thin, wide = wide)
                })
                .collect();
            (names, c.threads.min(THREAD_PROFILES.len() - 1))
        }
        What::HomeProfile => {
            if save_profiles.is_empty() {
                return (vec![tr("launcher.default_player").to_owned()], 0);
            }
            let names: Vec<String> = save_profiles
                .iter()
                .map(|p| {
                    if p.is_default {
                        format!("{} ({})", tr("launcher.default"), p.gamertag)
                    } else {
                        p.name.clone()
                    }
                })
                .collect();
            let active = profiles::display_name(&c.save_profile);
            let at = save_profiles
                .iter()
                .position(|p| p.name.eq_ignore_ascii_case(&active))
                .unwrap_or(0);
            (names, at)
        }
        What::Cap => {
            let near = |v: &str| {
                matches!((v.parse::<f64>(), c.cap.parse::<f64>()), (Result::Ok(a), Result::Ok(b)) if (a - b).abs() < 0.05)
            };
            match CAPS.iter().position(|(v, _)| near(v)) {
                Some(at) => labels(&CAPS.map(|(_, name)| name), at),
                None => {
                    let mut all: Vec<String> = CAPS.iter().map(|(_, n)| tr(n).to_owned()).collect();
                    let ms = c.cap.parse::<f64>().unwrap_or(0.0);
                    all.push(format!("{:.0} fps", 1000.0 / ms.max(1.0)));
                    let at = all.len() - 1;
                    (all, at)
                }
            }
        }
        _ => (Vec::new(), 0),
    }
}

#[cfg(test)]
fn choose(what: What, at: usize, c: &mut Choices) {
    choose_for(what, at, c, &[]);
}

fn choose_for(what: What, at: usize, c: &mut Choices, save_profiles: &[ProfileInfo]) {
    match what {
        What::Fsr => c.fsr = at.min(PROFILES.len() - 1),
        What::FsrVersion => match at {
            0 => {
                c.dlss = false;
                c.fsr4 = true;
            }
            1 => {
                c.dlss = false;
                c.fsr4 = false;
            }
            _ if c.nvidia => {
                c.dlss = true;
                c.fsr4 = false;
            }
            _ => {
                c.dlss = false;
                c.fsr4 = false;
            }
        },
        What::FramegenVersion => match at {
            0 => {
                c.dlss_fg = 0;
                c.framegen_3 = false;
            }
            1 => {
                c.dlss_fg = 0;
                c.framegen_3 = true;
            }
            2..=4 if c.nvidia => {
                c.dlss_fg = at as u8;
                c.dlss = true;
                c.fsr4 = false;
            }
            _ => {
                c.dlss_fg = 0;
            }
        },
        What::Resolution => {
            if let Some((key, _)) = OUTPUT_RESOLUTIONS.get(at) {
                c.output = (*key).to_owned();
                let (w, h) = c.effective_output();
                c.ultrawide = victory_loader::resolution::is_non_16_9(w, h);
            }
        }
        What::Console => c.series_s = at == 1,
        What::Inplace => c.inplace = at.min(2) as u8,
        What::Threads => c.threads = at.min(THREAD_PROFILES.len() - 1),
        What::HomeProfile => {
            if let Some(p) = save_profiles.get(at) {
                c.save_profile = if p.is_default { String::new() } else { p.name.clone() };
            }
        }
        What::Cap => {
            if let Some((v, _)) = CAPS.get(at) {
                c.cap = (*v).to_owned();
            }
        }
        _ => {}
    }
}

fn profile_label(name: &str) -> &str {
    if profiles::is_default_name(name) { tr("launcher.default") } else { name }
}

fn save_file_summary(p: &ProfileInfo) -> String {
    victory_core::plural_format!("launcher.profile.files", p.files, size = profiles::format_size(p.bytes))
}

fn active_profile<'a>(c: &Choices, save_profiles: &'a [ProfileInfo]) -> Option<&'a ProfileInfo> {
    let want = profiles::display_name(&c.save_profile);
    save_profiles
        .iter()
        .find(|p| p.name.eq_ignore_ascii_case(&want))
        .or_else(|| save_profiles.first())
}

fn switch_of(what: What, c: &mut Choices) -> Option<&mut bool> {
    Some(match what {
        What::Framegen => &mut c.framegen,
        What::Ultrawide => &mut c.ultrawide,
        What::Borderless => &mut c.borderless,
        What::RayTracing => &mut c.ray_tracing,
        What::PcQuality => &mut c.pc_quality,
        What::Fast => &mut c.fast,
        What::Stream => &mut c.stream,
        What::Soft => &mut c.soft,
        What::Log => &mut c.log,
        What::GpuOpt => &mut c.gpu_opt,
        What::Prepare => &mut c.prepare,
        What::SkipIntro => &mut c.skip_intro,
        _ => return None,
    })
}

fn is_play(what: What) -> bool {
    matches!(what, What::HomePlay | What::DockPlay)
}

fn usable(what: What, c: &Choices, cache: CacheHealth, has_progress: bool) -> bool {
    match what {
        What::FsrVersion | What::Framegen => c.fsr != 0,
        What::FramegenVersion => c.fsr != 0 && c.framegen,
        What::Threads => c.fast,
        What::GpuSelect => !BUSY.load(Ordering::Acquire),
        What::HomeProfile | What::ProfileNew | What::ProfileDuplicate => !BUSY.load(Ordering::Acquire),
        What::ProfileRename | What::ProfileDelete => {
            !BUSY.load(Ordering::Acquire) && !profiles::is_default_name(&c.save_profile)
        }
        What::HomePlay | What::DockPlay => {
            (!BUSY.load(Ordering::Acquire) && !matches!(cache, CacheHealth::Checking)) || has_progress
        }
        What::Shaders | What::Warm | What::WarmAll => !BUSY.load(Ordering::Acquire),
        _ => true,
    }
}

fn warm_jobs_for(cache: CacheHealth) -> Vec<Job> {
    match cache {
        CacheHealth::Cold => vec![Job::Shaders, Job::Warm],
        CacheHealth::NeedsWork(c) => {
            let mut jobs = Vec::new();
            if !c.shaders_fresh {
                jobs.push(Job::Shaders);
            }
            if !c.shaders_fresh || c.used_missing > 0 {
                jobs.push(Job::Warm);
            }
            jobs
        }
        CacheHealth::Checking | CacheHealth::Warm(_) => Vec::new(),
    }
}

fn cache_summary(health: CacheHealth) -> (String, u32) {
    match health {
        CacheHealth::Checking => (tr("launcher.checking_cache").into(), SUBTEXT),
        CacheHealth::Cold => (tr("launcher.cache_empty_translate_and_warm_needed").into(), AMBER),
        CacheHealth::NeedsWork(c) => match (!c.shaders_fresh, c.used_missing > 0) {
            (true, true) => (
                ui_format!("launcher.cache.stale_and_pending", fmt_num(c.used_missing)),
                AMBER,
            ),
            (true, false) => (tr("launcher.shaders_out_of_date_for_current_settings").into(), AMBER),
            (false, true) => (
                ui_format!("launcher.cache.pending_pipelines", fmt_num(c.used_missing), fmt_num(c.used_total)),
                AMBER,
            ),
            (false, false) => (tr("launcher.up_to_date").into(), GOOD),
        },
        CacheHealth::Warm(c) => {
            if c.used_total > 0 {
                (ui_format!("launcher.cache.ready_pipelines", fmt_num(c.used_total)), GOOD)
            } else {
                (ui_format!("launcher.shaders_ready", fmt_num(c.shaders_count)), GOOD)
            }
        }
    }
}

/// Computes the dropdown popup box anchored neatly to a widget rect.
fn build_dropdown(w: &Widget, s: &State) -> Option<OpenDropdown> {
    let (items, selected) = values_for(w.what, &s.choices, &s.profiles);
    if items.is_empty() {
        return None;
    }
    let vis = items.len().min(DROP_MAX_VISIBLE);
    let pop_h = vis as i32 * DROP_ITEM_H + DROP_PAD * 2;
    let (anchor_x, anchor_w) = match w.kind {
        Kind::CompactDropdown => (w.at[0], w.at[2].max(240)),
        Kind::Dropdown => {
            let box_w = if w.at[2] >= 600 { 248 } else { 224 };
            (w.at[0] + w.at[2] - box_w, box_w)
        }
        _ => (w.at[0], w.at[2]),
    };
    let x = anchor_x.clamp(12, WIDTH - anchor_w - 12);
    // Prefer opening below; if it would overflow the window, open above.
    let below_y = w.at[1] + w.at[3] + 2;
    let y = if below_y + pop_h <= HEIGHT - 12 {
        below_y
    } else {
        (w.at[1] - pop_h - 2).max(TOP_H + 6)
    };
    let scroll = if selected >= vis {
        (selected + 1 - vis).min(items.len().saturating_sub(vis))
    } else {
        0
    };
    Some(OpenDropdown {
        what: w.what,
        popup_rect: [x, y, anchor_w, pop_h],
        items,
        selected,
        hot_item: Some(selected),
        scroll,
    })
}

/// The shapes and text of one painting pass.
struct Canvas {
    graphics: *mut GpGraphics,
    dc: HDC,
}

impl Canvas {
    fn path(&self, at: [i32; 4], radius: i32, f: impl FnOnce(*mut GpPath)) {
        let [x, y, w, h] = at.map(|v| px(v) as f32);
        let r = (px(radius) as f32).min(w / 2.0).min(h / 2.0);
        let mut path = null_mut();
        // SAFETY: a path of ours, closed, used and released.
        unsafe {
            GdipCreatePath(FillModeAlternate, &mut path);
            if r <= 0.5 {
                let rect = RectF { X: x, Y: y, Width: w, Height: h };
                GdipAddPathRectangle(path, rect.X, rect.Y, rect.Width, rect.Height);
            } else {
                let d = r * 2.0;
                GdipAddPathArc(path, x, y, d, d, 180.0, 90.0);
                GdipAddPathArc(path, x + w - d, y, d, d, 270.0, 90.0);
                GdipAddPathArc(path, x + w - d, y + h - d, d, d, 0.0, 90.0);
                GdipAddPathArc(path, x, y + h - d, d, d, 90.0, 90.0);
                GdipClosePathFigure(path);
            }
            f(path);
            GdipDeletePath(path);
        }
    }

    fn fill_rect_argb(&self, at: [i32; 4], argb: u32) {
        let [x, y, w, h] = at.map(|v| px(v) as f32);
        let mut brush = null_mut();
        // SAFETY: a brush of ours on a live canvas.
        unsafe {
            GdipCreateSolidFill(argb, &mut brush);
            GdipFillRectangle(self.graphics, brush.cast(), x, y, w, h);
            GdipDeleteBrush(brush.cast());
        }
    }

    fn round_argb(&self, at: [i32; 4], radius: i32, argb: u32) {
        self.path(at, radius, |path| {
            let mut brush = null_mut();
            // SAFETY: a brush of ours on a live canvas.
            unsafe {
                GdipCreateSolidFill(argb, &mut brush);
                GdipFillPath(self.graphics, brush.cast(), path);
                GdipDeleteBrush(brush.cast());
            }
        });
    }

    fn stroke_round_argb(&self, at: [i32; 4], radius: i32, width: f32, argb: u32) {
        self.path(at, radius, |path| {
            let mut pen = null_mut();
            // SAFETY: a pen of ours on a live canvas.
            unsafe {
                GdipCreatePen1(argb, width * DPI.load(Ordering::Relaxed) as f32 / 96.0, UnitPixel, &mut pen);
                GdipDrawPath(self.graphics, pen, path);
                GdipDeletePen(pen);
            }
        });
    }

    fn line_argb(&self, x1: i32, y1: i32, x2: i32, y2: i32, width: f32, argb: u32) {
        let mut pen = null_mut();
        // SAFETY: a pen of ours on a live canvas.
        unsafe {
            GdipCreatePen1(argb, width * DPI.load(Ordering::Relaxed) as f32 / 96.0, UnitPixel, &mut pen);
            GdipDrawLine(self.graphics, pen, px(x1) as f32, px(y1) as f32, px(x2) as f32, px(y2) as f32);
            GdipDeletePen(pen);
        }
    }

    fn gradient_v_argb(&self, at: [i32; 4], top: u32, bottom: u32) {
        let [x, y, w, h] = at.map(|v| px(v) as f32);
        let (from, to) = (PointF { X: x, Y: y - 0.5 }, PointF { X: x, Y: y + h + 0.5 });
        let mut brush = null_mut();
        // SAFETY: a brush of ours on a live canvas.
        unsafe {
            GdipCreateLineBrush(&from, &to, top, bottom, WrapModeTileFlipXY, &mut brush);
            GdipFillRectangle(self.graphics, brush.cast(), x, y, w, h);
            GdipDeleteBrush(brush.cast());
        }
    }

    fn triangle_argb(&self, pts: [(f32, f32); 3], argb: u32) {
        let scale = DPI.load(Ordering::Relaxed) as f32 / 96.0;
        let poly = pts.map(|(x, y)| PointF { X: x * scale, Y: y * scale });
        let mut brush = null_mut();
        // SAFETY: 3-point polygon on a live canvas.
        unsafe {
            GdipCreateSolidFill(argb, &mut brush);
            GdipFillPolygon(self.graphics, brush.cast(), poly.as_ptr(), 3, FillModeAlternate);
            GdipDeleteBrush(brush.cast());
        }
    }

    /// Draws a sharp matte Tactical Slate panel with `1px` architectural hairline border.
    fn slate_panel(&self, at: [i32; 4], fill: u32, border: u32) {
        self.round_argb(at, 2, fill);
        self.stroke_round_argb(at, 2, 1.0, border);
    }

    fn image(&self, bitmap: usize, at: [i32; 4]) {
        if bitmap == 0 {
            return;
        }
        let [x, y, w, h] = at.map(px);
        // SAFETY: valid process-lifetime GpBitmap drawn onto a live GpGraphics.
        unsafe {
            GdipDrawImageRectI(self.graphics, bitmap as *mut GpImage, x, y, w, h);
        }
    }

    fn text(&self, text: &str, at: [i32; 4], size: i32, weight: i32, rgb: u32, format: DRAW_TEXT_FORMAT) {
        let [x, y, w, h] = at.map(px);
        let mut rect = RECT { left: x, top: y, right: x + w, bottom: y + h };
        let mut line = wide(text);
        line.pop();
        // SAFETY: a font of ours, restored and deleted; `line` has `line.len()` UTF-16 units.
        unsafe {
            let font = CreateFontW(-px(size), 0, 0, 0, weight, 0, 0, 0, 1, 0, 0, 5, 0, wide(font_face()).as_ptr());
            let old = SelectObject(self.dc, font);
            SetTextColor(self.dc, colour(rgb));
            DrawTextW(self.dc, line.as_mut_ptr(), line.len() as i32, &mut rect, format | DT_NOPREFIX);
            SelectObject(self.dc, old);
            DeleteObject(font);
        }
    }
}

const LINE: DRAW_TEXT_FORMAT = DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS;

fn tab_of(what: What) -> Option<Tab> {
    match what {
        What::TabPlay => Some(Tab::Play),
        What::TabSettings => Some(Tab::Settings),
        What::TabProfiles => Some(Tab::Profiles),
        _ => None,
    }
}

fn sub_of(what: What) -> Option<SettingsSub> {
    match what {
        What::SubDisplay => Some(SettingsSub::Display),
        What::SubUpscaling => Some(SettingsSub::Upscaling),
        What::SubEngine => Some(SettingsSub::Engine),
        What::SubGame => Some(SettingsSub::Game),
        _ => None,
    }
}

fn gpu_accent(gpu: Option<&AdapterInfo>) -> (&'static str, u32) {
    match gpu.map(|g| g.vendor) {
        Some(GpuVendor::Nvidia) => ("NVIDIA", NVIDIA_GREEN),
        Some(GpuVendor::Amd) => ("AMD", AMD_RED),
        Some(GpuVendor::Intel) => ("INTEL", INTEL_BLUE),
        _ => ("GPU", SUBTEXT),
    }
}

fn draw_top_bar(c: &Canvas, s: &State) {
    c.fill_rect_argb([0, 0, WIDTH, TOP_H], TOP_BAR_ARGB);
    c.line_argb(0, TOP_H, WIDTH, TOP_H, 1.0, HAIRLINE_ARGB);

    // Top-left 3px amber brand mark + crisp wide-tracked wordmark + version.
    c.fill_rect_argb([18, 15, 3, 16], 0xff00_0000 | ACCENT);
    c.text("REVICTORY", [30, 0, 102, TOP_H], 13, 700, INK, LINE);
    c.text(concat!("v", env!("CARGO_PKG_VERSION")), [130, 1, 52, TOP_H], 10, 600, FAINT, LINE);
    c.line_argb(192, 0, 192, TOP_H, 1.0, HAIRLINE_SOFT_ARGB);

    // Top-right flat hairline-bounded GPU status readout (clickable on multi-GPU PCs).
    if let Some(gpu) = &s.gpu {
        let (vendor_lbl, col) = gpu_accent(Some(gpu));
        let pill_idx = WIDGETS.iter().position(|w| w.what == What::GpuSelect);
        let hot = pill_idx.is_some() && s.hot == pill_idx;
        let multi = s.gpus.len() > 1;
        let cell = [794, 0, 270, TOP_H];
        if hot && multi {
            c.fill_rect_argb(cell, 0xff14171f);
        }
        c.line_argb(cell[0], 0, cell[0], TOP_H, 1.0, HAIRLINE_SOFT_ARGB);
        c.fill_rect_argb([cell[0] + 14, 20, 6, 6], 0xff00_0000 | col);
        let short = gpu.short_name();
        let text = if short.is_empty() {
            vendor_lbl.to_owned()
        } else {
            format!("{vendor_lbl} \u{00b7} {short}")
        };
        let right_pad = if multi { 28 } else { 12 };
        c.text(&text, [cell[0] + 28, 0, cell[2] - 28 - right_pad, TOP_H], 11, 600, if hot && multi { INK } else { SUBTEXT }, LINE);
        if multi {
            c.text("\u{21c4}", [cell[0] + cell[2] - 26, 0, 20, TOP_H], 12, 700, if hot { ACCENT } else { DIM }, LINE | DT_CENTER);
        }
    }

    // Flat architectural top-bar tabs (2px bottom amber underline) & rectangular window controls.
    for (n, w) in WIDGETS.iter().enumerate() {
        if w.scope != Scope::Global {
            continue;
        }
        let hot = s.hot == Some(n);
        match w.kind {
            Kind::Tab => {
                let selected = tab_of(w.what) == Some(s.tab);
                if selected {
                    c.fill_rect_argb(w.at, 0xff14171e);
                    c.fill_rect_argb([w.at[0], w.at[1] + w.at[3] - 2, w.at[2], 2], 0xff00_0000 | ACCENT);
                    c.text(tr(w.label), w.at, 12, 700, INK, LINE | DT_CENTER);
                } else {
                    if hot {
                        c.fill_rect_argb(w.at, 0xff12151c);
                    }
                    c.text(tr(w.label), w.at, 12, 600, if hot { INK } else { DIM }, LINE | DT_CENTER);
                }
                c.line_argb(w.at[0] + w.at[2], 0, w.at[0] + w.at[2], TOP_H, 1.0, HAIRLINE_SOFT_ARGB);
            }
            Kind::CompactDropdown if w.what == What::Language => {
                if hot {
                    c.fill_rect_argb(w.at, 0xff14171e);
                }
                c.line_argb(w.at[0], 0, w.at[0], TOP_H, 1.0, HAIRLINE_SOFT_ARGB);
                let [x, y, width, height] = w.at;
                let color = if hot { INK } else { SUBTEXT };
                c.text(language().name(), [x + 4, y, width - 26, height], 12, 600, color, LINE | DT_CENTER);
                c.text("▾", [x + width - 22, y, 18, height], 12, 600, color, LINE | DT_CENTER);
            }
            Kind::WinBtn => {
                c.line_argb(w.at[0], 0, w.at[0], TOP_H, 1.0, HAIRLINE_SOFT_ARGB);
                if hot {
                    let bg = if w.what == What::Close {
                        0xff00_0000 | CLOSE_HOT
                    } else {
                        0xff1b1f27
                    };
                    c.fill_rect_argb(w.at, bg);
                }
                c.text(tr(w.label), w.at, 13, 600, if hot { 0xffffff } else { DIM }, LINE | DT_CENTER);
            }
            _ => {}
        }
    }
}

fn draw_play_button(c: &Canvas, s: &State, idx: usize, w: &Widget) {
    let has_progress = s.progress.is_some();
    let busy = BUSY.load(Ordering::Acquire);
    let exe_ok = Path::new(&s.choices.exe).is_file();
    let on = usable(w.what, &s.choices, s.cache, has_progress);
    let hot = on && s.hot == Some(idx);

    if has_progress {
        let (fill, border, fg) = if hot {
            (0xff00_0000 | CLOSE_HOT, 0xff00_0000 | DANGER_FG, INK)
        } else {
            (0x2800_0000 | CLOSE_HOT, 0xff00_0000 | CLOSE_HOT, DANGER_FG)
        };
        c.slate_panel(w.at, fill, border);
        c.text(tr("common.cancel"), w.at, 14, 700, fg, LINE | DT_CENTER);
    } else if !exe_ok && !busy {
        let (fill, border, fg) = if hot {
            (0xff00_0000 | ACCENT_HOT, 0xff00_0000 | ACCENT_HOT, INK_DARK)
        } else {
            (0x2200_0000 | ACCENT, 0xff00_0000 | ACCENT, ACCENT)
        };
        c.slate_panel(w.at, fill, border);
        c.text(tr("launcher.locate_game"), w.at, 13, 700, fg, LINE | DT_CENTER);
    } else if on && matches!(s.cache, CacheHealth::Warm(_)) {
        let fill = if hot { ACCENT_HOT } else { ACCENT };
        c.round_argb(w.at, 2, 0xff00_0000 | fill);
        let tx = w.at[0] as f32 + 64.0;
        let ty = w.at[1] as f32 + (w.at[3] as f32) * 0.5;
        c.triangle_argb([(tx, ty - 6.0), (tx, ty + 6.0), (tx + 10.0, ty)], 0xff00_0000 | INK_DARK);
        c.text(tr("launcher.launch"), [w.at[0] + 16, w.at[1], w.at[2] - 16, w.at[3]], 15, 800, INK_DARK, LINE | DT_CENTER);
    } else if on {
        let (fill, border, fg) = if hot {
            (0xff00_0000 | ACCENT_HOT, 0xff00_0000 | ACCENT_HOT, INK_DARK)
        } else {
            (0x2400_0000 | ACCENT, 0xff00_0000 | ACCENT, ACCENT)
        };
        c.slate_panel(w.at, fill, border);
        c.text(tr("launcher.warm_first"), w.at, 13, 700, fg, LINE | DT_CENTER);
    } else if busy {
        c.slate_panel(w.at, PANEL_BG_ARGB, HAIRLINE_ARGB);
        c.text(tr("launcher.busy"), w.at, 13, 700, FAINT, LINE | DT_CENTER);
    } else {
        c.slate_panel(w.at, PANEL_BG_ARGB, HAIRLINE_ARGB);
        c.text(tr("launcher.checking.button"), w.at, 13, 700, DIM, LINE | DT_CENTER);
    }
}

fn draw_status_strip(c: &Canvas, s: &State, idx: usize, area: [i32; 4]) {
    if let Some(p) = &s.progress {
        let x = area[0] + 4;
        let w = area[2] - 12;
        let row1_y = area[1] + 5;
        c.fill_rect_argb([x, row1_y + 4, 3, 12], 0xff00_0000 | ACCENT);
        let heading = if CANCELLED.load(Ordering::Acquire) {
            tr("launcher.cancelling").to_owned()
        } else if p.steps > 1 {
            ui_format!("launcher.step", p.step, p.steps, p.job.name().to_ascii_uppercase())
        } else {
            p.job.name().to_ascii_uppercase()
        };
        c.text(&heading, [x + 12, row1_y, w - 106, 20], 12, 700, INK, LINE);
        let pct_text = (p.done.min(p.total) * 100)
            .checked_div(p.total)
            .map_or_else(|| tr("launcher.working").to_owned(), |pct| format!("{pct}%"));
        let pct_col = if p.total > 0 && p.done >= p.total { GOOD } else { ACCENT };
        c.text(&pct_text, [x + w - 92, row1_y, 92, 20], 12, 700, pct_col, LINE | DT_RIGHT);

        let bar = [x, area[1] + 30, w, 6];
        c.fill_rect_argb(bar, 0xff1b1f29);
        let fill_w = if p.total > 0 {
            ((w as f64) * (p.done.min(p.total) as f64 / p.total as f64)).round() as i32
        } else {
            (w / 4).max(40)
        };
        if fill_w > 0 {
            let fill = [bar[0], bar[1], fill_w.clamp(8, w), bar[3]];
            let col = if p.total > 0 && p.done >= p.total { GOOD } else { ACCENT };
            c.fill_rect_argb(fill, 0xff00_0000 | col);
        }
        c.text(&p.detail_text(), [x, area[1] + 41, w, 20], 11, 400, DIM, LINE);
        return;
    }

    let hot = s.hot == Some(idx);
    if hot {
        c.round_argb(area, 2, 0xff12151c);
    }

    let exe_ok = Path::new(&s.choices.exe).is_file();
    let busy = BUSY.load(Ordering::Acquire);
    let is_error = s.status.is_error();
    let (bar_col, state_label, state_col) = if busy {
        (ACCENT, tr("launcher.working"), ACCENT)
    } else if !exe_ok {
        (AMBER, tr("launcher.game_executable_missing.badge"), AMBER)
    } else if is_error {
        (DANGER_FG, tr("launcher.last_run_error"), DANGER_FG)
    } else if matches!(s.cache, CacheHealth::Checking) {
        (DIM, tr("launcher.cache.checking.badge"), SUBTEXT)
    } else if !matches!(s.cache, CacheHealth::Warm(_)) {
        (AMBER, tr("launcher.cache_needs_warm"), AMBER)
    } else if s.pagefile.needs_attention() {
        (AMBER, tr("launcher.pagefile_attention"), AMBER)
    } else {
        (GOOD, tr("launcher.ready_to_launch"), INK)
    };

    // Signature 3px vertical status bar.
    c.fill_rect_argb([area[0] + 4, area[1] + 14, 3, 36], 0xff00_0000 | bar_col);
    c.text(state_label, [area[0] + 18, area[1] + 11, 220, 20], 12, 700, state_col, LINE);

    if s.tab != Tab::Play {
        let prof_name = profile_label(&s.choices.save_profile);
        let tag_lbl = ui_format!("launcher.save", prof_name.to_ascii_uppercase());
        let pw = (tag_lbl.len() as i32 * 6 + 18).clamp(84, 190);
        let chip = [area[0] + 226, area[1] + 11, pw, 20];
        c.slate_panel(chip, PANEL_BG_ARGB, BORDER_CRISP_ARGB);
        c.text(&tag_lbl, chip, 10, 700, SUBTEXT, LINE | DT_CENTER);
    }

    // Row 2: concise hover help, live message, or clean telemetry line.
    let has_live_msg = !matches!(s.status, Status::Idle);
    let hovered_help = s
        .hot
        .map(|i| &WIDGETS[i])
        .filter(|w| !matches!(w.what, What::HomeStatusArea | What::DockStatusArea) && (w.scope == Scope::Global || s.tab == Tab::Play || s.tab == Tab::Profiles))
        .map(|w| tr(w.help));

    let (detail, detail_col): (String, u32) = if busy && has_live_msg {
        (s.status.text(), ACCENT)
    } else if let Some(help) = hovered_help {
        (help.to_owned(), SUBTEXT)
    } else if is_error {
        (s.status.text(), DANGER_FG)
    } else if has_live_msg {
        (s.status.text(), GOOD)
    } else if !exe_ok {
        (ui_format!("launcher.select_title_to_enable_launching", TITLE = TITLE), AMBER)
    } else if matches!(s.cache, CacheHealth::Cold | CacheHealth::NeedsWork(_)) {
        let (msg, col) = cache_summary(s.cache);
        (ui_format!("launcher.msg_click_warm_first_or_open_settings", msg = msg), col)
    } else if s.pagefile.health() == PagefileHealth::Low {
        (
            ui_format!("launcher.pagefile.low", s.pagefile.live_gb_text()),
            AMBER,
        )
    } else if s.pagefile.health() == PagefileHealth::PendingReboot {
        (
            ui_format!("launcher.pagefile.restart_required", s.pagefile.configured_text()),
            AMBER,
        )
    } else {
        let (cache_lbl, _) = cache_summary(s.cache);
        let overrides = extra(&s.choices.extra).len();
        let detail = match overrides {
            0 => ui_format!("launcher.cache.no_overrides", cache_lbl = cache_lbl),
            _ => victory_core::plural_format!("launcher.cache.overrides", overrides, cache_lbl = cache_lbl),
        };
        (detail, DIM)
    };
    c.text(&detail, [area[0] + 18, area[1] + 34, area[2] - 26, area[3] - 34], 11, 400, detail_col, DT_WORDBREAK);
}

fn draw_play_hub(c: &Canvas, s: &State, a: &Assets) {
    // Balanced cinematic vignette over background.jpg so the centered emblem & skyline pop.
    let strip_y = 478;
    c.fill_rect_argb([0, TOP_H, WIDTH, strip_y - TOP_H], 0x420b0c0f);
    c.gradient_v_argb([0, TOP_H, WIDTH, 68], 0x700b0c0f, 0x000b0c0f);
    c.gradient_v_argb([0, 300, WIDTH, strip_y - 300], 0x000b0c0f, 0xe80b0c0f);

    // Optional compact NVIDIA WIP tactical notice bar centered near top.
    let has_nv_banner = s.choices.nvidia || s.gpu.as_ref().is_some_and(|g| g.vendor.is_nvidia());
    if has_nv_banner {
        let bw = 412;
        let banner = [(WIDTH - bw) / 2, 62, bw, 24];
        c.slate_panel(banner, 0xe412151c, BORDER_CRISP_ARGB);
        c.fill_rect_argb([banner[0], banner[1], 3, banner[3]], 0xff00_0000 | AMBER);
        c.text(
            tr("launcher.nvidia_gpu_support_is_wip_auto_compatibility_active"),
            [banner[0] + 8, banner[1], banner[2] - 12, banner[3]],
            10,
            700,
            AMBER,
            LINE | DT_CENTER,
        );
    }

    // Centered ReVIctory emblem (`assets/logo.png`) + crisp centered subtitle underneath.
    let (draw_w, draw_h) = if a.logo_w > 0 && a.logo_h > 0 {
        let w = 420i32;
        let h = ((a.logo_h as f64 * w as f64) / a.logo_w as f64).round() as i32;
        (w, h)
    } else {
        (420, 246)
    };
    let hero_top = if has_nv_banner { 98 } else { 64 };
    let hero_bot = strip_y - 44;
    let lx = (WIDTH - draw_w) / 2;
    let ly = hero_top + ((hero_bot - hero_top) - draw_h) / 2;
    c.image(a.logo, [lx, ly, draw_w, draw_h]);

    let target_name = if s.choices.series_s { "XBOX SERIES S" } else { "XBOX SERIES X" };
    let subtitle = ui_format!("launcher.runtime.subtitle", target_name = target_name);
    c.text(
        &subtitle,
        [80, ly + draw_h + 14, WIDTH - 160, 20],
        11,
        600,
        SUBTEXT,
        LINE | DT_CENTER,
    );

    // Full-width sharp hairline 4-column telemetry strip (`y = 478..572`, zero floating cards).
    let strip_h = DOCK_Y - strip_y;
    c.fill_rect_argb([0, strip_y, WIDTH, strip_h], 0xf00d0e12);
    c.line_argb(0, strip_y, WIDTH, strip_y, 1.0, 0xff272b34);

    // --- Column 1 (x = 0..336): SAVE PROFILE ---
    let manage_idx = WIDGETS.iter().position(|w| w.what == What::HomeProfileManage);
    let drop_idx = WIDGETS.iter().position(|w| w.what == What::HomeProfile);
    c.text(tr("launcher.profile.heading"), [22, strip_y + 12, 130, 16], 10, 700, DIM, LINE);
    let prof_meta = match active_profile(&s.choices, &s.profiles) {
        Some(p) if p.files > 0 => save_file_summary(p),
        _ => tr("launcher.empty_save").to_owned(),
    };
    c.text(&prof_meta, [118, strip_y + 12, 128, 16], 10, 600, FAINT, LINE);
    c.text(
        tr("launcher.manage"),
        [244, strip_y + 12, 70, 16],
        11,
        600,
        if s.hot == manage_idx { ACCENT_HOT } else { ACCENT },
        LINE | DT_RIGHT,
    );
    if let Some(di) = drop_idx {
        let dw = &WIDGETS[di];
        let open = s.open_dropdown.as_ref().is_some_and(|d| d.what == What::HomeProfile);
        let hot = s.hot == Some(di) || open;
        c.slate_panel(
            dw.at,
            if hot { PANEL_HOVER_ARGB } else { INPUT_BG_ARGB },
            if open { 0xff00_0000 | ACCENT } else if hot { BORDER_HOT_ARGB } else { BORDER_CRISP_ARGB },
        );
        let (all, at) = values_for(What::HomeProfile, &s.choices, &s.profiles);
        let label = all.get(at).map_or(tr("launcher.default"), String::as_str);
        c.text(label, [dw.at[0] + 10, dw.at[1], dw.at[2] - 32, dw.at[3]], 12, 600, INK, LINE);
        c.text(
            if open { "\u{25b4}" } else { "\u{25be}" },
            [dw.at[0] + dw.at[2] - 24, dw.at[1], 18, dw.at[3]],
            12,
            700,
            if hot { ACCENT } else { DIM },
            LINE | DT_CENTER,
        );
    }
    c.line_argb(336, strip_y, 336, DOCK_Y, 1.0, HAIRLINE_ARGB);

    // --- Column 2 (x = 336..682): DISPLAY & UPSCALING ---
    if let Some((n, w)) = WIDGETS.iter().enumerate().find(|(_, w)| w.what == What::HomeDisplayCard) {
        let hot = s.hot == Some(n);
        if hot {
            c.fill_rect_argb([w.at[0] + 1, w.at[1] + 1, w.at[2] - 2, w.at[3] - 2], 0xff14171f);
        }
        c.text(tr("launcher.display_and_upscaling.heading"), [w.at[0] + 22, w.at[1] + 14, 190, 16], 10, 700, DIM, LINE);
        c.text(tr("launcher.configure"), [w.at[0] + w.at[2] - 94, w.at[1] + 14, 72, 16], 11, 600, if hot { ACCENT } else { FAINT }, LINE | DT_RIGHT);

        let (out_w, out_h) = s.choices.effective_output();
        let (caps, cap_i) = values(What::Cap, &s.choices);
        let cap_lbl = caps.get(cap_i).map_or("30 fps", String::as_str);
        let res_line = if s.choices.ultrawide || victory_loader::resolution::is_non_16_9(out_w, out_h) {
            ui_format!("launcher.out_w_x_out_h_uw_cap_lbl", out_w = out_w, out_h = out_h, cap_lbl = cap_lbl)
        } else {
            format!("{out_w}\u{00d7}{out_h}  \u{00b7}  {cap_lbl}")
        };
        c.text(&res_line, [w.at[0] + 22, w.at[1] + 36, w.at[2] - 44, 22], 14, 700, INK, LINE);

        let fsr_on = s.choices.fsr != 0;
        let up_line = if s.choices.series_s && !fsr_on {
            tr("launcher.xbox_series_s_mode").to_owned()
        } else if !fsr_on {
            ui_format!("launcher.native_game_upscaler", if s.choices.ray_tracing { tr("launcher.ray_tracing") } else { "" })
        } else {
            let eng = if s.choices.nvidia && s.choices.dlss {
                "DLSS"
            } else if s.choices.fsr4 {
                "FSR 4"
            } else {
                "FSR 3.1"
            };
            let tier = match s.choices.fsr {
                1 => tr("launcher.quality"),
                2 => tr("common.balanced"),
                3 => tr("common.performance"),
                4 => tr("launcher.ultra_performance"),
                _ => tr("common.performance"),
            };
            let fg = if s.choices.framegen {
                match s.choices.dlss_fg {
                    2..=4 if s.choices.nvidia => ui_format!("launcher.framegen.multiplier", s.choices.dlss_fg),
                    _ if s.choices.framegen_3 => tr("launcher.fg_3_1").into(),
                    _ => tr("launcher.frame_gen").into(),
                }
            } else {
                String::new()
            };
            format!("{eng} {tier}{fg}{}", if s.choices.ray_tracing { " \u{00b7} RT" } else { "" })
        };
        c.text(&up_line, [w.at[0] + 22, w.at[1] + 61, w.at[2] - 44, 18], 11, 400, DIM, LINE);
    }
    c.line_argb(682, strip_y, 682, DOCK_Y, 1.0, HAIRLINE_ARGB);

    // --- Column 3 (x = 682..962): SHADER & PIPELINE CACHE ---
    if let Some((n, w)) = WIDGETS.iter().enumerate().find(|(_, w)| w.what == What::HomeHealthCard) {
        let hot = s.hot == Some(n);
        if hot {
            c.fill_rect_argb([w.at[0] + 1, w.at[1] + 1, w.at[2] - 2, w.at[3] - 2], 0xff14171f);
        }
        let exe_ok = Path::new(&s.choices.exe).is_file();
        let has_warn = !exe_ok || !matches!(s.cache, CacheHealth::Warm(_) | CacheHealth::Checking) || s.pagefile.needs_attention();
        c.text(tr("launcher.shader_and_cache"), [w.at[0] + 22, w.at[1] + 14, 150, 16], 10, 700, DIM, LINE);
        let action_hint = if !exe_ok {
            tr("launcher.browse.link")
        } else if s.pagefile.needs_attention() && matches!(s.cache, CacheHealth::Warm(_)) {
            tr("launcher.fix")
        } else {
            tr("launcher.inspect")
        };
        c.text(action_hint, [w.at[0] + w.at[2] - 86, w.at[1] + 14, 64, 16], 11, 600, if has_warn { AMBER } else if hot { GOOD } else { FAINT }, LINE | DT_RIGHT);

        let (headline, hcol) = if !exe_ok {
            (tr("launcher.game_executable_missing").to_owned(), AMBER)
        } else if !matches!(s.cache, CacheHealth::Warm(_) | CacheHealth::Checking) {
            cache_summary(s.cache)
        } else if s.pagefile.health() == PagefileHealth::Low {
            (ui_format!("launcher.low_pagefile", s.pagefile.live_gb_text()), AMBER)
        } else if s.pagefile.health() == PagefileHealth::PendingReboot {
            (tr("launcher.restart_windows_for_pagefile").to_owned(), AMBER)
        } else {
            cache_summary(s.cache)
        };
        c.text(&headline, [w.at[0] + 22, w.at[1] + 32, w.at[2] - 40, 35], 14, 700, hcol, DT_WORDBREAK);

        let mode_lbl = if s.choices.safe() { tr("launcher.safe_mode") } else { tr("launcher.fast_renderer.preset") };
        let sub_line = format!(
            "{mode_lbl}{}{}",
            if s.choices.skip_intro { tr("launcher.skip_intro") } else { "" },
            if s.choices.prepare { tr("launcher.auto_warm") } else { "" }
        );
        c.text(&sub_line, [w.at[0] + 22, w.at[1] + 69, w.at[2] - 40, 18], 11, 400, DIM, LINE);
    }
    c.line_argb(962, strip_y, 962, DOCK_Y, 1.0, HAIRLINE_ARGB);

    // --- Column 4 (x = 962..1152): BUILD TARGET ---
    c.text(tr("launcher.target"), [984, strip_y + 14, 146, 16], 10, 700, DIM, LINE);
    let console_lbl = if s.choices.series_s { "Xbox Series S" } else { "Xbox Series X" };
    c.text(console_lbl, [984, strip_y + 36, 146, 22], 14, 700, INK, LINE);
    let extra_tag = if s.choices.borderless { tr("launcher.borderless_f1") } else { tr("launcher.windowed_f1") };
    c.text(extra_tag, [984, strip_y + 61, 146, 18], 11, 400, DIM, LINE);

    // Solid bottom command bar (`y = DOCK_Y..HEIGHT`).
    c.fill_rect_argb([0, DOCK_Y, WIDTH, DOCK_H], DOCK_BAR_ARGB);
    c.line_argb(0, DOCK_Y, WIDTH, DOCK_Y, 1.0, HAIRLINE_ARGB);
    if let Some((n, w)) = WIDGETS.iter().enumerate().find(|(_, w)| w.what == What::HomeStatusArea) {
        draw_status_strip(c, s, n, w.at);
    }
    if let Some((n, w)) = WIDGETS.iter().enumerate().find(|(_, w)| w.what == What::HomePlay) {
        draw_play_button(c, s, n, w);
    }
}

/// Crisp single-line subtitle shown directly beneath wide single-column setting rows.
fn short_row_desc(what: What) -> Option<&'static str> {
    Some(match what {
        What::Resolution => tr("launcher.presentation_resolution_non_16_9_automatically_enables"),
        What::Ultrawide => tr("launcher.true_hor_camera_perspective_for_16_10_21_9_and_32_9"),
        What::Cap => tr("launcher.target_framerate_cap_synced_live_with_the_in_game_f1"),
        What::Borderless => tr("launcher.borderless_fullscreen_window_matching_your_desktop"),
        What::Console => tr("launcher.emulated_console_profile_internal_resolution_targets"),
        What::Fsr => tr("launcher.pc_upscaling_render_tier_nvidia_dlss_or_amd_fsr_in"),
        What::FsrVersion => tr("launcher.active_upscaling_backend_nvidia_dlss_via_streamline"),
        What::Framegen => tr("launcher.interpolates_generated_frames_between_real_frames"),
        What::FramegenVersion => tr("launcher.selects_dlss_frame_generation_2x_3x_4x_reflex_or_amd"),
        What::RayTracing => tr("launcher.enables_the_title_s_ray_traced_indirect_illumination"),
        What::PcQuality => tr("launcher.tuned_pc_high_quality_tiers_small_object_cull_1_35_and"),
        What::SkipIntro => tr("launcher.skips_only_the_4k_startup_intro_movie"),
        What::Prepare => tr("launcher.translates_shaders_and_warms_pipelines_before_launch"),
        _ => return None,
    })
}

fn draw_row_switch(c: &Canvas, w: &Widget, set: bool, on: bool, hot: bool) {
    let [x, y, wide, h] = w.at;
    if hot && on {
        c.fill_rect_argb([x - 8, y, wide + 16, h], PANEL_BG_ARGB);
    }
    c.line_argb(x, y + h, x + wide, y + h, 1.0, HAIRLINE_SOFT_ARGB);

    let fg = if !on { FAINT } else if hot { 0xffffff } else { INK };
    let desc = (h >= 50).then(|| short_row_desc(w.what)).flatten();
    if let Some(sub) = desc {
        c.text(tr(w.label), [x + 2, y + 7, wide - 120, 20], 13, 600, fg, LINE);
        c.text(sub, [x + 2, y + 28, wide - 120, 18], 11, 400, if on { DIM } else { FAINT }, LINE);
    } else {
        c.text(tr(w.label), [x + 2, y, wide - 112, h], 13, if hot && on { 600 } else { 400 }, fg, LINE);
    }

    // Sharp rectangular `OFF | ON` segmented toggle (`96 × 26`, 2px corner radius).
    let seg_w = 96;
    let seg_h = 26;
    let seg = [x + wide - seg_w, y + (h - seg_h) / 2, seg_w, seg_h];
    let half = seg_w / 2;
    let border = if !on { HAIRLINE_SOFT_ARGB } else if hot { BORDER_HOT_ARGB } else { BORDER_CRISP_ARGB };
    c.slate_panel(seg, INPUT_BG_ARGB, border);
    if set {
        let on_fill = if on { 0xff00_0000 | ACCENT } else { 0xff3b3526 };
        c.fill_rect_argb([seg[0] + half, seg[1] + 1, half - 1, seg_h - 2], on_fill);
    } else {
        let off_fill = if on { 0xff222733 } else { 0xff161922 };
        c.fill_rect_argb([seg[0] + 1, seg[1] + 1, half - 1, seg_h - 2], off_fill);
    }
    c.line_argb(seg[0] + half, seg[1] + 1, seg[0] + half, seg[1] + seg_h - 1, 1.0, HAIRLINE_ARGB);
    c.text(
        tr("common.toggle.off"),
        [seg[0], seg[1], half, seg_h],
        10,
        700,
        if !on { FAINT } else if !set { INK } else { FAINT },
        LINE | DT_CENTER,
    );
    c.text(
        tr("common.toggle.on"),
        [seg[0] + half, seg[1], half, seg_h],
        10,
        700,
        if !on { FAINT } else if set { INK_DARK } else { FAINT },
        LINE | DT_CENTER,
    );
}

fn draw_row_dropdown(c: &Canvas, w: &Widget, value: &str, on: bool, hot: bool, open: bool) {
    let [x, y, wide, h] = w.at;
    if (hot || open) && on {
        c.fill_rect_argb([x - 8, y, wide + 16, h], PANEL_BG_ARGB);
    }
    c.line_argb(x, y + h, x + wide, y + h, 1.0, HAIRLINE_SOFT_ARGB);

    let box_w = if wide >= 600 { 248 } else { 224 };
    let box_h = 30;
    let fg = if !on { FAINT } else if hot || open { 0xffffff } else { INK };
    let desc = (h >= 50).then(|| short_row_desc(w.what)).flatten();
    if let Some(sub) = desc {
        c.text(tr(w.label), [x + 2, y + 7, wide - box_w - 20, 20], 13, 600, fg, LINE);
        c.text(sub, [x + 2, y + 28, wide - box_w - 20, 18], 11, 400, if on { DIM } else { FAINT }, LINE);
    } else {
        c.text(tr(w.label), [x + 2, y, wide - box_w - 16, h], 13, if (hot || open) && on { 600 } else { 400 }, fg, LINE);
    }

    // Flat rectangular dropdown trigger on the right.
    let bx = [x + wide - box_w, y + (h - box_h) / 2, box_w, box_h];
    let bg = if !on {
        0xff0d0f14
    } else if open || hot {
        PANEL_HOVER_ARGB
    } else {
        INPUT_BG_ARGB
    };
    let border = if !on {
        HAIRLINE_SOFT_ARGB
    } else if open {
        0xff00_0000 | ACCENT
    } else if hot {
        BORDER_HOT_ARGB
    } else {
        BORDER_CRISP_ARGB
    };
    c.slate_panel(bx, bg, border);
    c.text(value, [bx[0] + 10, bx[1], bx[2] - 32, bx[3]], 12, 600, if on { INK } else { FAINT }, LINE);
    c.text(
        if open { "\u{25b4}" } else { "\u{25be}" },
        [bx[0] + bx[2] - 24, bx[1], 18, bx[3]],
        12,
        700,
        if !on { FAINT } else if open || hot { ACCENT } else { DIM },
        LINE | DT_CENTER,
    );
}

fn draw_button(c: &Canvas, w: &Widget, s: &State, on: bool, hot: bool) {
    let is_primary = w.what == What::ProfileNew;
    let is_danger = w.what == What::ProfileDelete;
    let is_active_preset = (w.what == What::PresetFast && !s.choices.safe()) || (w.what == What::Safe && s.choices.safe());
    let needs_action = on
        && ((w.what == What::Shaders && s.cache.needs_shaders())
            || (w.what == What::Warm && s.cache.needs_warm())
            || (w.what == What::ToolsPagefile && s.pagefile.needs_attention()));

    if w.what == What::AdvancedToggle {
        let bg = if hot { PANEL_HOVER_ARGB } else { PANEL_BG_ARGB };
        let border = if s.advanced_engine { 0xff00_0000 | ACCENT } else if hot { BORDER_HOT_ARGB } else { BORDER_CRISP_ARGB };
        c.slate_panel(w.at, bg, border);
        if s.advanced_engine {
            c.fill_rect_argb([w.at[0], w.at[1], 2, w.at[3]], 0xff00_0000 | ACCENT);
        }
        let chevron = if s.advanced_engine { "\u{25be}" } else { "\u{25b8}" };
        c.text(tr("launcher.individual_renderer_flags"), [w.at[0] + 12, w.at[1], w.at[2] - 40, w.at[3]], 12, 600, if hot || s.advanced_engine { INK } else { SUBTEXT }, LINE);
        c.text(chevron, [w.at[0] + w.at[2] - 28, w.at[1], 20, w.at[3]], 13, 700, if s.advanced_engine { ACCENT } else { DIM }, LINE | DT_CENTER);
        return;
    }

    if is_primary && on {
        let fill = if hot { ACCENT_HOT } else { ACCENT };
        c.round_argb(w.at, 2, 0xff00_0000 | fill);
        c.text(tr(w.label), w.at, 11, 700, INK_DARK, LINE | DT_CENTER);
        return;
    }

    let (fill, border, fg) = if !on {
        (0xff0d0f14, HAIRLINE_SOFT_ARGB, FAINT)
    } else if is_danger {
        if hot {
            (0xff00_0000 | CLOSE_HOT, 0xff00_0000 | DANGER_FG, INK)
        } else {
            (0x2200_0000 | CLOSE_HOT, 0xff00_0000 | CLOSE_HOT, DANGER_FG)
        }
    } else if is_active_preset {
        let col = if w.what == What::Safe { AMBER } else { GOOD };
        (if hot { 0x3000_0000 | col } else { 0x1c00_0000 | col }, 0xff00_0000 | col, col)
    } else if needs_action {
        if hot {
            (0xff00_0000 | ACCENT_HOT, 0xff00_0000 | ACCENT_HOT, INK_DARK)
        } else {
            (0x2000_0000 | ACCENT, 0xff00_0000 | ACCENT, ACCENT)
        }
    } else if hot {
        (PANEL_HOVER_ARGB, BORDER_HOT_ARGB, 0xffffff)
    } else {
        (PANEL_BG_ARGB, BORDER_CRISP_ARGB, INK)
    };
    c.slate_panel(w.at, fill, border);
    c.text(tr(w.label), w.at, 11, 700, fg, LINE | DT_CENTER);
}

fn draw_settings_help(c: &Canvas, s: &State, active_idx: Option<usize>) {
    c.line_argb(20, 264, 206, 264, 1.0, HAIRLINE_ARGB);
    let Some(wgt) = active_idx.and_then(|i| WIDGETS.get(i)) else {
        return;
    };
    let x = 20;
    let w = 186;
    let y = 278;
    c.fill_rect_argb([x, y + 3, 2, 12], 0xff00_0000 | ACCENT);
    c.text(&tr(wgt.label).to_ascii_uppercase(), [x + 8, y, w - 8, 18], 10, 700, ACCENT, LINE);
    c.text(tr(wgt.help), [x, y + 26, w, 194], 11, 400, SUBTEXT, DT_WORDBREAK);

    // Compact live metadata readout at the bottom of the left rail.
    let (k, v, col) = match wgt.what {
        What::Resolution | What::Ultrawide => {
            let (ow, oh) = s.choices.effective_output();
            (tr("launcher.aspect"), format!("{} ({:.2}:1)", aspect_label(ow, oh), ow as f64 / oh.max(1) as f64), GOOD)
        }
        What::Fsr | What::FsrVersion | What::Framegen | What::FramegenVersion => {
            if let Some((rw, rh)) = upscaler_render_size(s.choices.fsr, s.choices.effective_output()) {
                (tr("launcher.render"), format!("{rw}\u{00d7}{rh}"), GOOD)
            } else {
                (tr("launcher.sync"), tr("launcher.shared_with_f1_menu").into(), ACCENT)
            }
        }
        What::Threads => {
            let (thin, wide) = thread_counts(s.choices.threads);
            (tr("launcher.pool"), ui_format!("launcher.thin_thin_wide_wide_cpu", logical_cpus(), thin = thin, wide = wide), GOOD)
        }
        What::ToolsPagefile => (
            tr("common.active"),
            ui_format!("launcher.32_gb_rec", s.pagefile.live_gb_text()),
            if s.pagefile.needs_attention() { AMBER } else { GOOD },
        ),
        _ => (tr("launcher.shortcut"), tr("launcher.q_e_tabs_esc_home").into(), DIM),
    };
    c.line_argb(x, 512, x + w, 512, 1.0, HAIRLINE_SOFT_ARGB);
    c.text(k, [x, 520, w, 16], 10, 700, FAINT, LINE);
    c.text(&v, [x, 536, w, 18], 11, 600, col, LINE);
}

fn draw_settings(c: &Canvas, s: &State) {
    // Solid matte Tactical Slate stage + darker left navigation rail.
    c.fill_rect_argb([0, TOP_H, WIDTH, DOCK_Y - TOP_H], STAGE_BG_ARGB);
    c.fill_rect_argb([0, TOP_H, 226, DOCK_Y - TOP_H], SIDEBAR_BG_ARGB);
    c.line_argb(226, TOP_H, 226, DOCK_Y, 1.0, HAIRLINE_ARGB);

    c.text(tr("launcher.configuration"), [20, 62, 186, 16], 10, 700, FAINT, LINE);

    // Right-hand structured AAA video-menu content per sub-tab.
    match s.settings_sub {
        SettingsSub::Display => {
            c.text(tr("launcher.display_and_output.heading"), [260, 62, 360, 22], 12, 700, ACCENT, LINE);
            c.text(tr("launcher.presentation_resolution_hor_ultrawide_patch_and_frame"), [560, 62, 556, 22], 11, 400, DIM, LINE | DT_RIGHT);
            c.line_argb(260, 94, 1116, 94, 1.0, HAIRLINE_ARGB);

            // Clean 4-column live output summary strip at bottom of Display pane.
            let info_box = [260, 424, 856, 118];
            c.slate_panel(info_box, PANEL_BG_ARGB, HAIRLINE_ARGB);
            c.fill_rect_argb([info_box[0], info_box[1], 2, info_box[3]], 0xff00_0000 | ACCENT);
            c.text(tr("launcher.active_output_summary"), [info_box[0] + 16, info_box[1] + 12, 300, 16], 10, 700, DIM, LINE);
            c.line_argb(info_box[0] + 16, info_box[1] + 34, info_box[0] + info_box[2] - 16, info_box[1] + 34, 1.0, HAIRLINE_SOFT_ARGB);

            let (out_w, out_h) = s.choices.effective_output();
            let non_16_9 = victory_loader::resolution::is_non_16_9(out_w, out_h);
            let uw_on = s.choices.ultrawide || non_16_9;
            let render_str = if let Some((rw, rh)) = upscaler_render_size(s.choices.fsr, (out_w, out_h)) {
                format!("{rw}\u{00d7}{rh}")
            } else {
                tr("launcher.native_dynamic").into()
            };
            let cols = [
                (tr("launcher.output"), format!("{out_w}\u{00d7}{out_h}"), aspect_label(out_w, out_h), INK),
                (
                    tr("launcher.hor_patch"),
                    if uw_on { tr("launcher.active").into() } else { tr("common.off").into() },
                    if non_16_9 { tr("launcher.auto_enabled") } else if uw_on { tr("launcher.manual_override") } else { tr("launcher.16_9_stock") },
                    if uw_on { GOOD } else { DIM },
                ),
                (tr("launcher.render_target"), render_str, if s.choices.fsr != 0 { tr("launcher.upscaler_input") } else { tr("launcher.title_controlled") }, GOOD),
                (tr("launcher.shader_cache"), tr("launcher.no_rebuild").into(), tr("launcher.resolution_safe"), SUBTEXT),
            ];
            let col_w = info_box[2] / 4;
            for (i, (k, v, sub, col)) in cols.into_iter().enumerate() {
                let cx = info_box[0] + i as i32 * col_w;
                if i > 0 {
                    c.line_argb(cx, info_box[1] + 44, cx, info_box[1] + info_box[3] - 14, 1.0, HAIRLINE_SOFT_ARGB);
                }
                c.text(k, [cx + 16, info_box[1] + 44, col_w - 24, 16], 10, 700, FAINT, LINE);
                c.text(&v, [cx + 16, info_box[1] + 64, col_w - 24, 22], 14, 700, col, LINE);
                c.text(sub, [cx + 16, info_box[1] + 88, col_w - 24, 16], 11, 400, DIM, LINE);
            }
        }
        SettingsSub::Upscaling => {
            c.text(tr("launcher.upscaling_and_quality.heading"), [260, 62, 360, 22], 12, 700, ACCENT, LINE);
            c.text(tr("launcher.nvidia_dlss_amd_fsr_frame_generation_ray_tracing_and"), [520, 62, 596, 22], 11, 400, DIM, LINE | DT_RIGHT);
            c.line_argb(260, 94, 1116, 94, 1.0, HAIRLINE_ARGB);

            let sync_box = [260, 456, 856, 86];
            c.slate_panel(sync_box, PANEL_BG_ARGB, HAIRLINE_ARGB);
            c.fill_rect_argb([sync_box[0], sync_box[1], 2, sync_box[3]], 0xff00_0000 | ACCENT);
            c.text(tr("launcher.in_game_f1_overlay_sync"), [sync_box[0] + 16, sync_box[1] + 14, 300, 16], 10, 700, ACCENT, LINE);
            let sync_note = if s.choices.dlss {
                tr("launcher.nvidia_dlss_via_streamline_2_14_active_frame_cap")
            } else {
                tr("launcher.upscaler_tier_fsr_3_1_fsr_4_version_frame_generation")
            };
            c.text(sync_note, [sync_box[0] + 16, sync_box[1] + 36, sync_box[2] - 32, 38], 12, 400, SUBTEXT, DT_WORDBREAK);
        }
        SettingsSub::Engine => {
            c.text(tr("launcher.engine_and_memory.heading"), [260, 62, 340, 22], 12, 700, ACCENT, LINE);
            c.text(tr("launcher.renderer_presets_worker_threads_pagefile_health_and"), [520, 62, 596, 22], 11, 400, DIM, LINE | DT_RIGHT);
            c.line_argb(260, 94, 1116, 94, 1.0, HAIRLINE_ARGB);

            // Vertical divider between Engine column and Diagnostics column.
            c.line_argb(688, 108, 688, 544, 1.0, HAIRLINE_SOFT_ARGB);

            if !s.advanced_engine {
                let sum = [260, 318, 416, 160];
                c.slate_panel(sum, PANEL_BG_ARGB, HAIRLINE_ARGB);
                c.text(tr("launcher.active_engine_profile"), [sum[0] + 14, sum[1] + 12, 240, 16], 10, 700, DIM, LINE);
                c.line_argb(sum[0] + 14, sum[1] + 34, sum[0] + sum[2] - 14, sum[1] + 34, 1.0, HAIRLINE_SOFT_ARGB);
                let items = [
                    (tr("launcher.fast_renderer"), s.choices.fast),
                    (tr("launcher.larger_streaming_limits"), s.choices.stream),
                    (tr("launcher.software_page_table"), s.choices.soft),
                    (tr("launcher.extra_gpu_optimizations"), s.choices.gpu_opt),
                ];
                let mut ry = sum[1] + 42;
                for (name, on) in items {
                    c.fill_rect_argb([sum[0] + 16, ry + 7, 6, 6], 0xff00_0000 | if on { GOOD } else { FAINT });
                    c.text(name, [sum[0] + 30, ry, 250, 22], 12, 400, if on { INK } else { DIM }, LINE);
                    c.text(if on { tr("common.toggle.on") } else { tr("common.toggle.off") }, [sum[0] + 300, ry, 100, 22], 11, 700, if on { GOOD } else { FAINT }, LINE | DT_RIGHT);
                    ry += 27;
                }
            }

            // Live pagefile summary box (right column).
            let pf_box = [700, 220, 416, 62];
            let pf_warn = s.pagefile.needs_attention();
            c.slate_panel(pf_box, PANEL_BG_ARGB, if pf_warn { 0xff00_0000 | AMBER } else { HAIRLINE_ARGB });
            c.fill_rect_argb([pf_box[0], pf_box[1], 2, pf_box[3]], 0xff00_0000 | if pf_warn { AMBER } else { GOOD });
            let pf_status = match s.pagefile.health() {
                PagefileHealth::Ok => (tr("launcher.pagefile_ok_32_gb"), GOOD),
                PagefileHealth::PendingReboot => (tr("launcher.restart_windows_to_apply"), AMBER),
                PagefileHealth::Low => (tr("launcher.below_32_gb_recommended"), AMBER),
            };
            c.text(tr("launcher.windows_pagefile"), [pf_box[0] + 14, pf_box[1] + 10, 150, 16], 10, 700, DIM, LINE);
            c.text(pf_status.0, [pf_box[0] + 168, pf_box[1] + 10, pf_box[2] - 182, 16], 11, 700, pf_status.1, LINE | DT_RIGHT);
            let pf_detail = ui_format!(
                "launcher.active_ram_free_on",
                s.pagefile.live_gb_text(),
                pagefile::fmt_gb(s.pagefile.phys_mb),
                pagefile::fmt_gb(s.pagefile.free_mb),
                s.pagefile.drive
            );
            c.text(&pf_detail, [pf_box[0] + 14, pf_box[1] + 33, pf_box[2] - 28, 18], 11, 400, SUBTEXT, LINE);

            // Launch overrides EDIT frame (right column).
            c.text(tr("launcher.launch_overrides"), [700, 296, 416, 18], 10, 700, DIM, LINE);
            c.slate_panel([700, 318, 416, 36], INPUT_BG_ARGB, BORDER_CRISP_ARGB);
            c.text(tr("launcher.semicolon_separated_victory_variables_applied_over_all"), [700, 360, 416, 32], 11, 400, DIM, DT_WORDBREAK);

            if s.choices.nvidia || s.gpu.as_ref().is_some_and(|g| g.vendor.is_nvidia()) {
                let nv_box = [700, 406, 416, 68];
                c.slate_panel(nv_box, PANEL_BG_ARGB, 0xff00_0000 | AMBER);
                c.fill_rect_argb([nv_box[0], nv_box[1], 2, nv_box[3]], 0xff00_0000 | AMBER);
                c.text(tr("launcher.nvidia_compatibility_mode"), [nv_box[0] + 14, nv_box[1] + 10, nv_box[2] - 28, 16], 10, 700, AMBER, LINE);
                c.text(tr("launcher.enabled_automatically_on_nvidia_gpus_nvidia_support_is"), [nv_box[0] + 14, nv_box[1] + 29, nv_box[2] - 28, 32], 11, 400, SUBTEXT, DT_WORDBREAK);
            }
        }
        SettingsSub::Game => {
            c.text(tr("launcher.game_executable_and_startup"), [260, 62, 360, 22], 12, 700, ACCENT, LINE);
            let found = Path::new(&s.choices.exe).is_file();
            let (st_lbl, st_col) = if found { (tr("launcher.binary_verified"), GOOD) } else { (tr("launcher.not_selected"), AMBER) };
            c.slate_panel([982, 61, 134, 22], PANEL_BG_ARGB, 0xff00_0000 | st_col);
            c.text(st_lbl, [982, 61, 134, 22], 10, 700, st_col, LINE | DT_CENTER);
            c.line_argb(260, 94, 1116, 94, 1.0, HAIRLINE_ARGB);

            // Native EDIT frame for game exe path.
            c.slate_panel([260, 116, 732, 38], INPUT_BG_ARGB, BORDER_CRISP_ARGB);

            // Shaders & Pipeline Cache section.
            c.line_argb(260, 246, 1116, 246, 1.0, HAIRLINE_ARGB);
            c.text(tr("launcher.shaders_and_pipeline_cache"), [260, 262, 340, 20], 12, 700, ACCENT, LINE);
            let (csum, ccol) = cache_summary(s.cache);
            c.text(&csum, [610, 262, 506, 20], 12, 700, ccol, LINE | DT_RIGHT);

            let (sh_val, sh_sub, sh_col, pl_val, pl_sub, pl_col) = match s.cache {
                CacheHealth::Checking => (tr("launcher.checking").into(), tr("launcher.inspecting_cache_fingerprint").into(), SUBTEXT, tr("launcher.checking").into(), tr("launcher.counting_recorded_pipelines").into(), SUBTEXT),
                CacheHealth::Cold => (tr("launcher.not_translated").into(), tr("launcher.run_translate_shaders_first").into(), AMBER, tr("launcher.none_recorded").into(), tr("launcher.populates_after_first_play_or_warm_all").into(), DIM),
                CacheHealth::NeedsWork(cnt) | CacheHealth::Warm(cnt) => {
                    let (sv, ss, sc) = if cnt.shaders_fresh {
                        (ui_format!("launcher.cache.fresh_shaders", fmt_num(cnt.shaders_count)), tr("launcher.matches_current_renderer_flags").into(), GOOD)
                    } else if cnt.shaders_any {
                        (tr("launcher.rebuild_needed").into(), tr("launcher.renderer_settings_changed_since_last_build").into(), AMBER)
                    } else {
                        (tr("launcher.not_translated").into(), tr("launcher.run_translate_shaders_first").into(), AMBER)
                    };
                    let (pv, ps, pc) = if cnt.used_total == 0 {
                        (tr("launcher.none_recorded_yet").into(), tr("launcher.run_once_or_use_warm_all").into(), DIM)
                    } else if cnt.used_missing > 0 {
                        (ui_format!("launcher.to_warm", fmt_num(cnt.used_missing)), ui_format!("launcher.cache.recorded_pipelines", fmt_num(cnt.used_total)), AMBER)
                    } else {
                        (ui_format!("launcher.warm", fmt_num(cnt.used_total), fmt_num(cnt.used_total)), tr("launcher.ready_for_stutter_free_launch").into(), GOOD)
                    };
                    (sv, ss, sc, pv, ps, pc)
                }
            };
            let box_l = [260, 298, 418, 128];
            let box_r = [698, 298, 418, 128];
            for (bx, title, val, sub, col) in [
                (box_l, tr("launcher.translated_shaders"), sh_val, sh_sub, sh_col),
                (box_r, tr("launcher.used_pipelines"), pl_val, pl_sub, pl_col),
            ] {
                c.slate_panel(bx, PANEL_BG_ARGB, HAIRLINE_ARGB);
                c.fill_rect_argb([bx[0], bx[1], 2, bx[3]], 0xff00_0000 | col);
                c.text(title, [bx[0] + 18, bx[1] + 18, bx[2] - 32, 16], 10, 700, DIM, LINE);
                c.text(&val, [bx[0] + 18, bx[1] + 46, bx[2] - 32, 26], 16, 700, col, LINE);
                c.text(&sub, [bx[0] + 18, bx[1] + 84, bx[2] - 32, 20], 12, 400, SUBTEXT, LINE);
            }
        }
    }

    // Determine active widget for contextual help in the left rail.
    let active_idx = s
        .hot
        .filter(|&i| WIDGETS[i].scope == Scope::Settings(s.settings_sub))
        .or_else(|| s.selected.filter(|&i| WIDGETS[i].scope == Scope::Settings(s.settings_sub)))
        .or_else(|| first_inspectable(s.settings_sub));

    // Draw sub-nav items & visible controls on the active settings sub-tab.
    let mut choices_copy = s.choices.clone();
    let has_progress = s.progress.is_some();
    for (n, w) in WIDGETS.iter().enumerate() {
        if !widget_visible(w, s) {
            continue;
        }
        if !matches!(w.scope, Scope::Tab(Tab::Settings) | Scope::Settings(_)) {
            continue;
        }
        let on = usable(w.what, &s.choices, s.cache, has_progress);
        let hot = s.hot == Some(n);
        match w.kind {
            Kind::SubTab => {
                let selected = sub_of(w.what) == Some(s.settings_sub);
                let count = match w.what {
                    What::SubDisplay => "5",
                    What::SubUpscaling => "6",
                    What::SubEngine => "9",
                    What::SubGame => "6",
                    _ => "",
                };
                if selected {
                    c.fill_rect_argb(w.at, 0xff151922);
                    c.fill_rect_argb([w.at[0], w.at[1], 2, w.at[3]], 0xff00_0000 | ACCENT);
                    c.text(tr(w.label), [w.at[0] + 20, w.at[1], w.at[2] - 46, w.at[3]], 13, 600, INK, LINE);
                    c.text(count, [w.at[0] + w.at[2] - 34, w.at[1], 18, w.at[3]], 10, 700, ACCENT, LINE | DT_RIGHT);
                } else {
                    if hot {
                        c.fill_rect_argb(w.at, 0xff12151c);
                    }
                    c.text(tr(w.label), [w.at[0] + 20, w.at[1], w.at[2] - 46, w.at[3]], 13, 400, if hot { INK } else { SUBTEXT }, LINE);
                    c.text(count, [w.at[0] + w.at[2] - 34, w.at[1], 18, w.at[3]], 10, 600, FAINT, LINE | DT_RIGHT);
                }
            }
            Kind::Switch => {
                let set = switch_of(w.what, &mut choices_copy).is_some_and(|b| *b);
                draw_row_switch(c, w, set, on, hot);
            }
            Kind::Dropdown => {
                let (all, at) = values_for(w.what, &s.choices, &s.profiles);
                let val = all.get(at).map_or("", String::as_str);
                let open = s.open_dropdown.as_ref().is_some_and(|d| d.what == w.what);
                draw_row_dropdown(c, w, val, on, hot, open);
            }
            Kind::Button => draw_button(c, w, s, on, hot),
            _ => {}
        }
    }

    draw_settings_help(c, s, active_idx);
}

fn profile_row_rect(visible_idx: usize) -> [i32; 4] {
    [PROF_LIST_X, PROF_LIST_Y + visible_idx as i32 * (PROF_ROW_H + PROF_ROW_GAP), PROF_LIST_W, PROF_ROW_H]
}

fn profile_row_at(s: &State, x: i32, y: i32) -> Option<usize> {
    if s.tab != Tab::Profiles || s.profiles.is_empty() {
        return None;
    }
    let count = s.profiles.len().saturating_sub(s.profile_scroll).min(PROF_VISIBLE_ROWS);
    for vis in 0..count {
        let [rx, ry, rw, rh] = profile_row_rect(vis);
        if (rx..rx + rw).contains(&x) && (ry..ry + rh).contains(&y) {
            return Some(s.profile_scroll + vis);
        }
    }
    None
}

fn draw_profiles(c: &Canvas, s: &State) {
    c.fill_rect_argb([0, TOP_H, WIDTH, DOCK_Y - TOP_H], STAGE_BG_ARGB);

    c.text(tr("launcher.save_profiles"), [76, 66, 360, 22], 13, 700, ACCENT, LINE);
    c.text(
        tr("launcher.isolated_save_folders_for_separate_runs_or_testing"),
        [76, 90, 780, 18],
        12,
        400,
        DIM,
        LINE,
    );
    c.line_argb(76, 114, 1076, 114, 1.0, HAIRLINE_ARGB);

    // Scrollable sharp profile rows.
    let active_name = profiles::display_name(&s.choices.save_profile);
    let visible = s.profiles.len().saturating_sub(s.profile_scroll).min(PROF_VISIBLE_ROWS);
    for vis in 0..visible {
        let idx = s.profile_scroll + vis;
        let p = &s.profiles[idx];
        let is_active = p.name.eq_ignore_ascii_case(&active_name);
        let hot = s.hot_profile_row == Some(idx);
        let r = profile_row_rect(vis);
        let bg = if is_active {
            0xff161a24
        } else if hot {
            PANEL_HOVER_ARGB
        } else {
            PANEL_BG_ARGB
        };
        let border = if is_active {
            BORDER_HOT_ARGB
        } else if hot {
            BORDER_CRISP_ARGB
        } else {
            HAIRLINE_ARGB
        };
        c.slate_panel(r, bg, border);
        if is_active {
            c.fill_rect_argb([r[0], r[1], 3, r[3]], 0xff00_0000 | ACCENT);
        }

        // Sharp rectangular initial badge.
        let av = [r[0] + 14, r[1] + 10, 36, 36];
        c.slate_panel(av, if is_active { 0xff00_0000 | ACCENT } else { INPUT_BG_ARGB }, if is_active { 0xff00_0000 | ACCENT } else { BORDER_CRISP_ARGB });
        let initial = profile_label(&p.name).chars().next().unwrap_or('P').to_ascii_uppercase().to_string();
        c.text(&initial, av, 14, 700, if is_active { INK_DARK } else { INK }, LINE | DT_CENTER);

        // Name + sharp status tags.
        c.text(profile_label(&p.name), [r[0] + 64, r[1] + 9, 320, 20], 14, 700, INK, LINE);
        let mut bx = r[0] + 64 + (profile_label(&p.name).len() as i32 * 8 + 16).min(240);
        if is_active {
            let chip = [bx, r[1] + 10, 62, 18];
            c.slate_panel(chip, 0x2000_0000 | GOOD, 0xff00_0000 | GOOD);
            c.text(tr("common.active"), chip, 9, 700, GOOD, LINE | DT_CENTER);
            bx += 70;
        }
        if p.is_default {
            let chip = [bx, r[1] + 10, 76, 18];
            c.slate_panel(chip, INPUT_BG_ARGB, BORDER_CRISP_ARGB);
            c.text(tr("launcher.protected"), chip, 9, 600, DIM, LINE | DT_CENTER);
        }

        // Subtitle with gamertag + save count/size.
        let save_desc = if p.files == 0 {
            tr("launcher.empty_new_game").to_owned()
        } else {
            save_file_summary(p)
        };
        let sub = ui_format!("launcher.in_game_save_desc", p.gamertag, save_desc = save_desc);
        c.text(&sub, [r[0] + 64, r[1] + 31, 600, 18], 11, 400, SUBTEXT, LINE);

        // Right-side indicator.
        c.text(
            if is_active { tr("launcher.selected.badge") } else { tr("launcher.click_to_switch") },
            [r[0] + r[2] - 150, r[1], 134, r[3]],
            10,
            700,
            if is_active { ACCENT } else if hot { INK } else { FAINT },
            LINE | DT_RIGHT,
        );
    }

    if s.profiles.len() > PROF_VISIBLE_ROWS {
        let hint = ui_format!(
            "launcher.showing_of_profiles_scroll_wheel_to_browse",
            s.profile_scroll + 1,
            (s.profile_scroll + visible).min(s.profiles.len()),
            s.profiles.len()
        );
        c.text(&hint, [76, 446, 1000, 18], 11, 400, DIM, LINE | DT_CENTER);
    }

    // Bottom selected profile action bar.
    let bar = [76, 480, 1000, 62];
    c.slate_panel(bar, SIDEBAR_BG_ARGB, HAIRLINE_ARGB);
    if let Some(p) = active_profile(&s.choices, &s.profiles) {
        c.text(&ui_format!("launcher.selected", profile_label(&p.name)), [bar[0] + 18, bar[1] + 11, 420, 18], 13, 700, INK, LINE);
        let storage = if p.is_default {
            tr("launcher.legacy_saves_folder_protected")
        } else {
            tr("launcher.isolated_save_profiles_folder")
        };
        c.text(storage, [bar[0] + 18, bar[1] + 33, 420, 16], 11, 400, DIM, LINE);
    }

    // Draw Profile action buttons.
    let has_progress = s.progress.is_some();
    for (n, w) in WIDGETS.iter().enumerate() {
        if w.scope != Scope::Tab(Tab::Profiles) {
            continue;
        }
        let on = usable(w.what, &s.choices, s.cache, has_progress);
        draw_button(c, w, s, on, s.hot == Some(n));
    }
}

fn draw_bottom_dock(c: &Canvas, s: &State) {
    c.fill_rect_argb([0, DOCK_Y, WIDTH, DOCK_H], DOCK_BAR_ARGB);
    c.line_argb(0, DOCK_Y, WIDTH, DOCK_Y, 1.0, HAIRLINE_ARGB);

    if let Some((n, w)) = WIDGETS.iter().enumerate().find(|(_, w)| w.what == What::DockStatusArea) {
        draw_status_strip(c, s, n, w.at);
    }
    if let Some((n, w)) = WIDGETS.iter().enumerate().find(|(_, w)| w.what == What::DockPlay) {
        draw_play_button(c, s, n, w);
    }
}

fn draw_dropdown_popup(c: &Canvas, d: &OpenDropdown) {
    // Crisp Tactical Slate dropdown menu with subtle drop shadow & 1px amber border.
    let shadow = [d.popup_rect[0] - 1, d.popup_rect[1] + 3, d.popup_rect[2] + 2, d.popup_rect[3] + 3];
    c.round_argb(shadow, 2, 0x80050608);
    c.slate_panel(d.popup_rect, DROPDOWN_BG_ARGB, 0xff00_0000 | ACCENT);

    let vis = d.visible_count();
    for row_i in 0..vis {
        let idx = d.scroll + row_i;
        let Some(label) = d.items.get(idx) else { break };
        let item_rect = [
            d.popup_rect[0] + 4,
            d.popup_rect[1] + DROP_PAD + row_i as i32 * DROP_ITEM_H,
            d.popup_rect[2] - 8,
            DROP_ITEM_H - 2,
        ];
        let is_sel = idx == d.selected;
        let is_hot = d.hot_item == Some(idx);
        if is_hot {
            c.fill_rect_argb(item_rect, 0xff1e2432);
        } else if is_sel {
            c.fill_rect_argb(item_rect, 0xff171b24);
        }
        if is_sel {
            c.fill_rect_argb([item_rect[0], item_rect[1] + 3, 2, item_rect[3] - 6], 0xff00_0000 | ACCENT);
        }
        let fg = if is_hot || is_sel { INK } else { SUBTEXT };
        c.text(label, [item_rect[0] + 12, item_rect[1], item_rect[2] - 20, item_rect[3]], 12, if is_sel { 700 } else { 400 }, fg, LINE);
    }

    // Minimal rectangular scrollbar thumb when list exceeds visible height.
    if d.items.len() > vis {
        let track_x = d.popup_rect[0] + d.popup_rect[2] - 4;
        let track_y = d.popup_rect[1] + DROP_PAD;
        let track_h = d.popup_rect[3] - DROP_PAD * 2;
        let thumb_h = ((track_h as f64 * vis as f64) / d.items.len() as f64).round().max(18.0) as i32;
        let max_s = d.max_scroll().max(1);
        let thumb_y = track_y + ((track_h - thumb_h) as f64 * d.scroll as f64 / max_s as f64).round() as i32;
        c.fill_rect_argb([track_x, thumb_y, 2, thumb_h], 0xff5a6375);
    }
}

fn draw(c: &Canvas, s: &State) {
    let a = assets();
    if s.tab == Tab::Play && a.background != 0 {
        c.image(a.background, [0, 0, WIDTH, HEIGHT]);
    } else {
        c.fill_rect_argb([0, 0, WIDTH, HEIGHT], 0xff00_0000 | STAGE_RGB);
    }

    match s.tab {
        Tab::Play => draw_play_hub(c, s, a),
        Tab::Settings => {
            draw_settings(c, s);
            draw_bottom_dock(c, s);
        }
        Tab::Profiles => {
            draw_profiles(c, s);
            draw_bottom_dock(c, s);
        }
    }

    draw_top_bar(c, s);

    if let Some(drop) = &s.open_dropdown {
        draw_dropdown_popup(c, drop);
    }

    // Crisp 1px outer border around the frameless window.
    c.stroke_round_argb([0, 0, WIDTH - 1, HEIGHT - 1], 0, 1.0, 0xff292d36);
}

fn paint(window: HWND) {
    let mut p = PAINTSTRUCT::default();
    // SAFETY: one off-screen painting of our window, blitted once to prevent flicker.
    unsafe {
        let dc = BeginPaint(window, &mut p);
        let (w, h) = (px(WIDTH), px(HEIGHT));
        let memory = CreateCompatibleDC(dc);
        let bitmap = CreateCompatibleBitmap(dc, w, h);
        let old = SelectObject(memory, bitmap);
        let night = CreateSolidBrush(colour(NIGHT_RGB));
        FillRect(memory, &RECT { left: 0, top: 0, right: w, bottom: h }, night);
        DeleteObject(night);
        SetBkMode(memory, TRANSPARENT as i32);
        let mut graphics = null_mut();
        if GdipCreateFromHDC(memory, &mut graphics) == Ok {
            GdipSetSmoothingMode(graphics, SmoothingModeAntiAlias);
            GdipSetInterpolationMode(graphics, InterpolationModeHighQualityBicubic);
            let canvas = Canvas { graphics, dc: memory };
            with(|s| draw(&canvas, s));
            GdipDeleteGraphics(graphics);
        }
        BitBlt(dc, 0, 0, w, h, memory, 0, 0, SRCCOPY);
        SelectObject(memory, old);
        DeleteObject(bitmap);
        DeleteDC(memory);
        EndPaint(window, &p);
    }
}

fn again(window: HWND) {
    // SAFETY: our window.
    unsafe { InvalidateRect(window, null(), 0) };
}

fn sync_edits(window: HWND, tab: Tab, sub: SettingsSub) {
    // SAFETY: child EDIT controls of our window; only shown on the sub-tab that hosts them.
    unsafe {
        let exe = GetDlgItem(window, EXE);
        let extra = GetDlgItem(window, EXTRA);
        if !exe.is_null() {
            ShowWindow(exe, if tab == Tab::Settings && sub == SettingsSub::Game { SW_SHOW } else { SW_HIDE });
        }
        if !extra.is_null() {
            ShowWindow(extra, if tab == Tab::Settings && sub == SettingsSub::Engine { SW_SHOW } else { SW_HIDE });
        }
    }
}

fn flush_extra_if_leaving_engine(window: HWND, was_engine: bool) {
    if !was_engine {
        return;
    }
    let typed = text(window, EXTRA).trim().to_owned();
    let changed = with(|s| {
        if s.choices.extra != typed {
            s.choices.extra = typed;
            true
        } else {
            false
        }
    })
    .unwrap_or(false);
    if changed {
        refresh_cache(window);
    }
}

fn switch_tab(window: HWND, tab: Tab) {
    let was_engine = with(|s| s.tab == Tab::Settings && s.settings_sub == SettingsSub::Engine).unwrap_or(false);
    let sub = with(|s| {
        if s.tab == tab {
            return None;
        }
        s.tab = tab;
        s.hot = None;
        s.hot_profile_row = None;
        s.open_dropdown = None;
        if tab == Tab::Settings {
            s.selected = first_inspectable(s.settings_sub);
        }
        Some(s.settings_sub)
    })
    .flatten();
    if let Some(sub) = sub {
        flush_extra_if_leaving_engine(window, was_engine);
        sync_edits(window, tab, sub);
        // SAFETY: return focus to main window so Q/E/Enter/Esc keep working cleanly.
        unsafe { SetFocus(window) };
        again(window);
    }
}

fn switch_settings_sub(window: HWND, sub: SettingsSub) {
    let was_engine = with(|s| s.tab == Tab::Settings && s.settings_sub == SettingsSub::Engine).unwrap_or(false);
    let changed = with(|s| {
        if s.tab == Tab::Settings && s.settings_sub == sub {
            return false;
        }
        s.tab = Tab::Settings;
        s.settings_sub = sub;
        s.hot = None;
        s.open_dropdown = None;
        s.selected = first_inspectable(sub);
        true
    })
    .unwrap_or(false);
    if changed {
        flush_extra_if_leaving_engine(window, was_engine && sub != SettingsSub::Engine);
        sync_edits(window, Tab::Settings, sub);
        // SAFETY: keep keyboard shortcuts active.
        unsafe { SetFocus(window) };
        again(window);
    }
}

fn text(window: HWND, id: i32) -> String {
    let mut buffer = vec![0u16; 4096];
    // SAFETY: a control of our window, and the buffer's length.
    let n = unsafe { GetWindowTextW(GetDlgItem(window, id), buffer.as_mut_ptr(), buffer.len() as i32) };
    String::from_utf16_lossy(&buffer[..n.max(0) as usize])
}

fn set_text(window: HWND, id: i32, text: &str) {
    // SAFETY: a control of our window, a NUL-terminated text.
    unsafe { SetWindowTextW(GetDlgItem(window, id), wide(text).as_ptr()) };
}

pub(super) fn job_started(window: HWND, job: Job) {
    with(|s| s.status = Status::Running(job));
    again(window);
}

fn status(window: HWND, message: impl Into<Message>) {
    with(|s| s.status = Status::Notice(message.into()));
    again(window);
}

pub(super) fn progress(window: HWND, p: Option<Progress>) {
    with(|s| s.progress = p);
    again(window);
}

pub(super) fn cache_updated(window: HWND, health: CacheHealth) {
    with(|s| s.cache = health);
    again(window);
}

fn refresh_cache(window: HWND) {
    with(|s| s.cache = CacheHealth::Checking);
    again(window);
    probe_cache(window, chosen(window));
}

pub(super) fn say(window: HWND, text: &str) {
    message_box(window, text, "ReVIctory", MB_OK | MB_ICONWARNING);
}

pub(super) fn hide(window: HWND) {
    // SAFETY: our window.
    unsafe { ShowWindow(window, SW_HIDE) };
}

pub(super) fn done(window: HWND, code: u32, job: Job) {
    // SAFETY: a message to our window (gone: not delivered).
    unsafe { PostMessageW(window, DONE, code as WPARAM, job as LPARAM) };
}

fn chosen(window: HWND) -> Choices {
    let (exe, extra) = (text(window, EXE), text(window, EXTRA));
    with(|s| {
        s.choices.exe = exe.trim().trim_matches('"').to_owned();
        s.choices.extra = extra.trim().to_owned();
        s.choices.clone()
    })
    .unwrap_or_default()
}

fn show(window: HWND, c: Choices) {
    set_text(window, EXE, &c.exe);
    set_text(window, EXTRA, &c.extra);
    with(|s| s.choices = c);
    again(window);
}

fn browse(window: HWND) {
    let mut file = vec![0u16; 1024];
    let game_filter = ui_format!("launcher.the_game_title", TITLE = TITLE);
    let programs = tr("launcher.programs");
    let filter = wide(&format!("{game_filter}\0{TITLE}\0{programs}\0*.exe\0"));
    let mut dialog = OPENFILENAMEW {
        lStructSize: size_of::<OPENFILENAMEW>() as u32,
        hwndOwner: window,
        lpstrFilter: filter.as_ptr(),
        lpstrFile: file.as_mut_ptr(),
        nMaxFile: file.len() as u32,
        Flags: OFN_FILEMUSTEXIST | OFN_HIDEREADONLY | OFN_NOCHANGEDIR,
        ..Default::default()
    };
    // SAFETY: a filled description whose buffers outlive the call.
    if unsafe { GetOpenFileNameW(&mut dialog) } != 0 {
        let n = file.iter().position(|&c| c == 0).unwrap_or(0);
        let picked = String::from_utf16_lossy(&file[..n]);
        set_text(window, EXE, &picked);
        with(|s| {
            s.choices.exe = picked;
        });
        refresh_profiles(window);
        refresh_cache(window);
        again(window);
    }
}

/// The visible widget at `(x, y)` (96-DPI logical coordinates) for `s`.
fn under(s: &State, x: i32, y: i32) -> Option<usize> {
    WIDGETS.iter().position(|w| {
        widget_visible(w, s) && (w.at[0]..w.at[0] + w.at[2]).contains(&x) && (w.at[1]..w.at[1] + w.at[3]).contains(&y)
    })
}

fn open_pagefile_helper(window: HWND) {
    let info = with(|s| {
        s.pagefile = pagefile::probe();
        s.pagefile.clone()
    });
    let Some(info) = info else { return };
    let msg = pagefile::assist(window, &info);
    let refreshed = pagefile::probe();
    with(|s| {
        s.pagefile = refreshed;
        if let Some(m) = msg {
            s.status = Status::Notice(m.into());
        }
    });
    again(window);
}

fn start_agility_install(window: HWND) {
    if BUSY.swap(true, Ordering::AcqRel) {
        return;
    }
    status(window, message_format!("launcher.agility.downloading", agility::SDK_VERSION));
    let hwnd = window as usize;
    std::thread::spawn(move || {
        let res = agility::download_and_install();
        *AGILITY_RESULT.lock().unwrap_or_else(|e| e.into_inner()) = Some(res);
        // SAFETY: posts completion back to our launcher window.
        unsafe { PostMessageW(hwnd as HWND, AGILITY_DONE, 0, 0) };
    });
}

fn apply_dropdown_choice(window: HWND, what: What, idx: usize) {
    if what == What::Language {
        let Some(&next) = Language::ALL.get(idx) else { return };
        if let Some(Err(e)) = with(|s| s.select_language(next, set_language)) {
            say(window, &ui_format!("launcher.language.save_failed", e = e));
        }
        again(window);
        return;
    }
    let save_now = with(|s| {
        choose_for(what, idx, &mut s.choices, &s.profiles);
        s.open_dropdown = None;
        if what == What::HomeProfile {
            let active = profiles::display_name(&s.choices.save_profile);
            s.status = Status::Notice(message_format!("launcher.active_save_profile", profile_label(&active)));
            Some(s.choices.clone())
        } else {
            None
        }
    })
    .flatten();
    if let Some(c) = save_now {
        let _ = keep(&c);
    }
    again(window);
}

fn pressed(window: HWND, n: usize, back: bool) {
    let w = &WIDGETS[n];
    if !with(|s| usable(w.what, &s.choices, s.cache, s.progress.is_some())).unwrap_or(false) {
        return;
    }
    match w.kind {
        Kind::Tab => {
            if let Some(tab) = tab_of(w.what) {
                switch_tab(window, tab);
            }
            return;
        }
        Kind::SubTab => {
            if let Some(sub) = sub_of(w.what) {
                switch_settings_sub(window, sub);
            }
            return;
        }
        Kind::GpuPill => {
            let switched = with(|s| {
                s.open_dropdown = None;
                if s.gpus.len() < 2 {
                    return None;
                }
                let cur = s
                    .gpu
                    .as_ref()
                    .and_then(|g| {
                        s.gpus
                            .iter()
                            .position(|a| a.name == g.name && a.vendor_id == g.vendor_id && a.device_id == g.device_id)
                    })
                    .unwrap_or(0);
                let len = s.gpus.len();
                let next_i = if back { (cur + len - 1) % len } else { (cur + 1) % len };
                let next = s.gpus[next_i].clone();
                s.gpu = Some(next.clone());
                s.choices.adapter = next.name.clone();
                s.choices.apply_vendor_defaults(next.vendor);
                let vram_gb = (next.vram_mb + 512) / 1024;
                s.status = Status::Notice(if vram_gb > 0 {
                    message_format!("launcher.selected_gpu_vram_gb_gb_vendor_defaults_applied", next.name, vram_gb = vram_gb)
                } else {
                    message_format!("launcher.selected_gpu_vendor_defaults_applied", next.name)
                });
                Some(s.choices.clone())
            })
            .flatten();
            if let Some(c) = switched {
                let _ = keep(&c);
                refresh_cache(window);
                again(window);
            }
            return;
        }
        Kind::WinBtn => {
            // SAFETY: our own window.
            unsafe {
                match w.what {
                    What::Minimize => {
                        ShowWindow(window, SW_MINIMIZE);
                    }
                    What::Close => {
                        PostMessageW(window, WM_CLOSE, 0, 0);
                    }
                    _ => {}
                }
            }
            return;
        }
        Kind::HomeCardLink => {
            switch_tab(window, Tab::Profiles);
            return;
        }
        Kind::HomeCard => {
            match w.what {
                What::HomeDisplayCard => switch_settings_sub(window, SettingsSub::Display),
                What::HomeHealthCard => {
                    let missing = with(|s| !Path::new(&s.choices.exe).is_file()).unwrap_or(false);
                    if missing {
                        browse(window);
                    } else if with(|s| matches!(s.cache, CacheHealth::Warm(_)) && s.pagefile.needs_attention()).unwrap_or(false) {
                        open_pagefile_helper(window);
                    } else {
                        switch_settings_sub(window, SettingsSub::Game);
                    }
                }
                _ => {}
            }
            return;
        }
        Kind::BottomLink => {
            if with(|s| s.progress.is_some()).unwrap_or(false) {
                return;
            }
            let missing = with(|s| !Path::new(&s.choices.exe).is_file()).unwrap_or(false);
            if missing {
                browse(window);
            } else if with(|s| matches!(s.cache, CacheHealth::Warm(_)) && s.pagefile.needs_attention()).unwrap_or(false) {
                open_pagefile_helper(window);
            } else {
                switch_settings_sub(window, SettingsSub::Game);
            }
            return;
        }
        Kind::Dropdown | Kind::CompactDropdown => {
            if back {
                // Right-click quick-steps backward.
                let next_idx = with(|s| {
                    let (all, at) = values_for(w.what, &s.choices, &s.profiles);
                    let len = all.len().max(1);
                    (at + len - 1) % len
                })
                .unwrap_or(0);
                apply_dropdown_choice(window, w.what, next_idx);
                return;
            }
            with(|s| {
                if w.what != What::Language {
                    s.selected = Some(n);
                }
                if s.open_dropdown.as_ref().is_some_and(|d| d.what == w.what) {
                    s.open_dropdown = None;
                } else {
                    s.open_dropdown = build_dropdown(w, s);
                }
            });
            again(window);
            return;
        }
        Kind::Switch => {
            with(|s| {
                s.selected = Some(n);
                s.open_dropdown = None;
                if let Some(b) = switch_of(w.what, &mut s.choices) {
                    *b = !*b;
                }
            });
            if matches!(w.what, What::Fast | What::GpuOpt) {
                refresh_cache(window);
            }
        }
        Kind::Button => {
            with(|s| s.open_dropdown = None);
            act(window, w.what);
        }
    }
    again(window);
}

fn open_folder_in_explorer(window: HWND, dir: &Path, label: Message) {
    if let Err(e) = std::fs::create_dir_all(dir) {
        say(window, &ui_format!("launcher.folder.create_error", dir.display(), label = label, e = e));
        return;
    }
    let path = dir.to_string_lossy().replace('/', "\\");
    let path = path.strip_prefix(r"\\?\").unwrap_or(&path);
    let verb = wide("open");
    let target = wide(path);
    // SAFETY: STA COM init + standard Win32 ShellExecuteW on an existing directory.
    let rc = unsafe {
        let _ = CoInitializeEx(null(), (COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) as u32);
        ShellExecuteW(window, verb.as_ptr(), target.as_ptr(), null(), null(), SW_SHOWNORMAL) as isize
    };
    if rc > 32 {
        status(window, message_format!("launcher.opened_label_folder_path", label = label, path = path));
        return;
    }
    match std::process::Command::new("explorer.exe").arg(path).spawn() {
        Result::Ok(_) => status(window, message_format!("launcher.opened_label_folder_path", label = label, path = path)),
        Err(e) => say(window, &ui_format!("launcher.folder.open_error", label = label, path = path, rc = rc, e = e)),
    }
}

fn open_logs_folder(window: HWND) {
    let logs = match home() {
        Result::Ok(h) => h.join("logs"),
        Err(e) => {
            say(window, &ui_format!("launcher.logs.directory_missing", e = e));
            return;
        }
    };
    open_folder_in_explorer(window, &logs, "launcher.logs".into());
}

fn refresh_profiles(window: HWND) {
    let exe = with(|s| s.choices.exe.clone()).unwrap_or_default();
    let (title_dir, list) = load_save_profiles(&exe);
    with(|s| {
        s.title_data_dir = title_dir;
        if !profiles::is_default_name(&s.choices.save_profile)
            && !list.iter().any(|p| p.name.eq_ignore_ascii_case(&s.choices.save_profile))
        {
            s.choices.save_profile.clear();
        }
        s.profiles = list;
        let max_s = s.profiles.len().saturating_sub(PROF_VISIBLE_ROWS);
        s.profile_scroll = s.profile_scroll.min(max_s);
    });
    again(window);
}

fn require_title_data_dir(window: HWND) -> Option<PathBuf> {
    refresh_profiles(window);
    let dir = with(|s| s.title_data_dir.clone()).flatten();
    if dir.is_none() {
        say(
            window,
            &ui_format!("launcher.profile.select_game_first", TITLE = TITLE),
        );
    }
    dir
}

fn create_save_profile(window: HWND, duplicate: bool) {
    let Some(title_dir) = require_title_data_dir(window) else { return };
    let (existing, active_name) = with(|s| {
        let names = s.profiles.iter().map(|p| p.name.clone()).collect::<Vec<_>>();
        let active = profiles::display_name(&s.choices.save_profile);
        (names, active)
    })
    .unwrap_or_else(|| (Vec::new(), profiles::DEFAULT_NAME.to_owned()));

    let (title, subtitle, initial, copy_label, copy_default) = if duplicate {
        let suggested = {
            let base = if active_name.len() + 5 <= profiles::MAX_NAME_LEN {
                format!("{active_name} Copy")
            } else {
                "Profile Copy".to_owned()
            };
            if existing.iter().any(|p| p.eq_ignore_ascii_case(&base)) {
                String::new()
            } else {
                base
            }
        };
        (
            tr("launcher.duplicate_save_profile"),
            ui_format!("launcher.copy_all_saves_from_active_name_into_a_new_profile", active_name = profile_label(&active_name)),
            suggested,
            None,
            true,
        )
    } else {
        (
            tr("launcher.new_save_profile"),
            tr("launcher.create_a_separate_save_profile_default_saves_stay").to_owned(),
            String::new(),
            Some(ui_format!("launcher.copy_current_saves_from_active_name", active_name = profile_label(&active_name))),
            false,
        )
    };

    let Some(res) = profile_dialog::prompt(
        window,
        title,
        &subtitle,
        &initial,
        existing,
        copy_label.as_deref(),
        copy_default,
        tr("launcher.create"),
    ) else {
        return;
    };

    let copy_from = (duplicate || res.copy_current).then_some(active_name.as_str());
    match profiles::create(&title_dir, &res.name, copy_from) {
        Result::Ok(created) => {
            let saved = with(|s| {
                s.choices.save_profile = created.name.clone();
                s.status = Status::Notice(if copy_from.is_some() {
                    message_format!("launcher.created_copied_from_active_name", created.name, active_name = profile_label(&active_name))
                } else {
                    message_format!("launcher.created_empty_save_profile", created.name)
                });
                s.choices.clone()
            });
            refresh_profiles(window);
            if let Some(c) = saved {
                let _ = keep(&c);
            }
        }
        Err(e) => say(window, &e),
    }
}

fn rename_save_profile(window: HWND) {
    let Some(title_dir) = require_title_data_dir(window) else { return };
    let (active_name, existing) = with(|s| {
        let active = profiles::display_name(&s.choices.save_profile);
        let others: Vec<String> = s
            .profiles
            .iter()
            .filter(|p| !p.name.eq_ignore_ascii_case(&active))
            .map(|p| p.name.clone())
            .collect();
        (active, others)
    })
    .unwrap_or_else(|| (profiles::DEFAULT_NAME.to_owned(), Vec::new()));

    if profiles::is_default_name(&active_name) {
        say(window, tr("launcher.the_default_profile_is_protected_and_cannot_be_renamed"));
        return;
    }

    let subtitle = ui_format!("launcher.enter_a_new_name_for_save_profile_active_name", active_name = profile_label(&active_name));
    let Some(res) = profile_dialog::prompt(
        window,
        tr("launcher.rename_save_profile"),
        &subtitle,
        &active_name,
        existing,
        None,
        false,
        tr("launcher.rename"),
    ) else {
        return;
    };

    if res.name == active_name {
        return;
    }

    match profiles::rename(&title_dir, &active_name, &res.name) {
        Result::Ok(renamed) => {
            let saved = with(|s| {
                s.choices.save_profile = renamed.name.clone();
                s.status = Status::Notice(message_format!("launcher.renamed_save_profile_active_name_to", renamed.name, active_name = profile_label(&active_name)));
                s.choices.clone()
            });
            refresh_profiles(window);
            if let Some(c) = saved {
                let _ = keep(&c);
            }
        }
        Err(e) => say(window, &e),
    }
}

fn delete_save_profile(window: HWND) {
    let Some(title_dir) = require_title_data_dir(window) else { return };
    let (active_name, detail) = with(|s| {
        let name = profiles::display_name(&s.choices.save_profile);
        let detail = active_profile(&s.choices, &s.profiles).map(|p| {
            if p.files == 0 {
                tr("launcher.empty").to_owned()
            } else {
                save_file_summary(p)
            }
        });
        (name, detail.unwrap_or_default())
    })
    .unwrap_or_else(|| (profiles::DEFAULT_NAME.to_owned(), String::new()));

    if profiles::is_default_name(&active_name) {
        say(window, tr("launcher.the_default_profile_is_protected_and_cannot_be_deleted"));
        return;
    }

    let prompt = ui_format!(
        "launcher.profile.confirm_delete", active_name = profile_label(&active_name), detail = detail
    );
    let answer = message_box(
        window, &prompt, tr("launcher.delete_save_profile"), MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2,
    );
    if answer != IDYES {
        return;
    }

    match profiles::delete(&title_dir, &active_name) {
        Result::Ok(()) => {
            let saved = with(|s| {
                s.choices.save_profile.clear();
                s.status = Status::Notice(message_format!("launcher.deleted_save_profile_active_name_switched_to_default", active_name = profile_label(&active_name)));
                s.choices.clone()
            });
            refresh_profiles(window);
            if let Some(c) = saved {
                let _ = keep(&c);
            }
        }
        Err(e) => say(window, &e),
    }
}

fn open_profile_folder(window: HWND) {
    let Some(title_dir) = require_title_data_dir(window) else { return };
    let active = with(|s| s.choices.save_profile.clone()).unwrap_or_default();
    let dir = profiles::saves_dir_for(&title_dir, &active);
    open_folder_in_explorer(window, &dir, message_format!("launcher.profile.action", profile_label(&active)));
}

fn act(window: HWND, what: What) {
    let jobs = match what {
        What::Browse => return browse(window),
        What::ProfileNew => {
            create_save_profile(window, false);
            return;
        }
        What::ProfileDuplicate => {
            create_save_profile(window, true);
            return;
        }
        What::ProfileRename => {
            rename_save_profile(window);
            return;
        }
        What::ProfileDelete => {
            delete_save_profile(window);
            return;
        }
        What::ProfileFolder => {
            open_profile_folder(window);
            return;
        }
        What::AdvancedToggle => {
            with(|s| s.advanced_engine = !s.advanced_engine);
            again(window);
            return;
        }
        What::PresetFast => {
            with(|s| {
                let c = &mut s.choices;
                (c.fast, c.stream, c.soft, c.gpu_opt) = (true, true, true, true);
                s.status = Status::Notice("launcher.applied_fast_recommended_renderer_preset".into());
            });
            refresh_cache(window);
            return;
        }
        What::Defaults => {
            let cur = chosen(window);
            let vendor = with(|s| s.gpu.as_ref().map(|g| g.vendor)).flatten();
            show(
                window,
                Choices {
                    exe: cur.exe,
                    adapter: cur.adapter,
                    save_profile: cur.save_profile,
                    ..Choices::default_for(vendor)
                },
            );
            refresh_cache(window);
            return;
        }
        What::Safe => {
            with(|s| {
                let c = &mut s.choices;
                (c.fast, c.stream, c.soft, c.gpu_opt, c.pc_quality, c.inplace) = (false, false, false, false, false, 0);
                s.status = Status::Notice("launcher.applied_safe_mode_preset".into());
            });
            refresh_cache(window);
            return;
        }
        What::ToolsLogs => {
            open_logs_folder(window);
            return;
        }
        What::ToolsPagefile => {
            open_pagefile_helper(window);
            return;
        }
        What::Shaders => vec![Job::Shaders],
        What::Warm => vec![Job::Warm],
        What::WarmAll => vec![Job::WarmAll],
        w if is_play(w) && with(|s| s.progress.is_some()).unwrap_or(false) => {
            cancel();
            status(window, "launcher.cancelling");
            return;
        }
        w if is_play(w) => {
            let exe_ok = with(|s| Path::new(&s.choices.exe).is_file()).unwrap_or(false);
            if !exe_ok {
                browse(window);
                return;
            }
            let (cache, prepare) = with(|s| (s.cache, s.choices.prepare)).unwrap_or((CacheHealth::Checking, false));
            match cache {
                CacheHealth::Checking => return,
                CacheHealth::Cold | CacheHealth::NeedsWork(_) => warm_jobs_for(cache),
                CacheHealth::Warm(_) if prepare => vec![Job::Shaders, Job::Warm, Job::Play],
                CacheHealth::Warm(_) => vec![Job::Play],
            }
        }
        _ => return,
    };
    let c = chosen(window);
    if !Path::new(&c.exe).is_file() {
        return say(window, &ui_format!("launcher.game.select_executable", TITLE = TITLE));
    }
    if let Err(e) = keep(&c) {
        say(window, &ui_format!("launcher.the_settings_could_not_be_saved_e_number", e = e));
    }
    if jobs.iter().any(|j| matches!(j, Job::Warm | Job::WarmAll | Job::Play)) && agility::needs_install() {
        match agility::prompt_before_launch(window) {
            PromptChoice::Install => {
                start_agility_install(window);
                return;
            }
            PromptChoice::SkipAndLaunch => {}
            PromptChoice::Cancel => return,
        }
    }
    start(window, jobs, c);
}

unsafe extern "system" fn procedure(window: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    let place = || {
        let dpi = DPI.load(Ordering::Relaxed) as i32;
        let [x, y] = [l & 0xffff, l >> 16 & 0xffff].map(|v| i32::from(v as u16 as i16) * 96 / dpi);
        (x, y)
    };
    match message {
        WM_PAINT => {
            paint(window);
            0
        }
        WM_ERASEBKGND => 1,
        WM_MOUSEMOVE => {
            let (x, y) = place();
            let changed = with(|s| {
                if let Some(drop) = &mut s.open_dropdown {
                    let next_hot = drop.item_at(x, y);
                    let diff = drop.hot_item != next_hot;
                    drop.hot_item = next_hot;
                    return diff;
                }
                let now = under(s, x, y);
                let prev = std::mem::replace(&mut s.hot, now);
                if let Some(i) = now
                    && WIDGETS[i].scope == Scope::Settings(s.settings_sub)
                    && matches!(WIDGETS[i].kind, Kind::Dropdown | Kind::Switch | Kind::Button)
                {
                    s.selected = Some(i);
                }
                let prof_hot = profile_row_at(s, x, y);
                let prev_prof = std::mem::replace(&mut s.hot_profile_row, prof_hot);
                prev != now || prev_prof != prof_hot
            })
            .unwrap_or(false);
            if changed {
                again(window);
            }
            let mut track = TRACKMOUSEEVENT {
                cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE,
                hwndTrack: window,
                dwHoverTime: 0,
            };
            // SAFETY: a filled description of our window.
            unsafe { TrackMouseEvent(&mut track) };
            0
        }
        MOUSE_LEAVE => {
            with(|s| {
                s.hot = None;
                s.hot_profile_row = None;
                if let Some(drop) = &mut s.open_dropdown {
                    drop.hot_item = None;
                }
            });
            again(window);
            0
        }
        WM_MOUSEWHEEL => {
            let delta = ((w >> 16) as u16 as i16) as i32;
            let step: i32 = if delta > 0 { -1 } else { 1 };
            let changed = with(|s| {
                if let Some(drop) = &mut s.open_dropdown {
                    let max_s = drop.max_scroll();
                    if max_s == 0 {
                        return false;
                    }
                    let next = (drop.scroll as i32 + step).clamp(0, max_s as i32) as usize;
                    let diff = next != drop.scroll;
                    drop.scroll = next;
                    return diff;
                }
                if s.tab == Tab::Profiles && s.profiles.len() > PROF_VISIBLE_ROWS {
                    let max_s = s.profiles.len().saturating_sub(PROF_VISIBLE_ROWS);
                    let next = (s.profile_scroll as i32 + step).clamp(0, max_s as i32) as usize;
                    let diff = next != s.profile_scroll;
                    s.profile_scroll = next;
                    return diff;
                }
                false
            })
            .unwrap_or(false);
            if changed {
                again(window);
            }
            0
        }
        WM_LBUTTONDOWN | WM_LBUTTONDBLCLK | WM_RBUTTONDOWN => {
            let (x, y) = place();
            // SAFETY: our window.
            unsafe { SetFocus(window) };
            let back = message == WM_RBUTTONDOWN;

            // If a dropdown popup is open, handle clicks inside it or dismiss it first.
            let drop_hit = with(|s| {
                let drop = s.open_dropdown.as_ref()?;
                if let Some(idx) = drop.item_at(x, y) {
                    Some(Result::Ok((drop.what, idx)))
                } else if drop.contains(x, y) {
                    Some(Err(true))
                } else {
                    s.open_dropdown = None;
                    Some(Err(false))
                }
            })
            .flatten();

            if let Some(res) = drop_hit {
                match res {
                    Result::Ok((what, idx)) => {
                        if !back {
                            apply_dropdown_choice(window, what, idx);
                        }
                        return 0;
                    }
                    Err(true) => return 0,
                    Err(false) => {
                        again(window);
                        return 0;
                    }
                }
            }

            // Check profile list row click on Tab::Profiles.
            if !back
                && !BUSY.load(Ordering::Acquire)
                && let Some(row_idx) = with(|s| profile_row_at(s, x, y)).flatten()
            {
                let saved = with(|s| {
                    if let Some(p) = s.profiles.get(row_idx) {
                        s.choices.save_profile = if p.is_default { String::new() } else { p.name.clone() };
                        s.status = Status::Notice(message_format!("launcher.active_save_profile", profile_label(&p.name)));
                        return Some(s.choices.clone());
                    }
                    None
                })
                .flatten();
                if let Some(c) = saved {
                    let _ = keep(&c);
                }
                again(window);
                return 0;
            }

            let hit = with(|s| under(s, x, y)).flatten();
            if let Some(n) = hit {
                if !back || matches!(WIDGETS[n].kind, Kind::Dropdown | Kind::CompactDropdown | Kind::GpuPill) {
                    pressed(window, n, back);
                }
            } else if message == WM_LBUTTONDOWN && y < TOP_H {
                // Drag the frameless launcher by any empty region of the top bar.
                // SAFETY: standard Win32 title-bar drag initiation for our window.
                unsafe {
                    ReleaseCapture();
                    SendMessageW(window, WM_NCLBUTTONDOWN, HTCAPTION as WPARAM, 0);
                }
            }
            0
        }
        WM_SETCURSOR if (l & 0xffff) as u32 == HTCLIENT => {
            if w as HWND != window {
                // SAFETY: let child EDIT controls keep their I-beam cursor.
                return unsafe { DefWindowProcW(window, message, w, l) };
            }
            let mut at = POINT::default();
            // SAFETY: pointer position in our window's client space.
            let hand = unsafe {
                GetCursorPos(&mut at);
                ScreenToClient(window, &mut at);
                let dpi = DPI.load(Ordering::Relaxed) as i32;
                let (cx, cy) = (at.x * 96 / dpi, at.y * 96 / dpi);
                with(|s| {
                    if let Some(drop) = &s.open_dropdown {
                        return drop.item_at(cx, cy).is_some();
                    }
                    if profile_row_at(s, cx, cy).is_some() && !BUSY.load(Ordering::Acquire) {
                        return true;
                    }
                    under(s, cx, cy).is_some_and(|n| {
                        let w = &WIDGETS[n];
                        if matches!(w.what, What::HomeStatusArea | What::DockStatusArea) && s.progress.is_some() {
                            return false;
                        }
                        if w.what == What::GpuSelect && s.gpus.len() < 2 {
                            return false;
                        }
                        usable(w.what, &s.choices, s.cache, s.progress.is_some())
                    })
                })
                .unwrap_or(false)
            };
            // SAFETY: a standard system cursor.
            unsafe { SetCursor(LoadCursorW(null_mut(), if hand { IDC_HAND } else { IDC_ARROW })) };
            1
        }
        WM_CTLCOLOREDIT => {
            static BRUSH: OnceLock<usize> = OnceLock::new();
            // SAFETY: the edit's own device context; a brush for the process's life.
            unsafe {
                SetTextColor(w as HDC, colour(INK));
                SetBkColor(w as HDC, colour(FIELD_RGB));
                *BRUSH.get_or_init(|| CreateSolidBrush(colour(FIELD_RGB)) as usize) as LRESULT
            }
        }
        WM_COMMAND if (w >> 16) as u32 == EN_CHANGE => {
            let id = (w & 0xffff) as i32;
            if id == EXE {
                let exe = text(window, EXE);
                with(|s| s.choices.exe = exe.trim().trim_matches('"').to_owned());
                refresh_profiles(window);
            }
            0
        }
        WM_KEYDOWN if w == usize::from(VK_RETURN) => {
            if !BUSY.load(Ordering::Acquire) {
                act(window, What::HomePlay);
            }
            0
        }
        WM_KEYDOWN if w == usize::from(VK_ESCAPE) => {
            let closed_drop = with(|s| s.open_dropdown.take().is_some()).unwrap_or(false);
            if closed_drop {
                again(window);
                return 0;
            }
            let on_play = with(|s| s.tab == Tab::Play).unwrap_or(true);
            if on_play {
                // SAFETY: a message to our window.
                unsafe { PostMessageW(window, WM_CLOSE, 0, 0) };
            } else {
                switch_tab(window, Tab::Play);
            }
            0
        }
        WM_KEYDOWN if w == usize::from(b'Q') || w == usize::from(b'E') => {
            if let Some(cur) = with(|s| s.tab) {
                switch_tab(window, if w == usize::from(b'Q') { cur.prev() } else { cur.next() });
            }
            0
        }
        AGILITY_CHECK => {
            if !BUSY.load(Ordering::Acquire)
                && agility::needs_install()
                && agility::prompt_on_startup(window)
            {
                start_agility_install(window);
            }
            0
        }
        AGILITY_DONE => {
            BUSY.store(false, Ordering::Release);
            if let Some(result) = AGILITY_RESULT.lock().unwrap_or_else(|e| e.into_inner()).take() {
                if result.is_ok() {
                    status(window, message_format!("launcher.agility.ready", agility::SDK_VERSION));
                } else {
                    status(window, "launcher.d3d12_agility_sdk_install_failed");
                }
                again(window);
                agility::notify_result(window, &result);
            }
            0
        }
        DONE => {
            let (code, play) = (w as u32, l == Job::Play as LPARAM);
            if play {
                victory_core::i18n::reload_language();
            }
            show(window, kept());
            refresh_profiles(window);
            refresh_cache(window);
            // SAFETY: our window.
            unsafe {
                ShowWindow(window, SW_SHOW);
                SetForegroundWindow(window);
            }
            with(|s| s.status = Status::Finished { code, play });
            again(window);
            0
        }
        WM_CLOSE => {
            if BUSY.load(Ordering::Acquire) {
                let msg = if with(|s| s.progress.is_some()).unwrap_or(false) {
                    tr("launcher.a_shader_or_pipeline_build_is_running_click_cancel")
                } else {
                    tr("launcher.wait_until_what_is_running_has_ended_or_close_its")
                };
                say(window, msg);
                return 0;
            }
            let _ = keep(&chosen(window));
            // SAFETY: our window.
            unsafe { DestroyWindow(window) };
            0
        }
        WM_DESTROY => {
            // SAFETY: ends this thread's message loop.
            unsafe { PostQuitMessage(0) };
            0
        }
        // SAFETY: as the system called us.
        _ => unsafe { DefWindowProcW(window, message, w, l) },
    }
}

/// The two editable fields (shown only on the settings sub-tab that owns them).
fn edits(window: HWND) {
    for (id, [x, y, w, h], size, hint) in [
        (EXE, [272, 126, 708, 18], 13, "game_scarlett_master.exe"),
        (EXTRA, [710, 327, 396, 18], 13, "VICTORY_NAME=value; VICTORY_OTHER=value"),
    ] {
        // SAFETY: a control in our window, with a font for the process's life.
        unsafe {
            let edit = CreateWindowExW(
                0,
                wide("EDIT").as_ptr(),
                wide("").as_ptr(),
                WS_CHILD | WS_TABSTOP | ES_AUTOHSCROLL as u32,
                px(x),
                px(y),
                px(w),
                px(h),
                window,
                id as usize as _,
                GetModuleHandleW(null()),
                null(),
            );
            let font = CreateFontW(-px(size), 0, 0, 0, 400, 0, 0, 0, 1, 0, 0, 5, 0, wide(font_face()).as_ptr());
            SendMessageW(edit, WM_SETFONT, font as usize, 1);
            SendMessageW(edit, EM_SETCUEBANNER, 1, wide(hint).as_ptr() as isize);
            EnableWindow(edit, 1);
        }
    }
}

/// Shows the launcher until it is closed.
pub(super) fn run() -> Result<()> {
    let mut processes = [0u32; 4];
    let mut token = 0;
    let startup = GdiplusStartupInput { GdiplusVersion: 1, ..Default::default() };
    // SAFETY: a buffer of that length. Started from Explorer the console is
    // ours alone, and not needed. GDI+ for the life of the process.
    unsafe {
        if GetConsoleProcessList(processes.as_mut_ptr(), processes.len() as u32) == 1 {
            FreeConsole();
        }
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_SYSTEM_AWARE);
        DPI.store(GetDpiForSystem().max(96), Ordering::Relaxed);
        anyhow::ensure!(GdiplusStartup(&mut token, &startup, null_mut()) == Ok, tr("launcher.gdi_could_not_be_started"));
    }
    let mut first = kept();
    let (title_data_dir, profiles) = load_save_profiles(&first.exe);
    if !profiles::is_default_name(&first.save_profile)
        && !profiles.iter().any(|p| p.name.eq_ignore_ascii_case(&first.save_profile))
    {
        first.save_profile.clear();
    }
    let gpus = detected_gpus().to_vec();
    let gpu = selected_gpu(&first.adapter);
    let pf = pagefile::probe();
    *STATE.lock().unwrap_or_else(|e| e.into_inner()) = Some(State {
        choices: first.clone(),
        tab: Tab::Play,
        settings_sub: SettingsSub::Display,
        advanced_engine: false,
        hot: None,
        hot_profile_row: None,
        profile_scroll: 0,
        open_dropdown: None,
        selected: first_inspectable(SettingsSub::Display),
        status: Status::Idle,
        cache: CacheHealth::Checking,
        progress: None,
        gpu,
        gpus,
        pagefile: pf,
        title_data_dir,
        profiles,
    });
    let class = wide("ReVIctoryLauncher");
    // SAFETY: a window class and frameless launcher window; messages are handled on this thread.
    unsafe {
        let instance = GetModuleHandleW(null());
        let description = WNDCLASSW {
            style: CS_DBLCLKS | CS_DROPSHADOW,
            lpfnWndProc: Some(procedure),
            hInstance: instance,
            lpszClassName: class.as_ptr(),
            ..Default::default()
        };
        anyhow::ensure!(RegisterClassW(&description) != 0, tr("launcher.the_launcher_s_window_class_was_refused"));
        let style = WS_POPUP | WS_MINIMIZEBOX | WS_SYSMENU | WS_CLIPCHILDREN;
        let (w, h) = (px(WIDTH), px(HEIGHT));
        let x = (GetSystemMetrics(SM_CXSCREEN) - w) / 2;
        let y = (GetSystemMetrics(SM_CYSCREEN) - h) / 2;
        let name = wide("ReVIctory");
        let window = CreateWindowExW(0, class.as_ptr(), name.as_ptr(), style, x, y, w, h, null_mut(), null_mut(), instance, null());
        anyhow::ensure!(!window.is_null(), tr("launcher.the_launcher_s_window_could_not_be_made"));
        let corner_round = 3i32; // DWMWCP_ROUNDSMALL (crisp sharp corners)
        let border = colour(0x292d36);
        DwmSetWindowAttribute(window, 33, (&raw const corner_round).cast(), 4);
        DwmSetWindowAttribute(window, 34, (&raw const border).cast(), 4);
        edits(window);
        sync_edits(window, Tab::Play, SettingsSub::Display);
        show(window, first);
        refresh_cache(window);
        ShowWindow(window, SW_SHOW);
        PostMessageW(window, AGILITY_CHECK, 0, 0);
        let mut message = MSG::default();
        while GetMessageW(&mut message, null_mut(), 0, 0) > 0 {
            if message.message == WM_KEYDOWN
                && message.hwnd != window
                && (message.wParam == usize::from(VK_RETURN) || message.wParam == usize::from(VK_ESCAPE))
            {
                SendMessageW(window, WM_KEYDOWN, message.wParam, message.lParam);
                continue;
            }
            TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    }
    Result::Ok(())
}

#[cfg(test)]
impl State {
    fn clone_for_test(&self) -> Self {
        Self {
            choices: self.choices.clone(),
            tab: self.tab,
            settings_sub: self.settings_sub,
            advanced_engine: self.advanced_engine,
            hot: self.hot,
            hot_profile_row: self.hot_profile_row,
            profile_scroll: self.profile_scroll,
            open_dropdown: self.open_dropdown.clone(),
            selected: self.selected,
            status: self.status.clone(),
            cache: self.cache,
            progress: self.progress.clone(),
            gpu: self.gpu.clone(),
            gpus: self.gpus.clone(),
            pagefile: self.pagefile.clone(),
            title_data_dir: self.title_data_dir.clone(),
            profiles: self.profiles.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_state(tab: Tab, sub: SettingsSub, advanced_engine: bool) -> State {
        let exe = std::env::current_exe().unwrap().to_string_lossy().into_owned();
        let low_pf = PagefileInfo {
            live_mb: 8_192,
            phys_mb: 32_768,
            configured_initial_mb: 0,
            configured_max_mb: 0,
            system_managed: true,
            drive: "C:".into(),
            free_mb: 120_000,
        };
        State {
            choices: Choices { exe, ..Choices::default() },
            tab,
            settings_sub: sub,
            advanced_engine,
            hot: None,
            hot_profile_row: None,
            profile_scroll: 0,
            open_dropdown: None,
            selected: first_inspectable(sub),
            status: Status::Idle,
            cache: CacheHealth::Checking,
            progress: None,
            gpu: Some(AdapterInfo {
                vendor: GpuVendor::Nvidia,
                vendor_id: 0x10de,
                device_id: 0x2783,
                name: "NVIDIA GeForce RTX 4070 SUPER".into(),
                vram_mb: 12288,
            }),
            gpus: Vec::new(),
            pagefile: low_pf,
            title_data_dir: None,
            profiles: Vec::new(),
        }
    }

    #[test]
    fn nothing_lies_over_anything_else_or_outside() {
        let views = [
            (Tab::Play, SettingsSub::Display, false),
            (Tab::Settings, SettingsSub::Display, false),
            (Tab::Settings, SettingsSub::Upscaling, false),
            (Tab::Settings, SettingsSub::Engine, false),
            (Tab::Settings, SettingsSub::Engine, true),
            (Tab::Settings, SettingsSub::Game, false),
            (Tab::Profiles, SettingsSub::Display, false),
        ];
        for (tab, sub, adv) in views {
            let state = test_state(tab, sub, adv);
            let visible: Vec<(usize, &Widget)> = WIDGETS.iter().enumerate().filter(|(_, w)| widget_visible(w, &state)).collect();
            for (pos, &(n, a)) in visible.iter().enumerate() {
                let [x, y, w, h] = a.at;
                assert!(x >= 0 && y >= 0 && x + w <= WIDTH && y + h <= HEIGHT, "{tab:?}/{sub:?} {:?}", a.what);
                for &(_, b) in &visible[pos + 1..] {
                    let apart = x + w <= b.at[0] || b.at[0] + b.at[2] <= x || y + h <= b.at[1] || b.at[1] + b.at[3] <= y;
                    assert!(apart, "{tab:?}/{sub:?}: {:?} and {:?}", a.what, b.what);
                }
                assert_eq!(under(&state, x + w / 2, y + h / 2), Some(n), "{tab:?}/{sub:?} {:?}", a.what);
            }
        }
    }

    #[test]
    fn english_widgets_and_dialogs_show_catalog_text() {
        victory_core::i18n::with_language(Language::English, || {
            for w in &WIDGETS {
                assert_ne!(tr(w.label), w.label, "{:?} label", w.what);
                assert_ne!(tr(w.help), w.help, "{:?} help", w.what);
            }
            let steps = tr("launcher.pagefile.manual_steps");
            assert_eq!(steps.lines().count(), 7);
            assert!(steps.lines().nth(4).unwrap().contains("Initial size (MB): 32768"));
            assert!(steps.lines().nth(5).unwrap().contains("Maximum size (MB): 49152"));

            let mut profile = ProfileInfo {
                name: "High".into(), gamertag: "High".into(), is_default: false,
                saves_dir: PathBuf::new(), bytes: 1024, files: 1, modified_secs: None,
            };
            assert_eq!(save_file_summary(&profile), "1 KB · 1 file");
            profile.files = 2;
            assert_eq!(save_file_summary(&profile), "1 KB · 2 files");
        });
    }

    #[test]
    fn values_are_gone_through() {
        let mut c = Choices::default();
        for what in [
            What::Fsr,
            What::FsrVersion,
            What::FramegenVersion,
            What::Resolution,
            What::Cap,
            What::Console,
            What::Inplace,
            What::Threads,
        ] {
            let all = values(what, &c).0.len();
            for at in 0..all {
                choose(what, at, &mut c);
                assert_eq!(values(what, &c).1, at, "{what:?}");
            }
        }
        // Reset console back to Series X before testing 3440x1440 ultrawide
        // (the loop above ends on Series S, which caps output at 1920x1080).
        choose(What::Console, 0, &mut c);
        let uw_idx = OUTPUT_RESOLUTIONS.iter().position(|(k, _)| *k == "3440x1440").unwrap();
        choose(What::Resolution, uw_idx, &mut c);
        assert!(c.ultrawide);
        choose(What::Resolution, 0, &mut c);
        assert!(!c.ultrawide);
        victory_core::i18n::with_language(Language::English, || {
            c.output = "3000x2000".into();
            assert_eq!(values(What::Resolution, &c).0.last().unwrap(), "3000x2000 (Custom)");
            c.cap = "20.000".into();
            assert_eq!(values(What::Cap, &c).0.last().unwrap(), "50 fps");
            // AMD / non-NVIDIA hides NVIDIA DLSS and DLSS FG options; NVIDIA exposes both.
            let amd = Choices::default_for(Some(GpuVendor::Amd));
            assert_eq!(values(What::FsrVersion, &amd).0, vec!["FSR 4", "FSR 3.1"]);
            assert_eq!(values(What::FramegenVersion, &amd).0, vec!["FSR 4", "FSR 3.1"]);
            let nv = Choices::default_for(Some(GpuVendor::Nvidia));
            assert_eq!(values(What::FsrVersion, &nv).0, vec!["FSR 4", "FSR 3.1", "NVIDIA DLSS"]);
            assert_eq!(
                values(What::FramegenVersion, &nv).0,
                vec!["FSR 4", "FSR 3.1", "DLSS FG (2x)", "DLSS FG (3x)", "DLSS FG (4x)"]
            );
        });
        victory_core::i18n::with_language(Language::SimplifiedChinese, || {
            assert_eq!(values(What::Resolution, &c).0.last().unwrap(), "3000x2000（自定义）");
            let nv = Choices::default_for(Some(GpuVendor::Nvidia));
            assert_eq!(values(What::FramegenVersion, &nv).0[2], "DLSS 帧生成（2 倍）");
            assert_eq!(profile_label("High"), "High");
        });
        let expected: Vec<_> = Language::ALL.iter().map(|lang| lang.name().to_owned()).collect();
        for (index, &lang) in Language::ALL.iter().enumerate() {
            victory_core::i18n::with_language(lang, || {
                let dropdown = build_dropdown(
                    WIDGETS.iter().find(|w| w.what == What::Language).unwrap(),
                    &test_state(Tab::Play, SettingsSub::Display, false),
                ).unwrap();
                assert_eq!(dropdown.selected, index);
                assert_eq!(dropdown.items, expected);
            });
        }
        // Ultra Performance tier renders at 1/3 scale.
        assert_eq!(upscaler_render_size(4, (3840, 2160)), Some((1280, 720)));
        assert_eq!(upscaler_render_size(4, (5120, 2160)), Some((1706, 720)));
    }

    #[test]
    fn selecting_the_active_language_retries_a_failed_save_and_keeps_the_notice() {
        use victory_core::i18n::with_language;
        let mut state = test_state(Tab::Play, SettingsSub::Display, false);
        state.status = Status::Notice(message_format!("launcher.agility.downloading", agility::SDK_VERSION));
        with_language(Language::English, || {
            assert!(state.status.text().starts_with("Downloading D3D12"));
        });
        with_language(Language::SimplifiedChinese, || {
            let next = language();
            assert!(state.select_language(next, |_| Err(std::io::Error::other("read only"))).is_err());
            let mut saved = None;
            state.select_language(next, |choice| {
                saved = Some(choice);
                Result::Ok(())
            }).unwrap();
            assert_eq!(saved, Some(next));
            assert!(state.status.text().starts_with("正在下载 D3D12"));
        });
        state.status = Status::Notice("launcher.cancelling".into());
        with_language(Language::English, || assert_eq!(state.status.text(), "Cancelling..."));
        with_language(Language::SimplifiedChinese, || assert_eq!(state.status.text(), "正在取消…"));
    }

    #[test]
    fn play_requires_warm_cache_unless_cancelling() {
        let c = Choices::default();
        let warm = CacheHealth::Warm(crate::launcher::CacheCounts {
            shaders_fresh: true,
            shaders_any: true,
            shaders_count: 15_000,
            used_total: 2_100,
            used_missing: 0,
            known_total: 84_000,
            known_missing: 81_900,
        });
        let warm_only = CacheHealth::NeedsWork(crate::launcher::CacheCounts {
            shaders_fresh: true,
            shaders_any: true,
            shaders_count: 15_000,
            used_total: 2_100,
            used_missing: 120,
            known_total: 84_000,
            known_missing: 82_020,
        });
        let stale_both = CacheHealth::NeedsWork(crate::launcher::CacheCounts {
            shaders_fresh: false,
            shaders_any: true,
            shaders_count: 0,
            used_total: 2_100,
            used_missing: 2_100,
            known_total: 84_000,
            known_missing: 84_000,
        });
        assert!(!usable(What::HomePlay, &c, CacheHealth::Checking, false));
        assert!(usable(What::HomePlay, &c, CacheHealth::Cold, false));
        assert!(usable(What::HomePlay, &c, warm_only, false));
        assert!(usable(What::HomePlay, &c, warm, false));
        assert!(usable(What::DockPlay, &c, CacheHealth::Checking, true));
        assert_eq!(warm_jobs_for(CacheHealth::Cold), vec![Job::Shaders, Job::Warm]);
        assert_eq!(warm_jobs_for(stale_both), vec![Job::Shaders, Job::Warm]);
        assert_eq!(warm_jobs_for(warm_only), vec![Job::Warm]);
        assert!(warm_jobs_for(warm).is_empty());
    }

    #[test]
    fn embedded_assets_decode_and_tabs_render() {
        let mut token = 0;
        let startup = GdiplusStartupInput { GdiplusVersion: 1, ..Default::default() };
        // SAFETY: initialize GDI+ for headless bitmap verification.
        unsafe {
            assert_eq!(GdiplusStartup(&mut token, &startup, null_mut()), Ok);
        }
        let a = assets();
        assert_ne!(a.background, 0, "embedded background JPEG did not decode");
        assert_ne!(a.logo, 0, "embedded ReVIctory logo PNG did not decode");
        assert!(a.logo_w > 200 && a.logo_h > 100);

        let dump_dir = std::env::var_os("VICTORY_LAUNCHER_SHOTS").map(std::path::PathBuf::from);
        let sample = Choices {
            exe: r"C:\Games\Title\title.exe".into(),
            fsr: 1,
            fsr4: true,
            framegen: true,
            output: "3440x1440".into(),
            ultrawide: true,
            cap: "16.667".into(),
            ..Choices::default()
        };
        let amd_gpu = Some(AdapterInfo {
            vendor: GpuVendor::Amd,
            vendor_id: 0x1002,
            device_id: 0,
            name: "AMD Radeon RX 9070 XT".into(),
            vram_mb: 16384,
        });
        let nv_gpu = Some(AdapterInfo {
            vendor: GpuVendor::Nvidia,
            vendor_id: 0x10de,
            device_id: 0,
            name: "NVIDIA GeForce RTX 4080".into(),
            vram_mb: 16384,
        });
        let pf_ok = PagefileInfo {
            live_mb: 32_768,
            phys_mb: 32_768,
            configured_initial_mb: 32_768,
            configured_max_mb: 49_152,
            system_managed: false,
            drive: "C:".into(),
            free_mb: 120_000,
        };
        let sample_profiles = vec![
            ProfileInfo {
                name: "Default".into(),
                gamertag: "Player".into(),
                is_default: true,
                saves_dir: PathBuf::from(r"C:\Data\7952987A\saves"),
                bytes: 14_800_000,
                files: 18,
                modified_secs: None,
            },
            ProfileInfo {
                name: "Freeroam".into(),
                gamertag: "Freeroam".into(),
                is_default: false,
                saves_dir: PathBuf::from(r"C:\Data\7952987A\save-profiles\Freeroam"),
                bytes: 8_100_000,
                files: 6,
                modified_secs: None,
            },
        ];

        let warm_cache = CacheHealth::Warm(crate::launcher::CacheCounts {
            shaders_fresh: true,
            shaders_any: true,
            shaders_count: 15_000,
            used_total: 2_100,
            used_missing: 0,
            known_total: 84_000,
            known_missing: 81_900,
        });

        let mut scenarios: Vec<(&str, State)> = vec![
            (
                "play",
                State {
                    choices: sample.clone(),
                    tab: Tab::Play,
                    settings_sub: SettingsSub::Display,
                    advanced_engine: false,
                    hot: None,
                    hot_profile_row: None,
                    profile_scroll: 0,
                    open_dropdown: None,
                    selected: None,
                    status: Status::Idle,
                    cache: warm_cache,
                    progress: None,
                    gpu: amd_gpu.clone(),
                    gpus: vec![amd_gpu.clone().unwrap(), nv_gpu.clone().unwrap()],
                    pagefile: pf_ok.clone(),
                    title_data_dir: Some(PathBuf::from(r"C:\Data\7952987A")),
                    profiles: sample_profiles.clone(),
                },
            ),
            (
                "settings_display",
                State {
                    choices: sample.clone(),
                    tab: Tab::Settings,
                    settings_sub: SettingsSub::Display,
                    advanced_engine: false,
                    hot: None,
                    hot_profile_row: None,
                    profile_scroll: 0,
                    open_dropdown: None,
                    selected: first_inspectable(SettingsSub::Display),
                    status: Status::Idle,
                    cache: warm_cache,
                    progress: None,
                    gpu: amd_gpu.clone(),
                    gpus: vec![amd_gpu.clone().unwrap()],
                    pagefile: pf_ok.clone(),
                    title_data_dir: Some(PathBuf::from(r"C:\Data\7952987A")),
                    profiles: sample_profiles.clone(),
                },
            ),
            (
                "settings_upscaling",
                State {
                    choices: sample.clone(),
                    tab: Tab::Settings,
                    settings_sub: SettingsSub::Upscaling,
                    advanced_engine: false,
                    hot: None,
                    hot_profile_row: None,
                    profile_scroll: 0,
                    open_dropdown: None,
                    selected: first_inspectable(SettingsSub::Upscaling),
                    status: Status::Idle,
                    cache: warm_cache,
                    progress: None,
                    gpu: amd_gpu.clone(),
                    gpus: vec![amd_gpu.clone().unwrap()],
                    pagefile: pf_ok.clone(),
                    title_data_dir: Some(PathBuf::from(r"C:\Data\7952987A")),
                    profiles: sample_profiles.clone(),
                },
            ),
            (
                "settings_engine",
                State {
                    choices: sample.clone(),
                    tab: Tab::Settings,
                    settings_sub: SettingsSub::Engine,
                    advanced_engine: true,
                    hot: None,
                    hot_profile_row: None,
                    profile_scroll: 0,
                    open_dropdown: None,
                    selected: first_inspectable(SettingsSub::Engine),
                    status: Status::Idle,
                    cache: warm_cache,
                    progress: None,
                    gpu: nv_gpu.clone(),
                    gpus: vec![nv_gpu.clone().unwrap()],
                    pagefile: pf_ok.clone(),
                    title_data_dir: Some(PathBuf::from(r"C:\Data\7952987A")),
                    profiles: sample_profiles.clone(),
                },
            ),
            (
                "settings_game",
                State {
                    choices: sample.clone(),
                    tab: Tab::Settings,
                    settings_sub: SettingsSub::Game,
                    advanced_engine: false,
                    hot: None,
                    hot_profile_row: None,
                    profile_scroll: 0,
                    open_dropdown: None,
                    selected: first_inspectable(SettingsSub::Game),
                    status: Status::Idle,
                    cache: warm_cache,
                    progress: None,
                    gpu: amd_gpu.clone(),
                    gpus: vec![amd_gpu.clone().unwrap()],
                    pagefile: pf_ok.clone(),
                    title_data_dir: Some(PathBuf::from(r"C:\Data\7952987A")),
                    profiles: sample_profiles.clone(),
                },
            ),
            (
                "profiles",
                State {
                    choices: sample.clone(),
                    tab: Tab::Profiles,
                    settings_sub: SettingsSub::Display,
                    advanced_engine: false,
                    hot: None,
                    hot_profile_row: None,
                    profile_scroll: 0,
                    open_dropdown: None,
                    selected: None,
                    status: Status::Idle,
                    cache: warm_cache,
                    progress: None,
                    gpu: amd_gpu,
                    gpus: Vec::new(),
                    pagefile: pf_ok.clone(),
                    title_data_dir: Some(PathBuf::from(r"C:\Data\7952987A")),
                    profiles: sample_profiles.clone(),
                },
            ),
            (
                "progress",
                State {
                    choices: sample,
                    tab: Tab::Play,
                    settings_sub: SettingsSub::Display,
                    advanced_engine: false,
                    hot: None,
                    hot_profile_row: None,
                    profile_scroll: 0,
                    open_dropdown: None,
                    selected: None,
                    status: Status::Running(Job::Warm),
                    cache: CacheHealth::Checking,
                    progress: Some(Progress {
                        step: 2,
                        steps: 2,
                        job: Job::Warm,
                        done: 1_280,
                        total: 2_000,
                        detail: super::super::BuildProgress::Pipelines { cached: 420, compiled: 860, elapsed: 14 },
                    }),
                    gpu: nv_gpu,
                    gpus: Vec::new(),
                    pagefile: pf_ok,
                    title_data_dir: None,
                    profiles: sample_profiles,
                },
            ),
        ];

        // Also render an open resolution dropdown popup to verify dropdown rendering.
        let mut drop_state = scenarios[1].1.clone_for_test();
        let res_w = WIDGETS.iter().find(|w| w.what == What::Resolution).unwrap();
        drop_state.open_dropdown = build_dropdown(res_w, &drop_state);
        assert!(drop_state.open_dropdown.is_some());
        scenarios.push(("dropdown_open", drop_state));

        for (name, st) in scenarios {
            // SAFETY: headless 32-bit DIB render via exact `draw()` path.
            unsafe {
                let screen = GetDC(null_mut());
                let dc = CreateCompatibleDC(screen);
                let bmi = BITMAPINFO {
                    bmiHeader: BITMAPINFOHEADER {
                        biSize: size_of::<BITMAPINFOHEADER>() as u32,
                        biWidth: WIDTH,
                        biHeight: -HEIGHT,
                        biPlanes: 1,
                        biBitCount: 32,
                        biCompression: BI_RGB,
                        ..Default::default()
                    },
                    ..Default::default()
                };
                let mut bits: *mut c_void = null_mut();
                let dib = CreateDIBSection(dc, &bmi, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
                assert!(!dib.is_null() && !bits.is_null());
                let old = SelectObject(dc, dib);
                SetBkMode(dc, TRANSPARENT as i32);
                let mut graphics = null_mut();
                assert_eq!(GdipCreateFromHDC(dc, &mut graphics), Ok);
                GdipSetSmoothingMode(graphics, SmoothingModeAntiAlias);
                GdipSetInterpolationMode(graphics, InterpolationModeHighQualityBicubic);
                let canvas = Canvas { graphics, dc };
                draw(&canvas, &st);
                GdipDeleteGraphics(graphics);
                GdiFlush();
                if let Some(dir) = &dump_dir {
                    let _ = std::fs::create_dir_all(dir);
                    let len = (WIDTH * HEIGHT * 4) as usize;
                    let raw = std::slice::from_raw_parts(bits as *const u8, len);
                    let _ = std::fs::write(dir.join(format!("{name}.bgra")), raw);
                }
                SelectObject(dc, old);
                DeleteObject(dib);
                DeleteDC(dc);
                ReleaseDC(null_mut(), screen);
            }
        }
    }
}
