//! The launcher's window, drawn by us (GDI+ for artwork, sharp matte Tactical
//! Slate panels, dropdown popups, and vector shapes; GDI for ClearType text).
//!
//! Designed in the **Tactical Slate** aesthetic matching the in-game F1 & F3
//! overlays: matte obsidian surfaces, architectural `1px` hairlines, sharp
//! `2px` geometry, and disciplined Amber accents - full-bleed
//! waterfront artwork with the embedded ReVIctory emblem on Play, a 4-column
//! hairline telemetry strip + command bar, structured single-column AAA
//! Settings with inline descriptions, and a dedicated Save Profiles manager.

use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};

use anyhow::Result;
use windows_sys::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::Graphics::GdiPlus::*;
use windows_sys::Win32::System::Com::{
    COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx,
};
use windows_sys::Win32::System::Console::{FreeConsole, GetConsoleProcessList};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Controls::Dialogs::{
    GetOpenFileNameW, OFN_FILEMUSTEXIST, OFN_HIDEREADONLY, OFN_NOCHANGEDIR, OPENFILENAMEW,
};
use windows_sys::Win32::UI::Controls::EM_SETCUEBANNER;
use windows_sys::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_SYSTEM_AWARE, GetDpiForSystem, SetProcessDpiAwarenessContext,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    EnableWindow, ReleaseCapture, SetFocus, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent, VK_ESCAPE,
    VK_RETURN,
};
use windows_sys::Win32::UI::Shell::{SHCreateMemStream, ShellExecuteW};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use super::agility::{self, PromptChoice};
use super::{controls, i18n};
use super::choices::{
    CAPS, CONTROLS_MODES, Choices, INPLACE_MODES, OUTPUT_RESOLUTIONS, PROFILES, PROMPT_STYLES, THREAD_PROFILES,
    extra, logical_cpus, thread_counts, threads_for,
};
use super::pagefile::{self, PagefileHealth, PagefileInfo};
use super::profile_dialog;
use super::{
    BUSY, CANCELLED_CODE, CacheHealth, Job, Progress, QUICK_RESTARTS, RESTARTS_STOPPED_CODE, TITLE, cancel, detected_gpus, fmt_num, home,
    keep, kept, load_save_profiles, probe_cache, selected_gpu, start, wide,
};
use crate::support::adapters::{AdapterInfo, GpuVendor};
use crate::support::profiles::{self, ProfileInfo};

/// A job is over: its exit code, and what it was.
pub(super) const DONE: u32 = WM_APP + 1;
/// Startup check for Windows 10 D3D12 Agility SDK requirement.
const AGILITY_CHECK: u32 = WM_APP + 2;
/// Background D3D12 Agility SDK download & extraction finished.
const AGILITY_DONE: u32 = WM_APP + 3;
static AGILITY_RESULT: Mutex<Option<Result<PathBuf, String>>> = Mutex::new(None);
/// Background cache-clearing operation finished.
const CACHE_CLEAR_DONE: u32 = WM_APP + 4;
/// The Xbox save export was unpacked and read in the background.
const XBOX_READ: u32 = WM_APP + 5;
/// The Xbox save import finished in the background.
const XBOX_DONE: u32 = WM_APP + 6;

/// An Xbox save import between its steps (`import_xbox_save`).
struct XboxJob {
    title_dir: PathBuf,
    profile: String,
    /// The zip's unpacked folder, removed at the end.
    unpacked: Option<PathBuf>,
    read: Option<Result<crate::support::xboxsave::Export, String>>,
    done: Option<Result<crate::support::xboxsave::Imported, String>>,
}
static XBOX_JOB: Mutex<Option<XboxJob>> = Mutex::new(None);
static CACHE_CLEAR_RESULT: Mutex<Option<CacheClearReport>> = Mutex::new(None);

struct CacheClearReport {
    freed_bytes: u64,
    failed: Vec<&'static str>,
    config_error: Option<String>,
}
const MOUSE_LEAVE: u32 = 0x2a3;
const EXE: i32 = 100;
const EXTRA: i32 = 101;

const WIDTH: i32 = 1152;
const HEIGHT: i32 = 648;
const TOP_H: i32 = 46;
const DOCK_Y: i32 = 572;
const DOCK_H: i32 = HEIGHT - DOCK_Y;

// Embedded waterfront background and ReVIctory emblem.
/// Corner radii of the launcher's panels, rows and buttons, and of its large
/// buttons (Play).
const RADIUS: i32 = 10;
const RADIUS_BIG: i32 = 14;
const BACKGROUND_BYTES: &[u8] = include_bytes!("../../assets/background.jpg");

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
    Controls,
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
    SubControls,
    // Settings -> Display & Output
    Resolution,
    Ultrawide,
    Cap,
    Borderless,
    HideCursor,
    Console,
    // Settings -> Upscaling & Quality
    Fsr,
    FsrVersion,
    Framegen,
    FramegenVersion,
    RayTracing,
    HwRt,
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
    Prompts,
    Shaders,
    Warm,
    WarmAll,
    ClearCaches,
    // Settings -> Keyboard & Mouse
    ControlsMode,
    MouseSens,
    InvertY,
    WheelInvert,
    AutoCenter,
    KeyboardDriving,
    ResetKeys,
    // Profiles tab
    ImportXbox,
    SavesFolder,
    SavesDefault,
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

const fn disp_row(
    what: What,
    kind: Kind,
    label: &'static str,
    y: i32,
    help: &'static str,
) -> Widget {
    Widget {
        what,
        scope: Scope::Settings(SettingsSub::Display),
        kind,
        label,
        help,
        at: [260, y, 856, 56],
    }
}

const fn upsc_row(
    what: What,
    kind: Kind,
    label: &'static str,
    y: i32,
    help: &'static str,
) -> Widget {
    Widget {
        what,
        scope: Scope::Settings(SettingsSub::Upscaling),
        kind,
        label,
        help,
        at: [260, y, 856, 52],
    }
}

const fn eng_left(
    what: What,
    kind: Kind,
    label: &'static str,
    y: i32,
    h: i32,
    help: &'static str,
) -> Widget {
    Widget {
        what,
        scope: Scope::Settings(SettingsSub::Engine),
        kind,
        label,
        help,
        at: [260, y, 416, h],
    }
}

const fn button(
    what: What,
    scope: Scope,
    label: &'static str,
    at: [i32; 4],
    help: &'static str,
) -> Widget {
    Widget {
        what,
        scope,
        kind: Kind::Button,
        label,
        help,
        at,
    }
}

const fn ctl_row(what: What, kind: Kind, label: &'static str, x: i32, y: i32, help: &'static str) -> Widget {
    Widget {
        what,
        scope: Scope::Settings(SettingsSub::Controls),
        kind,
        label,
        help,
        at: [x, y, 416, 44],
    }
}

/// The key bindings grid of Settings â†’ Keyboard & Mouse: 3 columns of 8.
const KEYS_TOP: i32 = 288;
const KEYS_ROW_H: i32 = 32;
const KEYS_COL_W: i32 = 285;

/// The cell of `controls::ACTIONS[i]`: its whole row, and the key box in it.
fn key_cell(i: usize) -> ([i32; 4], [i32; 4]) {
    let (col, row) = ((i / 8) as i32, (i % 8) as i32);
    let row_rect = [260 + col * KEYS_COL_W, KEYS_TOP + row * KEYS_ROW_H, KEYS_COL_W - 14, KEYS_ROW_H - 4];
    let key = [row_rect[0] + row_rect[2] - 112, row_rect[1], 112, row_rect[3]];
    (row_rect, key)
}

/// The action whose key box is at `(x, y)` on the Keyboard & Mouse page.
fn key_cell_at(s: &State, x: i32, y: i32) -> Option<usize> {
    if s.tab != Tab::Settings || s.settings_sub != SettingsSub::Controls {
        return None;
    }
    (0..controls::ACTIONS.len()).find(|&i| {
        let (_, k) = key_cell(i);
        (k[0]..k[0] + k[2]).contains(&x) && (k[1]..k[1] + k[3]).contains(&y)
    })
}

const WIDGETS: [Widget; 69] = [
    // --- Global top bar (46px high, sharp hairline-separated cells) ---
    Widget {
        what: What::TabPlay,
        scope: Scope::Global,
        kind: Kind::Tab,
        label: "PLAY",
        help: "Hero launch hub with quick profile switch, display summary, and launch controls.",
        at: [192, 0, 114, 46],
    },
    Widget {
        what: What::TabSettings,
        scope: Scope::Global,
        kind: Kind::Tab,
        label: "SETTINGS",
        help: "Display, upscaling, engine tuning, shader cache, and diagnostics.",
        at: [306, 0, 124, 46],
    },
    Widget {
        what: What::TabProfiles,
        scope: Scope::Global,
        kind: Kind::Tab,
        label: "PROFILES",
        help: "Manage isolated save-game profiles for separate playthroughs or testing.",
        at: [430, 0, 124, 46],
    },
    Widget {
        what: What::GpuSelect,
        scope: Scope::Global,
        kind: Kind::GpuPill,
        label: "GPU",
        help: "Detected GPU (NVIDIA mode is set automatically; click to switch on multi-GPU PCs). NVIDIA support is work in progress and may have bugs.",
        at: [794, 0, 216, 46],
    },
    Widget {
        what: What::Language,
        scope: Scope::Global,
        kind: Kind::WinBtn,
        label: "\u{4e2d}\u{6587}",
        help: "Switch the launcher between English and Chinese.",
        at: [1010, 0, 54, 46],
    },
    Widget {
        what: What::Minimize,
        scope: Scope::Global,
        kind: Kind::WinBtn,
        label: "\u{2014}",
        help: "Minimize launcher.",
        at: [1064, 0, 44, 46],
    },
    Widget {
        what: What::Close,
        scope: Scope::Global,
        kind: Kind::WinBtn,
        label: "\u{2715}",
        help: "Save settings and close launcher.",
        at: [1108, 0, 44, 46],
    },
    // --- Play tab (Full-width hairline telemetry strip + bottom command bar) ---
    Widget {
        what: What::HomeProfileManage,
        scope: Scope::Tab(Tab::Play),
        kind: Kind::HomeCardLink,
        label: "Save profile",
        help: "Click to open the Save Profiles manager.",
        at: [0, 478, 336, 36],
    },
    Widget {
        what: What::HomeProfile,
        scope: Scope::Tab(Tab::Play),
        kind: Kind::CompactDropdown,
        label: "Save profile",
        help: "Switch active save profile right from Play (also switchable in-game via Account Picker Y).",
        at: [22, 518, 292, 34],
    },
    Widget {
        what: What::HomeDisplayCard,
        scope: Scope::Tab(Tab::Play),
        kind: Kind::HomeCard,
        label: "Display & Upscaling",
        help: "Click to configure resolution, ultrawide, upscaling, frame generation, and frame cap.",
        at: [336, 478, 346, 94],
    },
    Widget {
        what: What::HomeHealthCard,
        scope: Scope::Tab(Tab::Play),
        kind: Kind::HomeCard,
        label: "Shader & Pipeline Cache",
        help: "Click to inspect shader cache, game executable, or pagefile setup.",
        at: [682, 478, 280, 94],
    },
    Widget {
        what: What::HomeStatusArea,
        scope: Scope::Tab(Tab::Play),
        kind: Kind::BottomLink,
        label: "System status",
        help: "Click to inspect Game & Cache or fix any pending setup alerts.",
        at: [24, 578, 850, 64],
    },
    button(
        What::HomePlay,
        Scope::Tab(Tab::Play),
        "LAUNCH",
        [896, 587, 228, 46],
        "Starts the game. Shaders are translated and pipelines made as it runs; those drawn before are kept made from the start.",
    ),
    // --- Shared bottom command bar (Settings & Profiles) ---
    Widget {
        what: What::DockStatusArea,
        scope: Scope::Dock,
        kind: Kind::BottomLink,
        label: "System status",
        help: "Click to open Game & Cache or locate the game executable.",
        at: [24, 578, 850, 64],
    },
    button(
        What::DockPlay,
        Scope::Dock,
        "LAUNCH",
        [896, 587, 228, 46],
        "Starts the game. Shaders are translated and pipelines made as it runs; those drawn before are kept made from the start.",
    ),
    // --- Settings left navigation rail (5 clean single-column categories) ---
    Widget {
        what: What::SubDisplay,
        scope: Scope::Tab(Tab::Settings),
        kind: Kind::SubTab,
        label: "Display & Output",
        help: "Output resolution, Hor+ ultrawide patch, frame cap, fullscreen, and console target.",
        at: [0, 86, 226, 40],
    },
    Widget {
        what: What::SubUpscaling,
        scope: Scope::Tab(Tab::Settings),
        kind: Kind::SubTab,
        label: "Upscaling & Quality",
        help: "AMD FSR / NVIDIA DLSS tier, upscaler engine, frame generation, ray tracing, and PC High preset.",
        at: [0, 126, 226, 40],
    },
    Widget {
        what: What::SubEngine,
        scope: Scope::Tab(Tab::Settings),
        kind: Kind::SubTab,
        label: "Engine & Memory",
        help: "Fast/Safe presets, worker threads, in-place memory, logs, pagefile, and overrides.",
        at: [0, 166, 226, 40],
    },
    Widget {
        what: What::SubGame,
        scope: Scope::Tab(Tab::Settings),
        kind: Kind::SubTab,
        label: "Game & Cache",
        help: "Game executable location, startup options, shader translation, and pipeline warming.",
        at: [0, 206, 226, 40],
    },
    Widget {
        what: What::SubControls,
        scope: Scope::Tab(Tab::Settings),
        kind: Kind::SubTab,
        label: "Keyboard & Mouse",
        help: "Mouse sensitivity, inverted look, vehicle camera and key bindings.",
        at: [0, 246, 226, 40],
    },
    // --- Settings -> Keyboard & Mouse (two columns of rows, then the key grid) ---
    ctl_row(
        What::ControlsMode,
        Kind::Dropdown,
        "Controls",
        260,
        106,
        "Auto: a controller when one is in use, else mouse and keyboard. Mouse & keyboard keeps the bindings on even with a pad. Controller turns mouse and keyboard off.",
    ),
    ctl_row(
        What::MouseSens,
        Kind::Dropdown,
        "Mouse sensitivity",
        700,
        106,
        "How far the camera turns for a mouse movement. Also changeable in game (F10 \u{2192} Controls, or [ and ]).",
    ),
    ctl_row(What::InvertY, Kind::Switch, "Invert mouse Y", 260, 156, "Moving the mouse up looks down."),
    ctl_row(
        What::WheelInvert,
        Kind::Switch,
        "Invert scroll wheel",
        700,
        156,
        "Reverses the scroll wheel's weapon and D-pad cycling.",
    ),
    ctl_row(
        What::AutoCenter,
        Kind::Switch,
        "Vehicle camera auto-center",
        260,
        206,
        "The camera swings back behind a vehicle after you stop turning it. Off keeps it where you left it.",
    ),
    ctl_row(
        What::KeyboardDriving,
        Kind::Switch,
        "Keyboard driving",
        700,
        206,
        "At the wheel: forward and back keys are gas and brake, Shift and Ctrl lean, right and left mouse buttons are LB and RB.",
    ),
    button(
        What::ResetKeys,
        Scope::Settings(SettingsSub::Controls),
        "RESET KEYS",
        [976, 254, 140, 28],
        "Puts every key binding back to its default. Mouse settings stay.",
    ),
    // --- Settings -> Display & Output (Single-column AAA video-menu rows) ---
    disp_row(
        What::Resolution,
        Kind::Dropdown,
        "Output resolution",
        106,
        "Game presentation resolution (default 4K, native monitor, 16:9, 16:10, 21:9, or 32:9). Non-16:9 modes automatically enable the Hor+ ultrawide patch.",
    ),
    disp_row(
        What::Ultrawide,
        Kind::Switch,
        "Ultrawide Hor+ patch",
        164,
        "Removes the console 16:9 aspect-ratio snap so the camera renders true Hor+ perspective for 16:10, 21:9, and 32:9 displays without stretching.",
    ),
    disp_row(
        What::Cap,
        Kind::Dropdown,
        "Frame cap",
        164,
        "The game's frame rate limit. Synced live with the in-game F1 overlay.",
    ),
    disp_row(
        What::Borderless,
        Kind::Switch,
        "Borderless fullscreen",
        222,
        "Fills the monitor without a window frame.",
    ),
    disp_row(
        What::Console,
        Kind::Dropdown,
        "Console target",
        280,
        "The console the game believes it runs on (picks internal resolution and memory profile).",
    ),
    disp_row(
        What::HideCursor,
        Kind::Switch,
        "Hide cursor",
        338,
        "Hides the mouse cursor over the game picture. It still shows while larp's settings menu is open.",
    ),
    // --- Settings -> Upscaling & Quality (Single-column AAA rows) ---
    upsc_row(
        What::Fsr,
        Kind::Dropdown,
        "Upscaler tier",
        104,
        "PC upscaler in place of the game's own (NVIDIA DLSS or AMD FSR). Lower tiers reduce GPU load.",
    ),
    upsc_row(
        What::FsrVersion,
        Kind::Dropdown,
        "Upscaler engine",
        212,
        "NVIDIA DLSS (RTX GPUs via Streamline), AMD FSR 4 (sharper, heavier on RX 7000), or AMD FSR 3.1 (lighter). FSR 4 Lite: put its FidelityFX files in a folder named fidelityfx in the game's folder and choose FSR 4.",
    ),
    upsc_row(
        What::Framegen,
        Kind::Switch,
        "Frame generation",
        158,
        "Generated frames between real frames: NVIDIA DLSS FG + Reflex, or AMD FSR FG (2x; FSR 3.1 on RX 7000). Requires a PC upscaler.",
    ),
    upsc_row(
        What::FramegenVersion,
        Kind::Dropdown,
        "Generated by",
        266,
        "NVIDIA DLSS Frame Generation (2x on RTX 40+, 3x/4x Multi Frame Gen on RTX 50+ with Reflex), or AMD FSR 4 / FSR 3.1.",
    ),
    upsc_row(
        What::RayTracing,
        Kind::Switch,
        "Ray-traced lighting",
        320,
        "The game's own ray-traced indirect light: better lit interiors, about a third slower.",
    ),
    upsc_row(
        What::PcQuality,
        Kind::Switch,
        "PC High quality preset",
        374,
        "Applies tuned PC High quality levels (shadows, volumetrics, water, decals), small-object cull 1.35, and LOD scale 0.85 for higher native FPS.",
    ),
    upsc_row(
        What::HwRt,
        Kind::Switch,
        "Hardware ray tracing (experimental)",
        428,
        "Builds the game's ray-tracing structures on the GPU with larp's memory model (VICTORY_HW_RT): less stutter. Tracing on the RT cores stays off for now (it stopped the GPU). Needs ray-traced lighting. Experimental.",
    ),
    // --- Settings -> Engine & Memory (Left column: Renderer & Engine) ---
    button(
        What::PresetFast,
        Scope::Settings(SettingsSub::Engine),
        "FAST (REC.)",
        [260, 112, 140, 34],
        "Enables the recommended fast renderer, expanded streaming limits, software page table, and GPU optimizations.",
    ),
    button(
        What::Safe,
        Scope::Settings(SettingsSub::Engine),
        "SAFE MODE",
        [408, 112, 126, 34],
        "Turns newer optimizations off: the first preset to try if something goes wrong.",
    ),
    button(
        What::Defaults,
        Scope::Settings(SettingsSub::Engine),
        "DEFAULTS",
        [260, 112, 134, 34],
        "Restores all settings recommended for your detected GPU while keeping your game path and save profile.",
    ),
    eng_left(
        What::Threads,
        Kind::Dropdown,
        "Worker threads",
        158,
        48,
        "Command-list translator (thin) and host-copy refresh (wide) threads. Auto scales to your CPU core count.",
    ),
    eng_left(
        What::Inplace,
        Kind::Dropdown,
        "In-place memory",
        210,
        48,
        "Exposes title RAM directly to the GPU (ID3D12Device13) instead of shadow-copying it. Pins up to 4 GiB of RAM up front; no shader rebuild needed.",
    ),
    button(
        What::AdvancedToggle,
        Scope::Settings(SettingsSub::Engine),
        "Individual renderer flags",
        [260, 270, 416, 34],
        "Show or hide individual renderer switches (Fast renderer, Streaming limits, Soft page table, Extra GPU optimizations).",
    ),
    eng_left(
        What::Fast,
        Kind::Switch,
        "Fast renderer",
        312,
        42,
        "The renderer settings measured to save time. Recommended.",
    ),
    eng_left(
        What::Stream,
        Kind::Switch,
        "Larger streaming limits",
        356,
        42,
        "The game's streaming limits raised from the console's. Recommended.",
    ),
    eng_left(
        What::Soft,
        Kind::Switch,
        "Software page table",
        400,
        42,
        "Streams through a page table of ours: no freezes while driving. Recommended.",
    ),
    eng_left(
        What::GpuOpt,
        Kind::Switch,
        "Extra GPU optimizations",
        444,
        42,
        "Enables full GPU optimizations: port 5 CBVs, ReBAR mapped windows, safe fast-math + native FP16, surgical recomp, no-RT GI preset when RT is off, and barrier joining.",
    ),
    // --- Settings -> Engine & Memory (Right column: Diagnostics & Overrides) ---
    Widget {
        what: What::Log,
        scope: Scope::Settings(SettingsSub::Engine),
        kind: Kind::Switch,
        label: "Write run logs",
        help: "Saves a log of each run in %LOCALAPPDATA%\\revictory\\logs.",
        at: [700, 112, 416, 48],
    },
    button(
        What::ToolsLogs,
        Scope::Settings(SettingsSub::Engine),
        "OPEN LOGS FOLDER",
        [700, 172, 202, 34],
        "Opens the folder where run logs and launcher output are kept.",
    ),
    button(
        What::ToolsPagefile,
        Scope::Settings(SettingsSub::Engine),
        "PAGEFILE SETUP",
        [914, 172, 202, 34],
        "Checks your Windows pagefile (32 GB+ recommended to prevent streaming stutter and OOM crashes) and helps configure it automatically or manually.",
    ),
    // --- Settings -> Game & Cache ---
    button(
        What::Browse,
        Scope::Settings(SettingsSub::Game),
        "BROWSE",
        [1004, 116, 112, 38],
        "Locate game_scarlett_master.exe. Detected automatically when the launcher is placed in the game's folder.",
    ),
    Widget {
        what: What::SkipIntro,
        scope: Scope::Settings(SettingsSub::Game),
        kind: Kind::Switch,
        label: "Skip starting intro",
        help: "Skips only the game's 4K startup intro movie. In-game cutscenes, TVs, phone calls, and menu backgrounds still play normally.",
        at: [260, 166, 418, 44],
    },
    Widget {
        what: What::Prepare,
        scope: Scope::Settings(SettingsSub::Game),
        kind: Kind::Switch,
        label: "Auto-warm before playing",
        help: "Automatically translates shaders and warms used pipelines before each launch. Quick when already up to date.",
        at: [698, 166, 418, 44],
    },
    Widget {
        what: What::Prompts,
        scope: Scope::Settings(SettingsSub::Game),
        kind: Kind::Dropdown,
        label: "Button prompts",
        help: "Replaces the game's Xbox controller button icons with PlayStation symbols or keyboard key caps (LARP_PROMPTS).",
        at: [260, 218, 856, 46],
    },
    button(
        What::Shaders,
        Scope::Settings(SettingsSub::Game),
        "TRANSLATE SHADERS",
        [260, 452, 274, 40],
        "Translates the game's shaders ahead of time. Run once after updates or renderer changes.",
    ),
    button(
        What::Warm,
        Scope::Settings(SettingsSub::Game),
        "BUILD PIPELINES",
        [551, 452, 274, 40],
        "Starts the game to build every pipeline earlier runs met, then closes it: after a driver or program update, so the next start is quick. Takes minutes the first time.",
    ),
    button(
        What::WarmAll,
        Scope::Settings(SettingsSub::Game),
        "WARM ALL",
        [842, 452, 274, 40],
        "Compiles every known pipeline. Long the first time; resumes where it stopped.",
    ),
    button(
        What::ClearCaches,
        Scope::Settings(SettingsSub::Game),
        "CLEAR CACHES",
        [260, 452, 274, 40],
        "Deletes translated shaders, compiled pipelines and cached images. Saves, settings and profiles stay; the next launch rebuilds them.",
    ),
    // --- Profiles tab ---
    button(
        What::ImportXbox,
        Scope::Tab(Tab::Profiles),
        "IMPORT XBOX SAVE",
        [480, 68, 148, 34],
        "Imports saves copied off an Xbox (a save tool's export: its .zip, or the container-index.json in its folder) into the active save profile. Its current saves are backed up first.",
    ),
    button(
        What::SavesFolder,
        Scope::Tab(Tab::Profiles),
        "SAVES FOLDER",
        [636, 68, 140, 34],
        "Where saves, save profiles, their backups and the game's settings are kept. Pick a folder to move them; the current ones can be copied there.",
    ),
    button(
        What::SavesDefault,
        Scope::Tab(Tab::Profiles),
        "DEFAULT FOLDER",
        [784, 68, 144, 34],
        "Goes back to the default folder (%LOCALAPPDATA%\\revictory\\data). Nothing is deleted.",
    ),
    button(
        What::ProfileNew,
        Scope::Tab(Tab::Profiles),
        "+ NEW PROFILE",
        [936, 68, 140, 34],
        "Creates a new isolated save profile (empty for a fresh game, or copied from the active profile).",
    ),
    button(
        What::ProfileDuplicate,
        Scope::Tab(Tab::Profiles),
        "DUPLICATE",
        [564, 493, 116, 36],
        "Copies the active profile's saves into a new profile so you can test or branch safely.",
    ),
    button(
        What::ProfileRename,
        Scope::Tab(Tab::Profiles),
        "RENAME",
        [688, 493, 110, 36],
        "Renames the selected custom save profile without losing its saves. The Default profile is protected.",
    ),
    button(
        What::ProfileFolder,
        Scope::Tab(Tab::Profiles),
        "OPEN FOLDER",
        [806, 493, 134, 36],
        "Opens the active save profile's folder in Explorer.",
    ),
    button(
        What::ProfileDelete,
        Scope::Tab(Tab::Profiles),
        "DELETE",
        [948, 493, 112, 36],
        "Permanently deletes the selected custom save profile. The Default profile is protected.",
    ),
];

/// Decoded GDI+ bitmaps kept for the process's life.
struct Assets {
    background: usize,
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
        let release: unsafe extern "system" fn(*mut c_void) -> u32 =
            std::mem::transmute(*vtbl.add(2));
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
        Assets { background }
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
    status: String,
    cache: CacheHealth,
    progress: Option<Progress>,
    gpu: Option<AdapterInfo>,
    gpus: Vec<AdapterInfo>,
    pagefile: PagefileInfo,
    title_data_dir: Option<PathBuf>,
    profiles: Vec<ProfileInfo>,
    /// The key binding (`controls::ACTIONS` index) waiting for a key press.
    capturing: Option<usize>,
    /// The key binding box under the pointer.
    hot_key: Option<usize>,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);
static DPI: AtomicU32 = AtomicU32::new(96);

fn with<R>(f: impl FnOnce(&mut State) -> R) -> Option<R> {
    STATE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_mut()
        .map(f)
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

/// Whether larp has something for `what` to drive. The rest of ReVictory's controls
/// (its renderer, memory and quality switches, ray-tracing switches, shader
/// translation and warming) are not shown: larp has its own renderer and builds
/// its pipelines as the game runs.
fn on_larp(what: What) -> bool {
    !matches!(
        what,
        What::Ultrawide
            | What::GpuSelect
            | What::RayTracing
            | What::PcQuality
            | What::HwRt
            | What::PresetFast
            | What::Safe
            | What::Threads
            | What::Inplace
            | What::AdvancedToggle
            | What::Fast
            | What::Stream
            | What::Soft
            | What::GpuOpt
            | What::Log
            | What::Prepare
            | What::Shaders
            | What::WarmAll
    )
}

fn widget_visible(w: &Widget, s: &State) -> bool {
    // (Whose frame generation: a choice on NVIDIA cards only; elsewhere it is
    // FSR's, the version the card offers. The FSR version is a choice on every card.)
    if !on_larp(w.what)
        || (w.what == What::FramegenVersion && !s.choices.nvidia)
    {
        return false;
    }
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
        w.scope == Scope::Settings(sub)
            && matches!(w.kind, Kind::Dropdown | Kind::Switch | Kind::Button)
    })
}

/// [`first_inspectable`] among the widgets shown now: a hidden one (the
/// FAST switch with the advanced engine options off) is not explained.
fn first_shown(s: &State, sub: SettingsSub) -> Option<usize> {
    WIDGETS.iter().enumerate().position(|(_, w)| {
        w.scope == Scope::Settings(sub)
            && matches!(w.kind, Kind::Dropdown | Kind::Switch | Kind::Button)
            && widget_visible(w, s)
    })
}

fn upscaler_render_size(profile_idx: usize, (w, h): (u32, u32)) -> Option<(u32, u32)> {
    let scale: f32 = match profile_idx {
        1 => 2.0 / 3.0,
        2 => 1.0 / 1.7,
        3 => 0.5,
        4 => 1.0 / 3.0,
        5 => 1.0,
        _ => return None,
    };
    Some(((w as f32 * scale) as u32, (h as f32 * scale) as u32))
}

fn aspect_label(w: u32, h: u32) -> &'static str {
    let ratio = w as f64 / h.max(1) as f64;
    if (ratio - 16.0 / 9.0).abs() < 0.03 {
        "16:9 Standard"
    } else if (ratio - 16.0 / 10.0).abs() < 0.03 {
        "16:10 Widescreen"
    } else if (ratio - 21.0 / 9.0).abs() < 0.12 {
        "21:9 Ultrawide"
    } else if (ratio - 32.0 / 9.0).abs() < 0.15 {
        "32:9 Super UW"
    } else if ratio > 16.0 / 9.0 {
        "Ultrawide"
    } else {
        "Custom"
    }
}

/// The texts a dropdown offers, and which index is active.
fn values(what: What, c: &Choices) -> (Vec<String>, usize) {
    values_for(what, c, &[])
}

fn values_for(what: What, c: &Choices, save_profiles: &[ProfileInfo]) -> (Vec<String>, usize) {
    let fixed = |names: &[&str], at: usize| (names.iter().map(|n| (*n).to_owned()).collect(), at);
    match what {
        What::ControlsMode => fixed(&CONTROLS_MODES.map(|(_, name)| name), c.controls_mode.min(CONTROLS_MODES.len() - 1)),
        What::MouseSens => {
            let mut all: Vec<String> = controls::SENSITIVITIES.iter().map(|v| format!("{v}x")).collect();
            // A value the list does not hold (set in the game's F10 page):
            // shown as it is, after the list, and kept.
            let same = |v: &&str| v.parse::<f32>().ok() == c.mouse.sensitivity.parse::<f32>().ok();
            match controls::SENSITIVITIES.iter().position(same) {
                Some(at) => (all, at),
                None => {
                    all.push(format!("{}x ({})", c.mouse.sensitivity, i18n::tr("custom")));
                    let at = all.len() - 1;
                    (all, at)
                }
            }
        }
        What::Fsr => {
            let out = c.effective_output();
            if out == (3840, 2160) {
                fixed(&PROFILES.map(|(_, name)| name), c.fsr)
            } else {
                let names = PROFILES
                    .iter()
                    .enumerate()
                    .map(
                        |(i, (_, fallback))| match (i, upscaler_render_size(i, out)) {
                            (1, Some((rw, rh))) => format!("Quality ({rw}\u{00d7}{rh})"),
                            (2, Some((rw, rh))) => format!("Balanced ({rw}\u{00d7}{rh})"),
                            (3, Some((rw, rh))) => format!("Performance ({rw}\u{00d7}{rh})"),
                            (4, Some((rw, rh))) => format!("Ultra Performance ({rw}\u{00d7}{rh})"),
                            (5, Some((rw, rh))) => format!("Native ({rw}\u{00d7}{rh})"),
                            _ => (*fallback).to_owned(),
                        },
                    )
                    .collect();
                (names, c.fsr.min(PROFILES.len() - 1))
            }
        }
        What::FsrVersion => {
            if c.nvidia {
                fixed(
                    &["FSR 4", "FSR 3.1", "NVIDIA DLSS"],
                    if c.dlss { 2 } else { usize::from(!c.fsr4) },
                )
            } else {
                fixed(&["FSR 4", "FSR 3.1"], usize::from(!c.fsr4))
            }
        }
        // larp's FSR frame generation is the newest the card has (FSR 4's on
        // the cards with it, else FSR 3.1's): no choice of its version. DLSS's
        // 2x to 4x on NVIDIA cards.
        What::FramegenVersion => {
            if c.nvidia {
                fixed(
                    &["AMD FSR", "DLSS FG (2x)", "DLSS FG (3x)", "DLSS FG (4x)"],
                    match c.dlss_fg {
                        2..=4 => usize::from(c.dlss_fg - 1),
                        _ => 0,
                    },
                )
            } else {
                fixed(&["AMD FSR"], 0)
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
                        && let Some((mw, mh)) = crate::support::resolution::primary_monitor_size()
                    {
                        if super::choices::larp_takes((mw, mh)) {
                            format!("Native ({mw}\u{00d7}{mh})")
                        } else {
                            // Not one of the game's sizes: the game keeps its own.
                            format!("Native ({mw}\u{00d7}{mh}: not offered, 4K)")
                        }
                    } else {
                        (*label).to_owned()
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
                names.push(format!("{cur} (Custom)"));
                names.len() - 1
            };
            (names, at)
        }
        What::Console => fixed(&["Xbox Series X", "Xbox Series S"], usize::from(c.series_s)),
        What::Inplace => fixed(&INPLACE_MODES, usize::from(c.inplace.min(2))),
        What::Threads => {
            let cpus = logical_cpus();
            let names: Vec<String> = THREAD_PROFILES
                .iter()
                .enumerate()
                .map(|(i, (_, label))| {
                    let (thin, wide) = threads_for(i, cpus);
                    format!("{label} ({thin} thin \u{00b7} {wide} wide)")
                })
                .collect();
            (names, c.threads.min(THREAD_PROFILES.len() - 1))
        }
        What::Prompts => {
            let names: Vec<String> = PROMPT_STYLES
                .iter()
                .map(|(_, label)| (*label).to_owned())
                .collect();
            (names, c.prompts.min(PROMPT_STYLES.len() - 1))
        }
        What::HomeProfile => {
            if save_profiles.is_empty() {
                return (vec!["Default (Player)".to_owned()], 0);
            }
            let names: Vec<String> = save_profiles
                .iter()
                .map(|p| {
                    if p.is_default {
                        format!("{} ({})", p.name, p.gamertag)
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
            let near = |v: &str| matches!((v.parse::<f64>(), c.cap.parse::<f64>()), (Result::Ok(a), Result::Ok(b)) if (a - b).abs() < 0.05);
            match CAPS.iter().position(|(v, _)| near(v)) {
                Some(at) => fixed(&CAPS.map(|(_, name)| name), at),
                None => {
                    let mut all: Vec<String> = CAPS.iter().map(|(_, n)| (*n).to_owned()).collect();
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
        What::ControlsMode => c.controls_mode = at.min(CONTROLS_MODES.len() - 1),
        What::MouseSens => {
            // (Past the list: the custom value, kept as it is.)
            if let Some(v) = controls::SENSITIVITIES.get(at) {
                c.mouse.sensitivity = (*v).to_owned();
            }
        }
        What::Fsr => c.fsr = at.min(PROFILES.len() - 1),
        What::FsrVersion => match at {
            _ if {
                // Picked by hand: kept over the default (FSR 3.1).
                c.fsr_chosen = true;
                false
            } => {}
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
            // The upscaler stays as chosen: larp's frame generators each
            // work with each upscaler (this switched FSR to DLSS unasked).
            1..=3 if c.nvidia => {
                c.dlss_fg = at as u8 + 1;
            }
            _ => {
                c.dlss_fg = 0;
            }
        },
        What::Resolution => {
            if let Some((key, _)) = OUTPUT_RESOLUTIONS.get(at) {
                c.output = (*key).to_owned();
                let (w, h) = c.effective_output();
                c.ultrawide = crate::support::resolution::is_non_16_9(w, h);
            }
        }
        What::Console => c.series_s = at == 1,
        What::Inplace => c.inplace = at.min(2) as u8,
        What::Threads => c.threads = at.min(THREAD_PROFILES.len() - 1),
        What::Prompts => c.prompts = at.min(PROMPT_STYLES.len() - 1),
        What::HomeProfile => {
            if let Some(p) = save_profiles.get(at) {
                c.save_profile = if p.is_default {
                    String::new()
                } else {
                    p.name.clone()
                };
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
        What::HideCursor => &mut c.hide_cursor,
        What::RayTracing => &mut c.ray_tracing,
        What::HwRt => &mut c.hw_rt,
        What::PcQuality => &mut c.pc_quality,
        What::Fast => &mut c.fast,
        What::Stream => &mut c.stream,
        What::Soft => &mut c.soft,
        What::Log => &mut c.log,
        What::GpuOpt => &mut c.gpu_opt,
        What::Prepare => &mut c.prepare,
        What::SkipIntro => &mut c.skip_intro,
        What::InvertY => &mut c.mouse.invert_y,
        What::WheelInvert => &mut c.mouse.wheel_invert,
        What::AutoCenter => &mut c.mouse.auto_center,
        What::KeyboardDriving => &mut c.mouse.keyboard_driving,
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
        What::HwRt => c.ray_tracing,
        What::Threads => c.fast,
        What::GpuSelect => !BUSY.load(Ordering::Acquire),
        What::HomeProfile | What::ProfileNew | What::ProfileDuplicate | What::ImportXbox => {
            !BUSY.load(Ordering::Acquire)
        }
        What::ProfileRename | What::ProfileDelete => {
            !BUSY.load(Ordering::Acquire) && !profiles::is_default_name(&c.save_profile)
        }
        What::HomePlay | What::DockPlay => {
            (!BUSY.load(Ordering::Acquire) && !matches!(cache, CacheHealth::Checking))
                || has_progress
        }
        What::Shaders | What::Warm | What::WarmAll => !BUSY.load(Ordering::Acquire),
        What::ClearCaches => {
            !BUSY.load(Ordering::Acquire) && !matches!(cache, CacheHealth::Checking)
        }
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
        CacheHealth::Checking => ("Checking cache...".into(), SUBTEXT),
        CacheHealth::Cold => ("Cache empty \u{2014} Translate & Warm needed".into(), AMBER),
        CacheHealth::NeedsWork(c) => match (!c.shaders_fresh, c.used_missing > 0) {
            (true, true) => (
                format!(
                    "Shaders stale \u{00b7} {} used to warm",
                    fmt_num(c.used_missing)
                ),
                AMBER,
            ),
            (true, false) => ("Shaders out of date for current settings".into(), AMBER),
            (false, true) => (
                format!(
                    "{} of {} used pipelines to warm",
                    fmt_num(c.used_missing),
                    fmt_num(c.used_total)
                ),
                AMBER,
            ),
            (false, false) => ("Up to date".into(), GOOD),
        },
        // larp builds its pipelines as the game runs: nothing to prepare.
        CacheHealth::Warm(_) => ("Ready to play".into(), GOOD),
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
pub(super) struct Canvas {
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
                let rect = RectF {
                    X: x,
                    Y: y,
                    Width: w,
                    Height: h,
                };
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

    pub(super) fn fill_rect_argb(&self, at: [i32; 4], argb: u32) {
        let [x, y, w, h] = at.map(|v| px(v) as f32);
        let mut brush = null_mut();
        // SAFETY: a brush of ours on a live canvas.
        unsafe {
            GdipCreateSolidFill(argb, &mut brush);
            GdipFillRectangle(self.graphics, brush.cast(), x, y, w, h);
            GdipDeleteBrush(brush.cast());
        }
    }

    pub(super) fn round_argb(&self, at: [i32; 4], radius: i32, argb: u32) {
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

    pub(super) fn stroke_round_argb(&self, at: [i32; 4], radius: i32, width: f32, argb: u32) {
        self.path(at, radius, |path| {
            let mut pen = null_mut();
            // SAFETY: a pen of ours on a live canvas.
            unsafe {
                GdipCreatePen1(
                    argb,
                    width * DPI.load(Ordering::Relaxed) as f32 / 96.0,
                    UnitPixel,
                    &mut pen,
                );
                GdipDrawPath(self.graphics, pen, path);
                GdipDeletePen(pen);
            }
        });
    }

    pub(super) fn line_argb(&self, x1: i32, y1: i32, x2: i32, y2: i32, width: f32, argb: u32) {
        let mut pen = null_mut();
        // SAFETY: a pen of ours on a live canvas.
        unsafe {
            GdipCreatePen1(
                argb,
                width * DPI.load(Ordering::Relaxed) as f32 / 96.0,
                UnitPixel,
                &mut pen,
            );
            GdipDrawLine(
                self.graphics,
                pen,
                px(x1) as f32,
                px(y1) as f32,
                px(x2) as f32,
                px(y2) as f32,
            );
            GdipDeletePen(pen);
        }
    }

    fn gradient_v_argb(&self, at: [i32; 4], top: u32, bottom: u32) {
        let [x, y, w, h] = at.map(|v| px(v) as f32);
        let (from, to) = (
            PointF { X: x, Y: y - 0.5 },
            PointF {
                X: x,
                Y: y + h + 0.5,
            },
        );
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
        let poly = pts.map(|(x, y)| PointF {
            X: x * scale,
            Y: y * scale,
        });
        let mut brush = null_mut();
        // SAFETY: 3-point polygon on a live canvas.
        unsafe {
            GdipCreateSolidFill(argb, &mut brush);
            GdipFillPolygon(
                self.graphics,
                brush.cast(),
                poly.as_ptr(),
                3,
                FillModeAlternate,
            );
            GdipDeleteBrush(brush.cast());
        }
    }

    /// Draws `text` centred in `at` as a filled outline: a heavy rounded
    /// stroke of `outline`, then the letters in `fill` (the old logo's look).
    fn outlined_title(
        &self,
        text: &str,
        at: [i32; 4],
        em: f32,
        fill: u32,
        outline: u32,
        outline_w: f32,
    ) {
        let [x, y, w, h] = at.map(|v| px(v) as f32);
        let scale = DPI.load(Ordering::Relaxed) as f32 / 96.0;
        let text = wide(text);
        // SAFETY: GDI+ objects of ours on a live canvas, released below.
        unsafe {
            let mut family = null_mut();
            for name in ["Arial Black", "Segoe UI Black", "Segoe UI"] {
                if GdipCreateFontFamilyFromName(wide(name).as_ptr(), null_mut(), &mut family) == Ok
                    && !family.is_null()
                {
                    break;
                }
            }
            if family.is_null() {
                return;
            }
            let mut format = null_mut();
            GdipCreateStringFormat(0, 0, &mut format);
            GdipSetStringFormatAlign(format, StringAlignmentCenter);
            GdipSetStringFormatLineAlign(format, StringAlignmentCenter);
            let mut path = null_mut();
            GdipCreatePath(FillModeWinding, &mut path);
            let rect = RectF {
                X: x,
                Y: y,
                Width: w,
                Height: h,
            };
            GdipAddPathString(
                path,
                text.as_ptr(),
                -1,
                family,
                FontStyleBold,
                em * scale,
                &rect,
                format,
            );
            let mut pen = null_mut();
            GdipCreatePen1(outline, outline_w * scale, UnitPixel, &mut pen);
            GdipSetPenLineJoin(pen, LineJoinRound);
            GdipDrawPath(self.graphics, pen, path);
            let mut brush = null_mut();
            GdipCreateSolidFill(fill, &mut brush);
            GdipFillPath(self.graphics, brush.cast(), path);
            GdipDeleteBrush(brush.cast());
            GdipDeletePen(pen);
            GdipDeletePath(path);
            GdipDeleteStringFormat(format);
            GdipDeleteFontFamily(family);
        }
    }

    /// Draws a sharp matte Tactical Slate panel with `1px` architectural hairline border.
    fn slate_panel(&self, at: [i32; 4], fill: u32, border: u32) {
        self.round_argb(at, RADIUS, fill);
        self.stroke_round_argb(at, RADIUS, 1.0, border);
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

    pub(super) fn text(
        &self,
        text: &str,
        at: [i32; 4],
        size: i32,
        weight: i32,
        rgb: u32,
        format: DRAW_TEXT_FORMAT,
    ) {
        let [x, y, w, h] = at.map(px);
        let mut rect = RECT {
            left: x,
            top: y,
            right: x + w,
            bottom: y + h,
        };
        let mut line = wide(i18n::tr(text));
        line.pop();
        // SAFETY: a font of ours, restored and deleted; `line` has `line.len()` UTF-16 units.
        unsafe {
            let font = CreateFontW(
                -px(size),
                0,
                0,
                0,
                weight,
                0,
                0,
                0,
                1,
                0,
                0,
                5,
                0,
                wide("Segoe UI").as_ptr(),
            );
            let old = SelectObject(self.dc, font);
            SetTextColor(self.dc, colour(rgb));
            DrawTextW(
                self.dc,
                line.as_mut_ptr(),
                line.len() as i32,
                &mut rect,
                format | DT_NOPREFIX,
            );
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
        What::SubControls => Some(SettingsSub::Controls),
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

    // Top-left 3px amber brand mark + crisp wide-tracked wordmark + version + VGLALALA credit.
    c.fill_rect_argb([18, 15, 3, 16], 0xff00_0000 | ACCENT);
    c.text("REVICTORY", [30, 6, 102, 18], 13, 700, INK, LINE);
    c.text(
        concat!("v", env!("CARGO_PKG_VERSION")),
        [130, 7, 56, 17],
        10,
        600,
        FAINT,
        LINE,
    );
    c.text(
        "RDNA 3 \u{00b7} by VGLALALA",
        [30, 25, 154, 15],
        9,
        700,
        ACCENT,
        LINE,
    );
    c.line_argb(192, 0, 192, TOP_H, 1.0, HAIRLINE_SOFT_ARGB);

    // Top-right flat hairline-bounded GPU status readout (clickable on multi-GPU PCs).
    if let Some(gpu) = &s.gpu {
        let (vendor_lbl, col) = gpu_accent(Some(gpu));
        let pill_idx = WIDGETS.iter().position(|w| w.what == What::GpuSelect);
        let hot = pill_idx.is_some() && s.hot == pill_idx;
        let multi = s.gpus.len() > 1;
        let cell = [794, 0, 216, TOP_H];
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
        c.text(
            &text,
            [cell[0] + 28, 0, cell[2] - 28 - right_pad, TOP_H],
            11,
            600,
            if hot && multi { INK } else { SUBTEXT },
            LINE,
        );
        if multi {
            c.text(
                "\u{21c4}",
                [cell[0] + cell[2] - 26, 0, 20, TOP_H],
                12,
                700,
                if hot { ACCENT } else { DIM },
                LINE | DT_CENTER,
            );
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
                    c.fill_rect_argb(
                        [w.at[0], w.at[1] + w.at[3] - 2, w.at[2], 2],
                        0xff00_0000 | ACCENT,
                    );
                    c.text(w.label, w.at, 12, 700, INK, LINE | DT_CENTER);
                } else {
                    if hot {
                        c.fill_rect_argb(w.at, 0xff12151c);
                    }
                    c.text(
                        w.label,
                        w.at,
                        12,
                        600,
                        if hot { INK } else { DIM },
                        LINE | DT_CENTER,
                    );
                }
                c.line_argb(
                    w.at[0] + w.at[2],
                    0,
                    w.at[0] + w.at[2],
                    TOP_H,
                    1.0,
                    HAIRLINE_SOFT_ARGB,
                );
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
                // The language button names the other language.
                let label = if w.what == What::Language && i18n::chinese() { "EN" } else { w.label };
                c.text(
                    label,
                    w.at,
                    if w.what == What::Language { 11 } else { 13 },
                    600,
                    if hot { 0xffffff } else { DIM },
                    LINE | DT_CENTER,
                );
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
        c.text("CANCEL", w.at, 14, 700, fg, LINE | DT_CENTER);
    } else if !exe_ok && !busy {
        let (fill, border, fg) = if hot {
            (0xff00_0000 | ACCENT_HOT, 0xff00_0000 | ACCENT_HOT, INK_DARK)
        } else {
            (0x2200_0000 | ACCENT, 0xff00_0000 | ACCENT, ACCENT)
        };
        c.slate_panel(w.at, fill, border);
        c.text("LOCATE GAME", w.at, 13, 700, fg, LINE | DT_CENTER);
    } else if on && matches!(s.cache, CacheHealth::Warm(_)) {
        let fill = if hot { ACCENT_HOT } else { ACCENT };
        c.round_argb(w.at, RADIUS_BIG, 0xff00_0000 | fill);
        let tx = w.at[0] as f32 + 64.0;
        let ty = w.at[1] as f32 + (w.at[3] as f32) * 0.5;
        c.triangle_argb(
            [(tx, ty - 6.0), (tx, ty + 6.0), (tx + 10.0, ty)],
            0xff00_0000 | INK_DARK,
        );
        c.text(
            "LAUNCH",
            [w.at[0] + 16, w.at[1], w.at[2] - 16, w.at[3]],
            15,
            800,
            INK_DARK,
            LINE | DT_CENTER,
        );
    } else if on {
        let (fill, border, fg) = if hot {
            (0xff00_0000 | ACCENT_HOT, 0xff00_0000 | ACCENT_HOT, INK_DARK)
        } else {
            (0x2400_0000 | ACCENT, 0xff00_0000 | ACCENT, ACCENT)
        };
        c.slate_panel(w.at, fill, border);
        c.text("WARM FIRST", w.at, 13, 700, fg, LINE | DT_CENTER);
    } else if busy {
        c.slate_panel(w.at, PANEL_BG_ARGB, HAIRLINE_ARGB);
        c.text("BUSY...", w.at, 13, 700, FAINT, LINE | DT_CENTER);
    } else {
        c.slate_panel(w.at, PANEL_BG_ARGB, HAIRLINE_ARGB);
        c.text("CHECKING...", w.at, 13, 700, DIM, LINE | DT_CENTER);
    }
}

fn draw_status_strip(c: &Canvas, s: &State, idx: usize, area: [i32; 4]) {
    if let Some(p) = &s.progress {
        let x = area[0] + 4;
        let w = area[2] - 12;
        let row1_y = area[1] + 5;
        c.fill_rect_argb([x, row1_y + 4, 3, 12], 0xff00_0000 | ACCENT);
        let heading = if p.steps > 1 {
            format!(
                "STEP {}/{} \u{00b7} {}",
                p.step,
                p.steps,
                p.title.to_ascii_uppercase()
            )
        } else {
            p.title.to_ascii_uppercase()
        };
        c.text(&heading, [x + 12, row1_y, w - 106, 20], 12, 700, INK, LINE);
        let pct_text = (p.done.min(p.total) * 100)
            .checked_div(p.total)
            .map_or_else(|| "WORKING".to_owned(), |pct| format!("{pct}%"));
        let pct_col = if p.total > 0 && p.done >= p.total {
            GOOD
        } else {
            ACCENT
        };
        c.text(
            &pct_text,
            [x + w - 92, row1_y, 92, 20],
            12,
            700,
            pct_col,
            LINE | DT_RIGHT,
        );

        let bar = [x, area[1] + 30, w, 6];
        c.fill_rect_argb(bar, 0xff1b1f29);
        let fill_w = if p.total > 0 {
            ((w as f64) * (p.done.min(p.total) as f64 / p.total as f64)).round() as i32
        } else {
            (w / 4).max(40)
        };
        if fill_w > 0 {
            let fill = [bar[0], bar[1], fill_w.clamp(8, w), bar[3]];
            let col = if p.total > 0 && p.done >= p.total {
                GOOD
            } else {
                ACCENT
            };
            c.fill_rect_argb(fill, 0xff00_0000 | col);
        }
        c.text(&p.detail, [x, area[1] + 41, w, 20], 11, 400, DIM, LINE);
        return;
    }

    let hot = s.hot == Some(idx);
    if hot {
        c.round_argb(area, RADIUS, 0xff12151c);
    }

    let exe_ok = Path::new(&s.choices.exe).is_file();
    let busy = BUSY.load(Ordering::Acquire);
    let is_error = s.status.starts_with("Ended with") || s.status.starts_with("Not started");
    let (bar_col, state_label, state_col) = if busy {
        (ACCENT, "WORKING", ACCENT)
    } else if !exe_ok {
        (AMBER, "GAME EXECUTABLE MISSING", AMBER)
    } else if is_error {
        (DANGER_FG, "LAST RUN ERROR", DANGER_FG)
    } else if matches!(s.cache, CacheHealth::Checking) {
        (DIM, "CHECKING CACHE", SUBTEXT)
    } else if !matches!(s.cache, CacheHealth::Warm(_)) {
        (AMBER, "CACHE NEEDS WARM", AMBER)
    } else if s.pagefile.needs_attention() {
        (AMBER, "PAGEFILE ATTENTION", AMBER)
    } else {
        (GOOD, "READY TO LAUNCH", INK)
    };

    // Signature 3px vertical status bar.
    c.fill_rect_argb([area[0] + 4, area[1] + 14, 3, 36], 0xff00_0000 | bar_col);
    c.text(
        state_label,
        [area[0] + 18, area[1] + 11, 220, 20],
        12,
        700,
        state_col,
        LINE,
    );

    if s.tab != Tab::Play {
        let prof_name = profiles::display_name(&s.choices.save_profile);
        let tag_lbl = format!("SAVE: {}", prof_name.to_ascii_uppercase());
        let pw = (tag_lbl.len() as i32 * 6 + 18).clamp(84, 190);
        let chip = [area[0] + 226, area[1] + 11, pw, 20];
        c.slate_panel(chip, PANEL_BG_ARGB, BORDER_CRISP_ARGB);
        c.text(&tag_lbl, chip, 10, 700, SUBTEXT, LINE | DT_CENTER);
    }

    // Row 2: concise hover help, live message, or clean telemetry line.
    let has_live_msg =
        !s.status.is_empty() && s.status != "Ready." && !s.status.starts_with("Choose the game");
    let hovered_help = s
        .hot
        .map(|i| &WIDGETS[i])
        .filter(|w| {
            !matches!(w.what, What::HomeStatusArea | What::DockStatusArea)
                && (w.scope == Scope::Global || s.tab == Tab::Play || s.tab == Tab::Profiles)
        })
        .map(|w| w.help);

    let (detail, detail_col): (String, u32) = if let Some(help) = hovered_help {
        (help.to_owned(), SUBTEXT)
    } else if busy {
        (s.status.clone(), ACCENT)
    } else if is_error {
        (s.status.clone(), DANGER_FG)
    } else if has_live_msg {
        (s.status.clone(), GOOD)
    } else if !exe_ok {
        (format!("Select {TITLE} to enable launching."), AMBER)
    } else if matches!(s.cache, CacheHealth::Cold | CacheHealth::NeedsWork(_)) {
        let (msg, col) = cache_summary(s.cache);
        (
            format!("{msg} \u{00b7} Click WARM FIRST or open Settings"),
            col,
        )
    } else if s.pagefile.health() == PagefileHealth::Low {
        (
            format!(
                "Windows pagefile is {} (32 GB+ recommended) \u{00b7} Click for setup helper",
                s.pagefile.live_gb_text()
            ),
            AMBER,
        )
    } else if s.pagefile.health() == PagefileHealth::PendingReboot {
        (
            format!(
                "Pagefile set to {} \u{00b7} Restart Windows before playing so it takes effect",
                s.pagefile.configured_text()
            ),
            AMBER,
        )
    } else {
        let (cache_lbl, _) = cache_summary(s.cache);
        let overrides = extra(&s.choices.extra).len();
        if overrides > 0 {
            (
                format!(
                    "{cache_lbl} \u{00b7} F1 menu synced \u{00b7} {overrides} override{}",
                    if overrides == 1 { "" } else { "s" }
                ),
                DIM,
            )
        } else {
            (
                format!("{cache_lbl} \u{00b7} F1 overlay & F3 telemetry synced"),
                DIM,
            )
        }
    };
    c.text(
        &detail,
        [area[0] + 18, area[1] + 34, area[2] - 26, 20],
        11,
        400,
        detail_col,
        LINE,
    );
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
            "NVIDIA GPU SUPPORT IS WIP  \u{00b7}  AUTO-COMPATIBILITY ACTIVE",
            [banner[0] + 8, banner[1], banner[2] - 12, banner[3]],
            10,
            700,
            AMBER,
            LINE | DT_CENTER,
        );
    }

    // The repository's name as the emblem (in the old logo's look: white, a
    // heavy dark outline) + crisp centered subtitle underneath.
    let _ = a;
    let (draw_w, draw_h) = (760, 120);
    let hero_top = if has_nv_banner { 98 } else { 64 };
    let hero_bot = strip_y - 44;
    let lx = (WIDTH - draw_w) / 2;
    let ly = hero_top + ((hero_bot - hero_top) - draw_h) / 2;
    c.outlined_title(
        "ReVictory-RDNA3",
        [lx, ly, draw_w, draw_h],
        76.0,
        0xffffffff,
        0xff2a0f3d,
        9.0,
    );

    let target_name = if s.choices.series_s {
        "XBOX SERIES S"
    } else {
        "XBOX SERIES X"
    };
    let subtitle = format!(
        "{target_name}  \u{00b7}  DIRECT3D 12 RUNTIME  \u{00b7}  F1 OVERLAY & F3 TELEMETRY"
    );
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
    let manage_idx = WIDGETS
        .iter()
        .position(|w| w.what == What::HomeProfileManage);
    let drop_idx = WIDGETS.iter().position(|w| w.what == What::HomeProfile);
    c.text(
        "SAVE PROFILE",
        [22, strip_y + 12, 130, 16],
        10,
        700,
        DIM,
        LINE,
    );
    let prof_meta = match active_profile(&s.choices, &s.profiles) {
        Some(p) if p.files > 0 => format!(
            "{} \u{00b7} {} files",
            profiles::format_size(p.bytes),
            p.files
        ),
        _ => "Empty save".to_owned(),
    };
    c.text(
        &prof_meta,
        [118, strip_y + 12, 128, 16],
        10,
        600,
        FAINT,
        LINE,
    );
    c.text(
        "Manage \u{203a}",
        [244, strip_y + 12, 70, 16],
        11,
        600,
        if s.hot == manage_idx {
            ACCENT_HOT
        } else {
            ACCENT
        },
        LINE | DT_RIGHT,
    );
    if let Some(di) = drop_idx {
        let dw = &WIDGETS[di];
        let open = s
            .open_dropdown
            .as_ref()
            .is_some_and(|d| d.what == What::HomeProfile);
        let hot = s.hot == Some(di) || open;
        c.slate_panel(
            dw.at,
            if hot { PANEL_HOVER_ARGB } else { INPUT_BG_ARGB },
            if open {
                0xff00_0000 | ACCENT
            } else if hot {
                BORDER_HOT_ARGB
            } else {
                BORDER_CRISP_ARGB
            },
        );
        let (all, at) = values_for(What::HomeProfile, &s.choices, &s.profiles);
        let label = all.get(at).map_or("Default", String::as_str);
        c.text(
            label,
            [dw.at[0] + 10, dw.at[1], dw.at[2] - 32, dw.at[3]],
            12,
            600,
            INK,
            LINE,
        );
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
    if let Some((n, w)) = WIDGETS
        .iter()
        .enumerate()
        .find(|(_, w)| w.what == What::HomeDisplayCard)
    {
        let hot = s.hot == Some(n);
        if hot {
            c.fill_rect_argb(
                [w.at[0] + 1, w.at[1] + 1, w.at[2] - 2, w.at[3] - 2],
                0xff14171f,
            );
        }
        c.text(
            "DISPLAY & UPSCALING",
            [w.at[0] + 22, w.at[1] + 14, 190, 16],
            10,
            700,
            DIM,
            LINE,
        );
        c.text(
            "Configure \u{203a}",
            [w.at[0] + w.at[2] - 94, w.at[1] + 14, 72, 16],
            11,
            600,
            if hot { ACCENT } else { FAINT },
            LINE | DT_RIGHT,
        );

        let (out_w, out_h) = s.choices.effective_output();
        let (caps, cap_i) = values(What::Cap, &s.choices);
        let cap_lbl = caps.get(cap_i).map_or("30 fps", String::as_str);
        // "UW": larp's ultrawide view, which 3440x1440 gets (the launcher's
        // own ultrawide switch does nothing on larp).
        let res_line =
            if (out_w, out_h) == (3440, 1440) {
                format!("{out_w}\u{00d7}{out_h} UW  \u{00b7}  {cap_lbl}")
            } else {
                format!("{out_w}\u{00d7}{out_h}  \u{00b7}  {cap_lbl}")
            };
        c.text(
            &res_line,
            [w.at[0] + 22, w.at[1] + 36, w.at[2] - 44, 22],
            14,
            700,
            INK,
            LINE,
        );

        let fsr_on = s.choices.fsr != 0;
        let up_line = if s.choices.series_s && !fsr_on {
            "Xbox Series S mode".to_owned()
        } else if !fsr_on {
            "Native / Game Upscaler".to_owned()
        } else {
            let eng = if s.choices.nvidia && s.choices.dlss {
                "DLSS"
            } else if s.choices.fsr4 {
                // A FidelityFX build of the user's own (FSR 4 Lite) in the game's folder.
                let own = Path::new(&s.choices.exe).parent().and_then(super::own_fidelityfx).is_some();
                if own { "FSR 4 (own build)" } else { "FSR 4" }
            } else {
                "FSR 3.1"
            };
            let tier = match s.choices.fsr {
                1 => "Quality",
                2 => "Balanced",
                3 => "Performance",
                4 => "Ultra Performance",
                5 => "Native",
                _ => "Performance",
            };
            let fg = if s.choices.framegen {
                match s.choices.dlss_fg {
                    2..=4 if s.choices.nvidia => format!(" \u{00b7} FG {}x", s.choices.dlss_fg),
                    _ => " \u{00b7} FSR FG 2x".into(),
                }
            } else {
                String::new()
            };
            // (No ray-tracing mark: the launcher has no say over it on larp.)
            format!("{eng} {tier}{fg}")
        };
        c.text(
            &up_line,
            [w.at[0] + 22, w.at[1] + 61, w.at[2] - 44, 18],
            11,
            400,
            DIM,
            LINE,
        );
    }
    c.line_argb(682, strip_y, 682, DOCK_Y, 1.0, HAIRLINE_ARGB);

    // --- Column 3 (x = 682..962): SHADER & PIPELINE CACHE ---
    if let Some((n, w)) = WIDGETS
        .iter()
        .enumerate()
        .find(|(_, w)| w.what == What::HomeHealthCard)
    {
        let hot = s.hot == Some(n);
        if hot {
            c.fill_rect_argb(
                [w.at[0] + 1, w.at[1] + 1, w.at[2] - 2, w.at[3] - 2],
                0xff14171f,
            );
        }
        let exe_ok = Path::new(&s.choices.exe).is_file();
        let has_warn = !exe_ok
            || !matches!(s.cache, CacheHealth::Warm(_) | CacheHealth::Checking)
            || s.pagefile.needs_attention();
        c.text(
            "STATUS",
            [w.at[0] + 22, w.at[1] + 14, 150, 16],
            10,
            700,
            DIM,
            LINE,
        );
        let action_hint = if !exe_ok {
            "Browse \u{203a}"
        } else if s.pagefile.needs_attention() && matches!(s.cache, CacheHealth::Warm(_)) {
            "Fix \u{203a}"
        } else {
            "Inspect \u{203a}"
        };
        c.text(
            action_hint,
            [w.at[0] + w.at[2] - 86, w.at[1] + 14, 64, 16],
            11,
            600,
            if has_warn {
                AMBER
            } else if hot {
                GOOD
            } else {
                FAINT
            },
            LINE | DT_RIGHT,
        );

        let (headline, hcol) = if !exe_ok {
            ("Game executable missing".to_owned(), AMBER)
        } else if !matches!(s.cache, CacheHealth::Warm(_) | CacheHealth::Checking) {
            cache_summary(s.cache)
        } else if s.pagefile.health() == PagefileHealth::Low {
            (
                format!("Low pagefile ({})", s.pagefile.live_gb_text()),
                AMBER,
            )
        } else if s.pagefile.health() == PagefileHealth::PendingReboot {
            ("Restart Windows for pagefile".to_owned(), AMBER)
        } else {
            cache_summary(s.cache)
        };
        c.text(
            &headline,
            [w.at[0] + 22, w.at[1] + 36, w.at[2] - 40, 22],
            14,
            700,
            hcol,
            LINE,
        );

        let sub_line = format!(
            "larp{}",
            if s.choices.skip_intro {
                " \u{00b7} Skip Intro"
            } else {
                ""
            }
        );
        c.text(
            &sub_line,
            [w.at[0] + 22, w.at[1] + 61, w.at[2] - 40, 18],
            11,
            400,
            DIM,
            LINE,
        );
    }
    c.line_argb(962, strip_y, 962, DOCK_Y, 1.0, HAIRLINE_ARGB);

    // --- Column 4 (x = 962..1152): BUILD TARGET ---
    c.text("TARGET", [984, strip_y + 14, 146, 16], 10, 700, DIM, LINE);
    let console_lbl = if s.choices.series_s {
        "Xbox Series S"
    } else {
        "Xbox Series X"
    };
    c.text(
        console_lbl,
        [984, strip_y + 36, 146, 22],
        14,
        700,
        INK,
        LINE,
    );
    let extra_tag = if s.choices.borderless {
        "Borderless \u{00b7} F1"
    } else {
        "Windowed \u{00b7} F1"
    };
    c.text(extra_tag, [984, strip_y + 61, 146, 18], 11, 400, DIM, LINE);

    // Solid bottom command bar (`y = DOCK_Y..HEIGHT`).
    c.fill_rect_argb([0, DOCK_Y, WIDTH, DOCK_H], DOCK_BAR_ARGB);
    c.line_argb(0, DOCK_Y, WIDTH, DOCK_Y, 1.0, HAIRLINE_ARGB);
    if let Some((n, w)) = WIDGETS
        .iter()
        .enumerate()
        .find(|(_, w)| w.what == What::HomeStatusArea)
    {
        draw_status_strip(c, s, n, w.at);
    }
    if let Some((n, w)) = WIDGETS
        .iter()
        .enumerate()
        .find(|(_, w)| w.what == What::HomePlay)
    {
        draw_play_button(c, s, n, w);
    }
}

/// Crisp single-line subtitle shown directly beneath wide single-column setting rows.
fn short_row_desc(what: What) -> Option<&'static str> {
    Some(match what {
        What::Resolution => {
            "Output resolution. 3440\u{00d7}1440 gets the Hor+ ultrawide view."
        }
        What::Ultrawide => {
            "True Hor+ camera perspective for 16:10, 21:9, and 32:9 monitors without stretch."
        }
        What::Cap => "Target framerate cap; synced live with the in-game F1 overlay.",
        What::Borderless => "Borderless fullscreen window matching your desktop display.",
        What::HideCursor => {
            "No mouse cursor over the game picture (shown again in the settings menu)."
        }
        What::Console => "Emulated console profile (internal resolution targets and memory tier).",
        What::Fsr => "PC upscaling render tier (NVIDIA DLSS or AMD FSR) in place of the game's.",
        What::FsrVersion => {
            "Active upscaling backend (NVIDIA DLSS via Streamline, AMD FSR 4, or FSR 3.1)."
        }
        What::Framegen => {
            "Interpolates generated frames between real frames (requires a PC upscaler)."
        }
        What::FramegenVersion => {
            "Selects DLSS Frame Generation (2x/3x/4x + Reflex) or AMD FSR Frame Gen."
        }
        What::RayTracing => {
            "Enables the title's ray-traced indirect illumination (~30% heavier GPU load)."
        }
        What::HwRt => {
            "Ray-tracing structures built on the GPU (VICTORY_HW_RT=1); RT-core tracing off for now. Experimental."
        }
        What::PcQuality => {
            "Tuned PC High quality tiers, small-object cull 1.35, and 0.85 LOD scale."
        }
        What::SkipIntro => "Skips only the 4K startup intro movie.",
        What::Prepare => "Translates shaders & warms pipelines before launch.",
        _ => return None,
    })
}

fn draw_row_switch(c: &Canvas, w: &Widget, set: bool, on: bool, hot: bool) {
    let [x, y, wide, h] = w.at;
    if hot && on {
        c.round_argb([x - 8, y + 2, wide + 16, h - 4], RADIUS, PANEL_BG_ARGB);
    }
    c.line_argb(x, y + h, x + wide, y + h, 1.0, HAIRLINE_SOFT_ARGB);

    let fg = if !on {
        FAINT
    } else if hot {
        0xffffff
    } else {
        INK
    };
    let desc = (h >= 50).then(|| short_row_desc(w.what)).flatten();
    if let Some(sub) = desc {
        c.text(w.label, [x + 2, y + 7, wide - 120, 20], 13, 600, fg, LINE);
        c.text(
            sub,
            [x + 2, y + 28, wide - 120, 18],
            11,
            400,
            if on { DIM } else { FAINT },
            LINE,
        );
    } else {
        c.text(
            w.label,
            [x + 2, y, wide - 112, h],
            13,
            if hot && on { 600 } else { 400 },
            fg,
            LINE,
        );
    }

    // Sharp rectangular `OFF | ON` segmented toggle (`96 Ãƒâ€” 26`, 2px corner radius).
    let seg_w = 96;
    let seg_h = 26;
    let seg = [x + wide - seg_w, y + (h - seg_h) / 2, seg_w, seg_h];
    let half = seg_w / 2;
    let border = if !on {
        HAIRLINE_SOFT_ARGB
    } else if hot {
        BORDER_HOT_ARGB
    } else {
        BORDER_CRISP_ARGB
    };
    c.slate_panel(seg, INPUT_BG_ARGB, border);
    if set {
        let on_fill = if on { 0xff00_0000 | ACCENT } else { 0xff3b3526 };
        c.fill_rect_argb([seg[0] + half, seg[1] + 1, half - 1, seg_h - 2], on_fill);
    } else {
        let off_fill = if on { 0xff222733 } else { 0xff161922 };
        c.fill_rect_argb([seg[0] + 1, seg[1] + 1, half - 1, seg_h - 2], off_fill);
    }
    c.line_argb(
        seg[0] + half,
        seg[1] + 1,
        seg[0] + half,
        seg[1] + seg_h - 1,
        1.0,
        HAIRLINE_ARGB,
    );
    c.text(
        "OFF",
        [seg[0], seg[1], half, seg_h],
        10,
        700,
        if !on {
            FAINT
        } else if !set {
            INK
        } else {
            FAINT
        },
        LINE | DT_CENTER,
    );
    c.text(
        "ON",
        [seg[0] + half, seg[1], half, seg_h],
        10,
        700,
        if !on {
            FAINT
        } else if set {
            INK_DARK
        } else {
            FAINT
        },
        LINE | DT_CENTER,
    );
}

fn draw_row_dropdown(c: &Canvas, w: &Widget, value: &str, on: bool, hot: bool, open: bool) {
    let [x, y, wide, h] = w.at;
    if (hot || open) && on {
        c.round_argb([x - 8, y + 2, wide + 16, h - 4], RADIUS, PANEL_BG_ARGB);
    }
    c.line_argb(x, y + h, x + wide, y + h, 1.0, HAIRLINE_SOFT_ARGB);

    let box_w = if wide >= 600 { 248 } else { 224 };
    let box_h = 30;
    let fg = if !on {
        FAINT
    } else if hot || open {
        0xffffff
    } else {
        INK
    };
    let desc = (h >= 50).then(|| short_row_desc(w.what)).flatten();
    if let Some(sub) = desc {
        c.text(
            w.label,
            [x + 2, y + 7, wide - box_w - 20, 20],
            13,
            600,
            fg,
            LINE,
        );
        c.text(
            sub,
            [x + 2, y + 28, wide - box_w - 20, 18],
            11,
            400,
            if on { DIM } else { FAINT },
            LINE,
        );
    } else {
        c.text(
            w.label,
            [x + 2, y, wide - box_w - 16, h],
            13,
            if (hot || open) && on { 600 } else { 400 },
            fg,
            LINE,
        );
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
    c.text(
        value,
        [bx[0] + 10, bx[1], bx[2] - 32, bx[3]],
        12,
        600,
        if on { INK } else { FAINT },
        LINE,
    );
    c.text(
        if open { "\u{25b4}" } else { "\u{25be}" },
        [bx[0] + bx[2] - 24, bx[1], 18, bx[3]],
        12,
        700,
        if !on {
            FAINT
        } else if open || hot {
            ACCENT
        } else {
            DIM
        },
        LINE | DT_CENTER,
    );
}

fn draw_button(c: &Canvas, w: &Widget, s: &State, on: bool, hot: bool) {
    let is_primary = w.what == What::ProfileNew;
    let is_danger = w.what == What::ProfileDelete;
    let is_active_preset = (w.what == What::PresetFast && !s.choices.safe())
        || (w.what == What::Safe && s.choices.safe());
    let needs_action = on
        && ((w.what == What::Shaders && s.cache.needs_shaders())
            || (w.what == What::Warm && s.cache.needs_warm())
            || (w.what == What::ToolsPagefile && s.pagefile.needs_attention()));

    if w.what == What::AdvancedToggle {
        let bg = if hot { PANEL_HOVER_ARGB } else { PANEL_BG_ARGB };
        let border = if s.advanced_engine {
            0xff00_0000 | ACCENT
        } else if hot {
            BORDER_HOT_ARGB
        } else {
            BORDER_CRISP_ARGB
        };
        c.slate_panel(w.at, bg, border);
        if s.advanced_engine {
            c.fill_rect_argb([w.at[0], w.at[1], 2, w.at[3]], 0xff00_0000 | ACCENT);
        }
        let chevron = if s.advanced_engine {
            "\u{25be}"
        } else {
            "\u{25b8}"
        };
        c.text(
            "Individual renderer flags",
            [w.at[0] + 12, w.at[1], w.at[2] - 40, w.at[3]],
            12,
            600,
            if hot || s.advanced_engine {
                INK
            } else {
                SUBTEXT
            },
            LINE,
        );
        c.text(
            chevron,
            [w.at[0] + w.at[2] - 28, w.at[1], 20, w.at[3]],
            13,
            700,
            if s.advanced_engine { ACCENT } else { DIM },
            LINE | DT_CENTER,
        );
        return;
    }

    if is_primary && on {
        let fill = if hot { ACCENT_HOT } else { ACCENT };
        c.round_argb(w.at, RADIUS_BIG, 0xff00_0000 | fill);
        c.text(w.label, w.at, 11, 700, INK_DARK, LINE | DT_CENTER);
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
        (
            if hot {
                0x3000_0000 | col
            } else {
                0x1c00_0000 | col
            },
            0xff00_0000 | col,
            col,
        )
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
    c.text(w.label, w.at, 11, 700, fg, LINE | DT_CENTER);
}

fn draw_settings_help(c: &Canvas, s: &State, active_idx: Option<usize>) {
    c.line_argb(20, 298, 206, 298, 1.0, HAIRLINE_ARGB);
    let Some(wgt) = active_idx.and_then(|i| WIDGETS.get(i)) else {
        return;
    };
    let x = 20;
    let w = 186;
    let y = 310;
    c.fill_rect_argb([x, y + 3, 2, 12], 0xff00_0000 | ACCENT);
    c.text(
        &wgt.label.to_ascii_uppercase(),
        [x + 8, y, w - 8, 18],
        10,
        700,
        ACCENT,
        LINE,
    );
    c.text(
        wgt.help,
        [x, y + 24, w, 168],
        11,
        400,
        SUBTEXT,
        DT_WORDBREAK,
    );

    // Compact live metadata readout at the bottom of the left rail.
    let (k, v, col) = match wgt.what {
        What::Resolution | What::Ultrawide => {
            let (ow, oh) = s.choices.effective_output();
            (
                "ASPECT",
                format!(
                    "{} ({:.2}:1)",
                    aspect_label(ow, oh),
                    ow as f64 / oh.max(1) as f64
                ),
                GOOD,
            )
        }
        What::Fsr | What::FsrVersion | What::Framegen | What::FramegenVersion => {
            if let Some((rw, rh)) =
                upscaler_render_size(s.choices.fsr, s.choices.effective_output())
            {
                ("RENDER", format!("{rw}\u{00d7}{rh}"), GOOD)
            } else {
                ("SYNC", "Shared with F1 menu".into(), ACCENT)
            }
        }
        What::Threads => {
            let (thin, wide) = thread_counts(s.choices.threads);
            (
                "POOL",
                format!("{thin} thin \u{00b7} {wide} wide ({} CPU)", logical_cpus()),
                GOOD,
            )
        }
        What::Prompts => {
            let (val, col) = match s.choices.prompts {
                1 => ("LARP_PROMPTS=xbox", GOOD),
                2 => ("LARP_PROMPTS=playstation", GOOD),
                3 => ("LARP_PROMPTS=keys", GOOD),
                _ => ("The game's choice (F10)", DIM),
            };
            ("ICONS", val.into(), col)
        }
        What::ToolsPagefile => (
            "ACTIVE",
            format!("{} / 32 GB+ rec.", s.pagefile.live_gb_text()),
            if s.pagefile.needs_attention() {
                AMBER
            } else {
                GOOD
            },
        ),
        _ => ("SHORTCUT", "Q/E tabs \u{00b7} Esc Home".into(), DIM),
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

    c.text("CONFIGURATION", [20, 62, 186, 16], 10, 700, FAINT, LINE);

    // Right-hand structured AAA video-menu content per sub-tab.
    match s.settings_sub {
        SettingsSub::Display => {
            c.text(
                "DISPLAY & OUTPUT",
                [260, 62, 360, 22],
                12,
                700,
                ACCENT,
                LINE,
            );
            c.text(
                "Presentation resolution, Hor+ ultrawide patch & frame pacing",
                [560, 62, 556, 22],
                11,
                400,
                DIM,
                LINE | DT_RIGHT,
            );
            c.line_argb(260, 94, 1116, 94, 1.0, HAIRLINE_ARGB);

            // Clean 4-column live output summary strip at bottom of Display pane.
            let info_box = [260, 424, 856, 118];
            c.slate_panel(info_box, PANEL_BG_ARGB, HAIRLINE_ARGB);
            c.fill_rect_argb(
                [info_box[0], info_box[1], 2, info_box[3]],
                0xff00_0000 | ACCENT,
            );
            c.text(
                "ACTIVE OUTPUT SUMMARY",
                [info_box[0] + 16, info_box[1] + 12, 300, 16],
                10,
                700,
                DIM,
                LINE,
            );
            c.line_argb(
                info_box[0] + 16,
                info_box[1] + 34,
                info_box[0] + info_box[2] - 16,
                info_box[1] + 34,
                1.0,
                HAIRLINE_SOFT_ARGB,
            );

            let (out_w, out_h) = s.choices.effective_output();
            let non_16_9 = crate::support::resolution::is_non_16_9(out_w, out_h);
            // larp's ultrawide view: 3440x1440 only.
            let uw_on = (out_w, out_h) == (3440, 1440);
            let render_str =
                if let Some((rw, rh)) = upscaler_render_size(s.choices.fsr, (out_w, out_h)) {
                    format!("{rw}\u{00d7}{rh}")
                } else {
                    "Native / Dynamic".into()
                };
            let cols = [
                (
                    "OUTPUT",
                    format!("{out_w}\u{00d7}{out_h}"),
                    aspect_label(out_w, out_h),
                    INK,
                ),
                (
                    "HOR+ PATCH",
                    if uw_on { "Active".into() } else { "Off".into() },
                    if non_16_9 {
                        "Auto-enabled"
                    } else if uw_on {
                        "Manual override"
                    } else {
                        "16:9 stock"
                    },
                    if uw_on { GOOD } else { DIM },
                ),
                (
                    "RENDER TARGET",
                    render_str,
                    if s.choices.fsr != 0 {
                        "Upscaler input"
                    } else {
                        "Title controlled"
                    },
                    GOOD,
                ),
                (
                    "SHADER CACHE",
                    "No rebuild".into(),
                    "Resolution safe",
                    SUBTEXT,
                ),
            ];
            let col_w = info_box[2] / 4;
            for (i, (k, v, sub, col)) in cols.into_iter().enumerate() {
                let cx = info_box[0] + i as i32 * col_w;
                if i > 0 {
                    c.line_argb(
                        cx,
                        info_box[1] + 44,
                        cx,
                        info_box[1] + info_box[3] - 14,
                        1.0,
                        HAIRLINE_SOFT_ARGB,
                    );
                }
                c.text(
                    k,
                    [cx + 16, info_box[1] + 44, col_w - 24, 16],
                    10,
                    700,
                    FAINT,
                    LINE,
                );
                c.text(
                    &v,
                    [cx + 16, info_box[1] + 64, col_w - 24, 22],
                    14,
                    700,
                    col,
                    LINE,
                );
                c.text(
                    sub,
                    [cx + 16, info_box[1] + 88, col_w - 24, 16],
                    11,
                    400,
                    DIM,
                    LINE,
                );
            }
        }
        SettingsSub::Upscaling => {
            c.text(
                "UPSCALING & QUALITY",
                [260, 62, 360, 22],
                12,
                700,
                ACCENT,
                LINE,
            );
            c.text(
                "AMD FSR / NVIDIA DLSS, frame generation, ray tracing & PC High",
                [520, 62, 596, 22],
                11,
                400,
                DIM,
                LINE | DT_RIGHT,
            );
            c.line_argb(260, 94, 1116, 94, 1.0, HAIRLINE_ARGB);

            let sync_box = [260, 456, 856, 86];
            c.slate_panel(sync_box, PANEL_BG_ARGB, HAIRLINE_ARGB);
            c.fill_rect_argb(
                [sync_box[0], sync_box[1], 2, sync_box[3]],
                0xff00_0000 | ACCENT,
            );
            c.text(
                "IN-GAME F1 OVERLAY SYNC",
                [sync_box[0] + 16, sync_box[1] + 14, 300, 16],
                10,
                700,
                ACCENT,
                LINE,
            );
            let sync_note = if s.choices.dlss {
                "NVIDIA DLSS via Streamline 2.14 active. Frame cap, upscaler profile, and frame generation stay synced with the in-game F1 drawer."
            } else {
                "AMD FSR Super Resolution & Frame Generation stay synced live with the in-game F1 drawer."
            };
            c.text(
                sync_note,
                [sync_box[0] + 16, sync_box[1] + 36, sync_box[2] - 32, 38],
                12,
                400,
                SUBTEXT,
                DT_WORDBREAK,
            );
        }
        SettingsSub::Engine => {
            c.text("ENGINE & MEMORY", [260, 62, 340, 22], 12, 700, ACCENT, LINE);
            c.text(
                "Renderer presets, worker threads, pagefile health & overrides",
                [520, 62, 596, 22],
                11,
                400,
                DIM,
                LINE | DT_RIGHT,
            );
            c.line_argb(260, 94, 1116, 94, 1.0, HAIRLINE_ARGB);

            // Vertical divider between Engine column and Diagnostics column.
            c.line_argb(688, 108, 688, 544, 1.0, HAIRLINE_SOFT_ARGB);

            if !s.advanced_engine {
                let sum = [260, 318, 416, 160];
                c.slate_panel(sum, PANEL_BG_ARGB, HAIRLINE_ARGB);
                c.text(
                    "ACTIVE ENGINE PROFILE",
                    [sum[0] + 14, sum[1] + 12, 240, 16],
                    10,
                    700,
                    DIM,
                    LINE,
                );
                c.line_argb(
                    sum[0] + 14,
                    sum[1] + 34,
                    sum[0] + sum[2] - 14,
                    sum[1] + 34,
                    1.0,
                    HAIRLINE_SOFT_ARGB,
                );
                let items = [
                    ("Fast renderer", s.choices.fast),
                    ("Larger streaming limits", s.choices.stream),
                    ("Software page table", s.choices.soft),
                    ("Extra GPU optimizations", s.choices.gpu_opt),
                ];
                let mut ry = sum[1] + 42;
                for (name, on) in items {
                    c.fill_rect_argb(
                        [sum[0] + 16, ry + 7, 6, 6],
                        0xff00_0000 | if on { GOOD } else { FAINT },
                    );
                    c.text(
                        name,
                        [sum[0] + 30, ry, 250, 22],
                        12,
                        400,
                        if on { INK } else { DIM },
                        LINE,
                    );
                    c.text(
                        if on { "ON" } else { "OFF" },
                        [sum[0] + 300, ry, 100, 22],
                        11,
                        700,
                        if on { GOOD } else { FAINT },
                        LINE | DT_RIGHT,
                    );
                    ry += 27;
                }
            }

            // Live pagefile summary box (right column).
            let pf_box = [700, 220, 416, 62];
            let pf_warn = s.pagefile.needs_attention();
            c.slate_panel(
                pf_box,
                PANEL_BG_ARGB,
                if pf_warn {
                    0xff00_0000 | AMBER
                } else {
                    HAIRLINE_ARGB
                },
            );
            c.fill_rect_argb(
                [pf_box[0], pf_box[1], 2, pf_box[3]],
                0xff00_0000 | if pf_warn { AMBER } else { GOOD },
            );
            let pf_status = match s.pagefile.health() {
                PagefileHealth::Ok => ("Pagefile OK (32 GB+)", GOOD),
                PagefileHealth::PendingReboot => ("Restart Windows to apply", AMBER),
                PagefileHealth::Low => ("Below 32 GB recommended", AMBER),
            };
            c.text(
                "WINDOWS PAGEFILE",
                [pf_box[0] + 14, pf_box[1] + 10, 150, 16],
                10,
                700,
                DIM,
                LINE,
            );
            c.text(
                pf_status.0,
                [pf_box[0] + 168, pf_box[1] + 10, pf_box[2] - 182, 16],
                11,
                700,
                pf_status.1,
                LINE | DT_RIGHT,
            );
            let pf_detail = format!(
                "Active {} \u{00b7} RAM {} \u{00b7} Free {} on {}",
                s.pagefile.live_gb_text(),
                pagefile::fmt_gb(s.pagefile.phys_mb),
                pagefile::fmt_gb(s.pagefile.free_mb),
                s.pagefile.drive
            );
            c.text(
                &pf_detail,
                [pf_box[0] + 14, pf_box[1] + 33, pf_box[2] - 28, 18],
                11,
                400,
                SUBTEXT,
                LINE,
            );

            // Launch overrides EDIT frame (right column).
            c.text("LAUNCH OVERRIDES", [700, 296, 416, 18], 10, 700, DIM, LINE);
            c.slate_panel([700, 318, 416, 36], INPUT_BG_ARGB, BORDER_CRISP_ARGB);
            c.text(
                "Semicolon-separated LARP_* settings applied over all others.",
                [700, 360, 416, 32],
                11,
                400,
                DIM,
                DT_WORDBREAK,
            );

            if s.choices.nvidia || s.gpu.as_ref().is_some_and(|g| g.vendor.is_nvidia()) {
                let nv_box = [700, 406, 416, 68];
                c.slate_panel(nv_box, PANEL_BG_ARGB, 0xff00_0000 | AMBER);
                c.fill_rect_argb([nv_box[0], nv_box[1], 2, nv_box[3]], 0xff00_0000 | AMBER);
                c.text(
                    "NVIDIA COMPATIBILITY MODE",
                    [nv_box[0] + 14, nv_box[1] + 10, nv_box[2] - 28, 16],
                    10,
                    700,
                    AMBER,
                    LINE,
                );
                c.text("Enabled automatically on NVIDIA GPUs. NVIDIA support is still work in progress and may have visual or stability bugs.", [nv_box[0] + 14, nv_box[1] + 29, nv_box[2] - 28, 32], 11, 400, SUBTEXT, DT_WORDBREAK);
            }
        }
        SettingsSub::Game => {
            c.text(
                "GAME EXECUTABLE & STARTUP",
                [260, 62, 360, 22],
                12,
                700,
                ACCENT,
                LINE,
            );
            let found = Path::new(&s.choices.exe).is_file();
            let (st_lbl, st_col) = if found {
                ("BINARY VERIFIED", GOOD)
            } else {
                ("NOT SELECTED", AMBER)
            };
            c.slate_panel([982, 61, 134, 22], PANEL_BG_ARGB, 0xff00_0000 | st_col);
            c.text(
                st_lbl,
                [982, 61, 134, 22],
                10,
                700,
                st_col,
                LINE | DT_CENTER,
            );
            c.line_argb(260, 94, 1116, 94, 1.0, HAIRLINE_ARGB);

            // Native EDIT frame for game exe path.
            c.slate_panel([260, 116, 732, 38], INPUT_BG_ARGB, BORDER_CRISP_ARGB);

            // Shaders & Pipeline Cache section.
            c.line_argb(260, 276, 1116, 276, 1.0, HAIRLINE_ARGB);
            c.text(
                "SHADERS & PIPELINE CACHE",
                [260, 286, 340, 20],
                12,
                700,
                ACCENT,
                LINE,
            );
            let (csum, ccol) = cache_summary(s.cache);
            c.text(&csum, [610, 286, 506, 20], 12, 700, ccol, LINE | DT_RIGHT);

            let (sh_val, sh_sub, sh_col, pl_val, pl_sub, pl_col) = match s.cache {
                CacheHealth::Checking => (
                    "Checking...".into(),
                    "Inspecting cache fingerprint".into(),
                    SUBTEXT,
                    "Checking...".into(),
                    "Counting recorded pipelines".into(),
                    SUBTEXT,
                ),
                CacheHealth::Cold => (
                    "Not translated".into(),
                    "Run Translate Shaders first".into(),
                    AMBER,
                    "None recorded".into(),
                    "Populates after first play or Warm All".into(),
                    DIM,
                ),
                CacheHealth::NeedsWork(cnt) | CacheHealth::Warm(cnt) => {
                    // (larp translates shaders as the game runs: the count is
                    // what its cache holds, and none yet is not an error.)
                    let (sv, ss, sc) = if cnt.shaders_fresh && cnt.shaders_count == 0 {
                        (
                            i18n::tr("None translated yet").to_owned(),
                            i18n::tr("Translated as the game runs").to_owned(),
                            SUBTEXT,
                        )
                    } else if cnt.shaders_fresh {
                        (
                            format!("{} {}", fmt_num(cnt.shaders_count), i18n::tr("shaders translated")),
                            i18n::tr("Translated as the game runs").to_owned(),
                            GOOD,
                        )
                    } else if cnt.shaders_any {
                        (
                            "Rebuild needed".into(),
                            "Renderer settings changed since last build".into(),
                            AMBER,
                        )
                    } else {
                        (
                            "Not translated".into(),
                            "Run Translate Shaders first".into(),
                            AMBER,
                        )
                    };
                    let (pv, ps, pc) = if cnt.used_total == 0 {
                        (
                            i18n::tr("None recorded yet").to_owned(),
                            i18n::tr("Fills as you play; kept made from the next start").to_owned(),
                            DIM,
                        )
                    } else if cnt.used_missing > 0 {
                        (
                            format!("{} to warm", fmt_num(cnt.used_missing)),
                            format!("{} total used pipelines recorded", fmt_num(cnt.used_total)),
                            AMBER,
                        )
                    } else {
                        (
                            format!("{} {}", fmt_num(cnt.used_total), i18n::tr("kept made at start")),
                            i18n::tr("Pipelines drawn before: no hitch on their first draw").to_owned(),
                            GOOD,
                        )
                    };
                    (sv, ss, sc, pv, ps, pc)
                }
            };
            let box_l = [260, 316, 418, 122];
            let box_r = [698, 316, 418, 122];
            for (bx, title, val, sub, col) in [
                (box_l, "TRANSLATED SHADERS", sh_val, sh_sub, sh_col),
                (box_r, "KEPT PIPELINES", pl_val, pl_sub, pl_col),
            ] {
                c.slate_panel(bx, PANEL_BG_ARGB, HAIRLINE_ARGB);
                c.fill_rect_argb([bx[0], bx[1], 2, bx[3]], 0xff00_0000 | col);
                c.text(
                    title,
                    [bx[0] + 18, bx[1] + 18, bx[2] - 32, 16],
                    10,
                    700,
                    DIM,
                    LINE,
                );
                c.text(
                    &val,
                    [bx[0] + 18, bx[1] + 46, bx[2] - 32, 26],
                    16,
                    700,
                    col,
                    LINE,
                );
                c.text(
                    &sub,
                    [bx[0] + 18, bx[1] + 84, bx[2] - 32, 20],
                    12,
                    400,
                    SUBTEXT,
                    LINE,
                );
            }
        }
        SettingsSub::Controls => {
            c.text("KEYBOARD & MOUSE", [260, 62, 360, 22], 12, 700, ACCENT, LINE);
            c.text(
                "Saved to controls.ini; the game's F10 Controls page edits the same file",
                [560, 62, 556, 22],
                11,
                400,
                DIM,
                LINE | DT_RIGHT,
            );
            c.line_argb(260, 94, 1116, 94, 1.0, HAIRLINE_ARGB);
            c.line_argb(260, 248, 1116, 248, 1.0, HAIRLINE_ARGB);
            c.text("KEY BINDINGS", [260, 254, 200, 28], 12, 700, ACCENT, LINE);
            c.text(
                "Click a key, then press the new one (Esc cancels). Left and right mouse buttons always shoot and aim; 1 to 4 are always the D-pad.",
                [420, 254, 548, 28],
                10,
                400,
                DIM,
                LINE,
            );
            for (i, (_, label, _)) in controls::ACTIONS.iter().enumerate() {
                let (row, key) = key_cell(i);
                c.text(label, [row[0], row[1], row[2] - key[2] - 8, row[3]], 12, 400, SUBTEXT, LINE);
                let waiting = s.capturing == Some(i);
                let hot = s.hot_key == Some(i);
                c.slate_panel(
                    key,
                    if waiting { 0xff00_0000 | ACCENT } else if hot { PANEL_HOVER_ARGB } else { INPUT_BG_ARGB },
                    if waiting || hot { BORDER_HOT_ARGB } else { BORDER_CRISP_ARGB },
                );
                let name = s.choices.mouse.keys.get(i).map(String::as_str).unwrap_or("");
                let shown = if waiting { "PRESS A KEY...".to_owned() } else { controls::shown(name) };
                c.text(
                    &shown,
                    key,
                    if waiting { 10 } else { 12 },
                    700,
                    if waiting { INK_DARK } else { INK },
                    LINE | DT_CENTER,
                );
            }
        }
    }

    // Determine active widget for contextual help in the left rail.
    let active_idx = s
        .hot
        .filter(|&i| WIDGETS[i].scope == Scope::Settings(s.settings_sub) && widget_visible(&WIDGETS[i], s))
        .or_else(|| {
            s.selected
                .filter(|&i| WIDGETS[i].scope == Scope::Settings(s.settings_sub) && widget_visible(&WIDGETS[i], s))
        })
        .or_else(|| first_shown(s, s.settings_sub));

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
                    What::SubUpscaling => "7",
                    What::SubEngine => "9",
                    What::SubGame => "8",
                    What::SubControls => "30",
                    _ => "",
                };
                if selected {
                    c.fill_rect_argb(w.at, 0xff151922);
                    c.fill_rect_argb([w.at[0], w.at[1], 2, w.at[3]], 0xff00_0000 | ACCENT);
                    c.text(
                        w.label,
                        [w.at[0] + 20, w.at[1], w.at[2] - 46, w.at[3]],
                        13,
                        600,
                        INK,
                        LINE,
                    );
                    c.text(
                        count,
                        [w.at[0] + w.at[2] - 34, w.at[1], 18, w.at[3]],
                        10,
                        700,
                        ACCENT,
                        LINE | DT_RIGHT,
                    );
                } else {
                    if hot {
                        c.fill_rect_argb(w.at, 0xff12151c);
                    }
                    c.text(
                        w.label,
                        [w.at[0] + 20, w.at[1], w.at[2] - 46, w.at[3]],
                        13,
                        400,
                        if hot { INK } else { SUBTEXT },
                        LINE,
                    );
                    c.text(
                        count,
                        [w.at[0] + w.at[2] - 34, w.at[1], 18, w.at[3]],
                        10,
                        600,
                        FAINT,
                        LINE | DT_RIGHT,
                    );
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
    [
        PROF_LIST_X,
        PROF_LIST_Y + visible_idx as i32 * (PROF_ROW_H + PROF_ROW_GAP),
        PROF_LIST_W,
        PROF_ROW_H,
    ]
}

fn profile_row_at(s: &State, x: i32, y: i32) -> Option<usize> {
    if s.tab != Tab::Profiles || s.profiles.is_empty() {
        return None;
    }
    let count = s
        .profiles
        .len()
        .saturating_sub(s.profile_scroll)
        .min(PROF_VISIBLE_ROWS);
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

    c.text("SAVE PROFILES", [76, 66, 360, 22], 13, 700, ACCENT, LINE);
    c.text(
        "Isolated save folders for separate runs or testing \u{00b7} also switchable in-game via Account Picker (Y)",
        [76, 90, 396, 18],
        12,
        400,
        DIM,
        LINE,
    );
    c.line_argb(76, 114, 1076, 114, 1.0, HAIRLINE_ARGB);

    // Scrollable sharp profile rows.
    let active_name = profiles::display_name(&s.choices.save_profile);
    let visible = s
        .profiles
        .len()
        .saturating_sub(s.profile_scroll)
        .min(PROF_VISIBLE_ROWS);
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
        c.slate_panel(
            av,
            if is_active {
                0xff00_0000 | ACCENT
            } else {
                INPUT_BG_ARGB
            },
            if is_active {
                0xff00_0000 | ACCENT
            } else {
                BORDER_CRISP_ARGB
            },
        );
        let initial = p
            .name
            .chars()
            .next()
            .unwrap_or('P')
            .to_ascii_uppercase()
            .to_string();
        c.text(
            &initial,
            av,
            14,
            700,
            if is_active { INK_DARK } else { INK },
            LINE | DT_CENTER,
        );

        // Name + sharp status tags.
        c.text(&p.name, [r[0] + 64, r[1] + 9, 320, 20], 14, 700, INK, LINE);
        let mut bx = r[0] + 64 + (p.name.len() as i32 * 8 + 16).min(240);
        if is_active {
            let chip = [bx, r[1] + 10, 62, 18];
            c.slate_panel(chip, 0x2000_0000 | GOOD, 0xff00_0000 | GOOD);
            c.text("ACTIVE", chip, 9, 700, GOOD, LINE | DT_CENTER);
            bx += 70;
        }
        if p.is_default {
            let chip = [bx, r[1] + 10, 76, 18];
            c.slate_panel(chip, INPUT_BG_ARGB, BORDER_CRISP_ARGB);
            c.text("PROTECTED", chip, 9, 600, DIM, LINE | DT_CENTER);
        }

        // Subtitle with gamertag + save count/size.
        let save_desc = if p.files == 0 {
            "Empty (new game)".to_owned()
        } else {
            format!(
                "{} \u{00b7} {} file{}",
                profiles::format_size(p.bytes),
                p.files,
                if p.files == 1 { "" } else { "s" }
            )
        };
        let sub = format!("In-game: {} \u{00b7} {save_desc}", p.gamertag);
        c.text(
            &sub,
            [r[0] + 64, r[1] + 31, 600, 18],
            11,
            400,
            SUBTEXT,
            LINE,
        );

        // Right-side indicator.
        c.text(
            if is_active {
                "SELECTED"
            } else {
                "CLICK TO SWITCH"
            },
            [r[0] + r[2] - 150, r[1], 134, r[3]],
            10,
            700,
            if is_active {
                ACCENT
            } else if hot {
                INK
            } else {
                FAINT
            },
            LINE | DT_RIGHT,
        );
    }

    if s.profiles.len() > PROF_VISIBLE_ROWS {
        let hint = format!(
            "Showing {}-{} of {} profiles (scroll wheel to browse)",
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
        c.text(
            &format!("Selected: {}", p.name),
            [bar[0] + 18, bar[1] + 11, 420, 18],
            13,
            700,
            INK,
            LINE,
        );
        // Where its saves are (the saves folder chosen above, or the default).
        c.text(
            &p.saves_dir.display().to_string(),
            [bar[0] + 18, bar[1] + 33, 462, 16],
            11,
            400,
            DIM,
            LINE,
        );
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

    if let Some((n, w)) = WIDGETS
        .iter()
        .enumerate()
        .find(|(_, w)| w.what == What::DockStatusArea)
    {
        draw_status_strip(c, s, n, w.at);
    }
    if let Some((n, w)) = WIDGETS
        .iter()
        .enumerate()
        .find(|(_, w)| w.what == What::DockPlay)
    {
        draw_play_button(c, s, n, w);
    }
}

fn draw_dropdown_popup(c: &Canvas, d: &OpenDropdown) {
    // Crisp Tactical Slate dropdown menu with subtle drop shadow & 1px amber border.
    let shadow = [
        d.popup_rect[0] - 1,
        d.popup_rect[1] + 3,
        d.popup_rect[2] + 2,
        d.popup_rect[3] + 3,
    ];
    c.round_argb(shadow, RADIUS, 0x80050608);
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
            c.fill_rect_argb(
                [item_rect[0], item_rect[1] + 3, 2, item_rect[3] - 6],
                0xff00_0000 | ACCENT,
            );
        }
        let fg = if is_hot || is_sel { INK } else { SUBTEXT };
        c.text(
            label,
            [
                item_rect[0] + 12,
                item_rect[1],
                item_rect[2] - 20,
                item_rect[3],
            ],
            12,
            if is_sel { 700 } else { 400 },
            fg,
            LINE,
        );
    }

    // Minimal rectangular scrollbar thumb when list exceeds visible height.
    if d.items.len() > vis {
        let track_x = d.popup_rect[0] + d.popup_rect[2] - 4;
        let track_y = d.popup_rect[1] + DROP_PAD;
        let track_h = d.popup_rect[3] - DROP_PAD * 2;
        let thumb_h = ((track_h as f64 * vis as f64) / d.items.len() as f64)
            .round()
            .max(18.0) as i32;
        let max_s = d.max_scroll().max(1);
        let thumb_y =
            track_y + ((track_h - thumb_h) as f64 * d.scroll as f64 / max_s as f64).round() as i32;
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
        FillRect(
            memory,
            &RECT {
                left: 0,
                top: 0,
                right: w,
                bottom: h,
            },
            night,
        );
        DeleteObject(night);
        SetBkMode(memory, TRANSPARENT as i32);
        let mut graphics = null_mut();
        if GdipCreateFromHDC(memory, &mut graphics) == Ok {
            GdipSetSmoothingMode(graphics, SmoothingModeAntiAlias);
            GdipSetInterpolationMode(graphics, InterpolationModeHighQualityBicubic);
            let canvas = Canvas {
                graphics,
                dc: memory,
            };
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

/// The setup wizard's painting (`super::setup`): the off-screen pass of
/// [`paint`] for a window `size` (96-DPI units) big, drawn by `f`.
pub(super) fn paint_with(window: HWND, size: (i32, i32), f: impl FnOnce(&Canvas)) {
    let mut p = PAINTSTRUCT::default();
    // SAFETY: one off-screen painting of the window, blitted once.
    unsafe {
        let dc = BeginPaint(window, &mut p);
        let (w, h) = (px(size.0), px(size.1));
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
            f(&Canvas { graphics, dc: memory });
            GdipDeleteGraphics(graphics);
        }
        BitBlt(dc, 0, 0, w, h, memory, 0, 0, SRCCOPY);
        SelectObject(memory, old);
        DeleteObject(bitmap);
        DeleteDC(memory);
        EndPaint(window, &p);
    }
}

/// GDI+ and the DPI, for the setup wizard drawn before [`run`] (which
/// starts them again for itself).
pub(super) fn start_drawing() -> bool {
    let mut token = 0;
    let startup = GdiplusStartupInput { GdiplusVersion: 1, ..Default::default() };
    // SAFETY: plain calls; GDI+ for the life of the process.
    unsafe {
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_SYSTEM_AWARE);
        DPI.store(GetDpiForSystem().max(96), Ordering::Relaxed);
        GdiplusStartup(&mut token, &startup, null_mut()) == Ok
    }
}

/// `v` 96-DPI units in pixels.
pub(super) fn scaled(v: i32) -> i32 {
    px(v)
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
            ShowWindow(
                exe,
                if tab == Tab::Settings && sub == SettingsSub::Game {
                    SW_SHOW
                } else {
                    SW_HIDE
                },
            );
        }
        if !extra.is_null() {
            ShowWindow(
                extra,
                if tab == Tab::Settings && sub == SettingsSub::Engine {
                    SW_SHOW
                } else {
                    SW_HIDE
                },
            );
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
    let was_engine =
        with(|s| s.tab == Tab::Settings && s.settings_sub == SettingsSub::Engine).unwrap_or(false);
    let sub = with(|s| {
        if s.tab == tab {
            return None;
        }
        s.tab = tab;
        s.hot = None;
        s.hot_profile_row = None;
        s.open_dropdown = None;
        if tab == Tab::Settings {
            s.selected = first_shown(s, s.settings_sub);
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
    let was_engine =
        with(|s| s.tab == Tab::Settings && s.settings_sub == SettingsSub::Engine).unwrap_or(false);
    let changed = with(|s| {
        if s.tab == Tab::Settings && s.settings_sub == sub {
            return false;
        }
        s.tab = Tab::Settings;
        s.settings_sub = sub;
        s.hot = None;
        s.open_dropdown = None;
        s.selected = first_shown(s, sub);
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
    let n = unsafe {
        GetWindowTextW(
            GetDlgItem(window, id),
            buffer.as_mut_ptr(),
            buffer.len() as i32,
        )
    };
    String::from_utf16_lossy(&buffer[..n.max(0) as usize])
}

fn set_text(window: HWND, id: i32, text: &str) {
    // SAFETY: a control of our window, a NUL-terminated text.
    unsafe { SetWindowTextW(GetDlgItem(window, id), wide(text).as_ptr()) };
}

pub(super) fn status(window: HWND, text: &str) {
    with(|s| s.status = text.to_owned());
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
    // SAFETY: NUL-terminated texts.
    unsafe {
        MessageBoxW(
            window,
            wide(text).as_ptr(),
            wide("ReVictory-RDNA3").as_ptr(),
            MB_OK | MB_ICONWARNING,
        )
    };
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
    let filter = wide(&format!("The game ({TITLE})\0{TITLE}\0Programs\0*.exe\0"));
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
            if s.status.starts_with("Choose the game") {
                s.status = "Ready.".to_owned();
            }
        });
        refresh_profiles(window);
        refresh_cache(window);
        again(window);
    }
}

/// Profiles → SAVES FOLDER: a folder picker, then [`set_saves_folder`].
fn pick_saves_folder(window: HWND) {
    use windows_sys::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoTaskMemFree};
    use windows_sys::Win32::UI::Shell::{
        BIF_NEWDIALOGSTYLE, BIF_RETURNONLYFSDIRS, BROWSEINFOW, SHBrowseForFolderW, SHGetPathFromIDListW,
    };
    let title = wide(i18n::tr("Choose the folder for saves, save profiles and the game's settings."));
    let mut name = vec![0u16; 260];
    let info = BROWSEINFOW {
        hwndOwner: window,
        pszDisplayName: name.as_mut_ptr(),
        lpszTitle: title.as_ptr(),
        ulFlags: BIF_RETURNONLYFSDIRS | BIF_NEWDIALOGSTYLE,
        ..Default::default()
    };
    // SAFETY: COM for the dialog on this (the window's) thread; a filled
    // description whose buffers outlive the call; the returned list freed.
    let picked = unsafe {
        CoInitializeEx(null(), COINIT_APARTMENTTHREADED as u32);
        let list = SHBrowseForFolderW(&info);
        if list.is_null() {
            return;
        }
        let mut path = vec![0u16; 1024];
        let ok = SHGetPathFromIDListW(list, path.as_mut_ptr()) != 0;
        CoTaskMemFree(list as *const c_void);
        if !ok {
            return;
        }
        let n = path.iter().position(|&c| c == 0).unwrap_or(0);
        String::from_utf16_lossy(&path[..n])
    };
    set_saves_folder(window, picked);
}

/// Whether `path` is `folder` or inside it, by their components and in any
/// case (Windows paths), whether or not either exists yet.
fn same_or_inside(path: &Path, folder: &Path) -> bool {
    let parts = |p: &Path| -> Vec<String> {
        // The deepest part that exists, resolved (short names, links), and
        // the rest as given.
        let mut head = p.to_path_buf();
        let mut tail = Vec::new();
        let resolved = loop {
            if let Result::Ok(real) = std::fs::canonicalize(&head) {
                break real;
            }
            match (head.file_name().map(std::ffi::OsStr::to_os_string), head.parent()) {
                (Some(name), Some(parent)) => {
                    tail.push(name);
                    head = parent.to_path_buf();
                }
                _ => break p.to_path_buf(),
            }
        };
        let p = tail.into_iter().rev().fold(resolved, |acc, name| acc.join(name));
        p.components()
            .filter(|c| !matches!(c, std::path::Component::CurDir))
            .map(|c| c.as_os_str().to_string_lossy().trim_start_matches(r"\\?\").to_lowercase())
            .filter(|c| !c.is_empty())
            .collect()
    };
    let (path, folder) = (parts(path), parts(folder));
    path.len() >= folder.len() && path[..folder.len()] == folder[..]
}

/// Copies the saves folder `old` to `new` (missing or empty) whole or not at
/// all: into `<new>.copying` beside it, renamed to `new` once complete. A
/// copy that stopped halfway was left in `new`, which then had files: the
/// next try adopted it without offering the copy again.
fn copy_saves(old: &Path, new: &Path) -> std::io::Result<()> {
    let Some(name) = new.file_name() else {
        // A drive's root: no folder beside it to copy into first.
        return profiles::copy_dir_recursive(old, new).map_err(std::io::Error::other);
    };
    let mut staged = name.to_os_string();
    staged.push(".copying");
    let staging = new.with_file_name(staged);
    let _ = std::fs::remove_dir_all(&staging);
    if let Err(e) = profiles::copy_dir_recursive(old, &staging) {
        let _ = std::fs::remove_dir_all(&staging);
        return Err(std::io::Error::other(e));
    }
    if new.exists() {
        // Empty (checked by the caller): only then does this succeed.
        std::fs::remove_dir(new)?;
    }
    std::fs::rename(&staging, new)
}

/// Keeps `dir` as the data folder (`""`: the default). When the folder it
/// leaves has saves and the new one has none, offers to copy them over
/// (nothing is deleted).
fn set_saves_folder(window: HWND, dir: String) {
    let Result::Ok(old) = super::data_dir() else { return };
    let new = if dir.trim().is_empty() {
        match super::default_data_dir() {
            Result::Ok(d) => d,
            Err(_) => return,
        }
    } else {
        PathBuf::from(dir.trim())
    };
    if same_or_inside(&new, &old) && same_or_inside(&old, &new) {
        return;
    }
    // A folder inside the other: copying would copy it into itself (until
    // Windows' path length stops it), and one would hold the other's saves.
    if same_or_inside(&new, &old) || same_or_inside(&old, &new) {
        say(
            window,
            i18n::tr("Choose a folder that is not inside the current saves folder, and does not hold it."),
        );
        return;
    }
    let has = |p: &Path| std::fs::read_dir(p).is_ok_and(|mut d| d.next().is_some());
    if has(&old) && !has(&new) {
        let prompt = format!(
            "{}\n\n{}\n→ {}",
            i18n::tr("Copy your current saves, save profiles and settings to the new folder?"),
            old.display(),
            new.display()
        );
        // SAFETY: a Yes/No box over our window.
        let answer = unsafe {
            MessageBoxW(window, wide(&prompt).as_ptr(), wide(i18n::tr("Saves folder")).as_ptr(), MB_YESNO | MB_ICONQUESTION)
        };
        if answer == IDYES
            && let Err(e) = copy_saves(&old, &new)
        {
            say(window, &format!("{}: {e}", i18n::tr("Could not copy the saves")));
            return;
        }
    }
    let c = with(|s| {
        s.choices.data_dir = dir.trim().to_owned();
        s.status = format!("{} {}", i18n::tr("Saves folder:"), new.display());
        s.choices.clone()
    });
    if let Some(c) = c {
        let _ = keep(&c);
    }
    refresh_profiles(window);
    again(window);
}

/// The visible widget at `(x, y)` (96-DPI logical coordinates) for `s`.
fn under(s: &State, x: i32, y: i32) -> Option<usize> {
    WIDGETS.iter().position(|w| {
        widget_visible(w, s)
            && (w.at[0]..w.at[0] + w.at[2]).contains(&x)
            && (w.at[1]..w.at[1] + w.at[3]).contains(&y)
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
            s.status = m;
        }
    });
    again(window);
}

fn start_agility_install(window: HWND) {
    if BUSY.swap(true, Ordering::AcqRel) {
        return;
    }
    status(
        window,
        &format!(
            "Downloading D3D12 Agility SDK {} (~34 MB)...",
            agility::SDK_VERSION
        ),
    );
    let hwnd = window as usize;
    std::thread::spawn(move || {
        let res = agility::download_and_install();
        *AGILITY_RESULT.lock().unwrap_or_else(|e| e.into_inner()) = Some(res);
        // SAFETY: posts completion back to our launcher window.
        unsafe { PostMessageW(hwnd as HWND, AGILITY_DONE, 0, 0) };
    });
}

fn apply_dropdown_choice(window: HWND, what: What, idx: usize) {
    let save_now = with(|s| {
        choose_for(what, idx, &mut s.choices, &s.profiles);
        s.open_dropdown = None;
        if what == What::HomeProfile {
            let active = profiles::display_name(&s.choices.save_profile);
            s.status = format!("Active save profile: {active}");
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
                        s.gpus.iter().position(|a| {
                            a.name == g.name
                                && a.vendor_id == g.vendor_id
                                && a.device_id == g.device_id
                        })
                    })
                    .unwrap_or(0);
                let len = s.gpus.len();
                let next_i = if back {
                    (cur + len - 1) % len
                } else {
                    (cur + 1) % len
                };
                let next = s.gpus[next_i].clone();
                s.gpu = Some(next.clone());
                s.choices.adapter = next.name.clone();
                s.choices.apply_vendor_defaults(next.vendor);
                let vram_gb = (next.vram_mb + 512) / 1024;
                s.status = if vram_gb > 0 {
                    format!(
                        "Selected GPU: {} ({vram_gb} GB) \u{2014} vendor defaults applied.",
                        next.name
                    )
                } else {
                    format!(
                        "Selected GPU: {} \u{2014} vendor defaults applied.",
                        next.name
                    )
                };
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
                    What::Language => act(window, What::Language),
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
                    } else if with(|s| {
                        matches!(s.cache, CacheHealth::Warm(_)) && s.pagefile.needs_attention()
                    })
                    .unwrap_or(false)
                    {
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
            } else if with(|s| {
                matches!(s.cache, CacheHealth::Warm(_)) && s.pagefile.needs_attention()
            })
            .unwrap_or(false)
            {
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
                s.selected = Some(n);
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

fn open_folder_in_explorer(window: HWND, dir: &Path, label: &str) {
    if let Err(e) = std::fs::create_dir_all(dir) {
        say(
            window,
            &format!("Could not create {label} folder {}: {e:#}", dir.display()),
        );
        return;
    }
    let path = dir.to_string_lossy().replace('/', "\\");
    let path = path.strip_prefix(r"\\?\").unwrap_or(&path);
    let verb = wide("open");
    let target = wide(path);
    // SAFETY: STA COM init + standard Win32 ShellExecuteW on an existing directory.
    let rc = unsafe {
        let _ = CoInitializeEx(
            null(),
            (COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) as u32,
        );
        ShellExecuteW(
            window,
            verb.as_ptr(),
            target.as_ptr(),
            null(),
            null(),
            SW_SHOWNORMAL,
        ) as isize
    };
    if rc > 32 {
        status(window, &format!("Opened {label} folder: {path}"));
        return;
    }
    match std::process::Command::new("explorer.exe").arg(path).spawn() {
        Result::Ok(_) => status(window, &format!("Opened {label} folder: {path}")),
        Err(e) => say(
            window,
            &format!("Could not open {label} folder ({path}): ShellExecuteW={rc}, explorer={e}"),
        ),
    }
}

fn open_logs_folder(window: HWND) {
    let logs = match home() {
        Result::Ok(h) => h.join("logs"),
        Err(e) => {
            say(window, &format!("Could not locate the logs folder: {e:#}"));
            return;
        }
    };
    open_folder_in_explorer(window, &logs, "logs");
}

fn refresh_profiles(window: HWND) {
    let exe = with(|s| s.choices.exe.clone()).unwrap_or_default();
    let (title_dir, list) = load_save_profiles(&exe);
    with(|s| {
        s.title_data_dir = title_dir;
        if !profiles::is_default_name(&s.choices.save_profile)
            && !list
                .iter()
                .any(|p| p.name.eq_ignore_ascii_case(&s.choices.save_profile))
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
            &format!(
                "Locate {TITLE} first so ReVIctory knows which title's save folder to manage."
            ),
        );
    }
    dir
}

fn create_save_profile(window: HWND, duplicate: bool) {
    let Some(title_dir) = require_title_data_dir(window) else {
        return;
    };
    let (existing, active_name) = with(|s| {
        let names = s
            .profiles
            .iter()
            .map(|p| p.name.clone())
            .collect::<Vec<_>>();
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
            "Duplicate Save Profile",
            format!("Copy all saves from \"{active_name}\" into a new profile:"),
            suggested,
            None,
            true,
        )
    } else {
        (
            "New Save Profile",
            "Create a separate save profile (Default saves stay untouched):".to_owned(),
            String::new(),
            Some(format!("Copy current saves from \"{active_name}\"")),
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
        "Create",
    ) else {
        return;
    };

    let copy_from = (duplicate || res.copy_current).then_some(active_name.as_str());
    match profiles::create(&title_dir, &res.name, copy_from) {
        Result::Ok(created) => {
            let saved = with(|s| {
                s.choices.save_profile = created.name.clone();
                s.status = if copy_from.is_some() {
                    format!(
                        "Created \"{}\" (copied from \"{active_name}\").",
                        created.name
                    )
                } else {
                    format!("Created empty save profile \"{}\".", created.name)
                };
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
    let Some(title_dir) = require_title_data_dir(window) else {
        return;
    };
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
        say(
            window,
            "The Default profile is protected and cannot be renamed.",
        );
        return;
    }

    let subtitle = format!("Enter a new name for save profile \"{active_name}\":");
    let Some(res) = profile_dialog::prompt(
        window,
        "Rename Save Profile",
        &subtitle,
        &active_name,
        existing,
        None,
        false,
        "Rename",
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
                s.status = format!(
                    "Renamed save profile \"{active_name}\" to \"{}\".",
                    renamed.name
                );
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
    let Some(title_dir) = require_title_data_dir(window) else {
        return;
    };
    let (active_name, detail) = with(|s| {
        let name = profiles::display_name(&s.choices.save_profile);
        let detail = active_profile(&s.choices, &s.profiles).map(|p| {
            if p.files == 0 {
                "empty".to_owned()
            } else {
                format!("{}, {} files", profiles::format_size(p.bytes), p.files)
            }
        });
        (name, detail.unwrap_or_default())
    })
    .unwrap_or_else(|| (profiles::DEFAULT_NAME.to_owned(), String::new()));

    if profiles::is_default_name(&active_name) {
        say(
            window,
            "The Default profile is protected and cannot be deleted.",
        );
        return;
    }

    let prompt = format!(
        "Permanently delete save profile \"{active_name}\" ({detail})?\n\n\
         Your Default saves and all other profiles will not be affected."
    );
    // SAFETY: standard Win32 Yes/No confirmation box over our window.
    let answer = unsafe {
        MessageBoxW(
            window,
            wide(&prompt).as_ptr(),
            wide("Delete Save Profile").as_ptr(),
            MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2,
        )
    };
    if answer != IDYES {
        return;
    }

    match profiles::delete(&title_dir, &active_name) {
        Result::Ok(()) => {
            let saved = with(|s| {
                s.choices.save_profile.clear();
                s.status = format!("Deleted save profile \"{active_name}\". Switched to Default.");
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

/// Profiles → IMPORT XBOX SAVE: a save tool's export of the game's saves
/// copied off an Xbox (`crate::support::xboxsave`), a `.zip` or its folder's
/// `container-index.json`, into the active save profile: its saves are
/// backed up first, and each container goes in as a new version.
fn import_xbox_save(window: HWND) {
    use crate::support::xboxsave;
    let Some(title_dir) = require_title_data_dir(window) else {
        return;
    };
    let mut file = vec![0u16; 1024];
    let filter = wide(&format!(
        "{} (*.zip, container-index.json)\0*.zip;container-index.json\0",
        i18n::tr("Xbox save export")
    ));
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
    if unsafe { GetOpenFileNameW(&mut dialog) } == 0 {
        return;
    }
    let n = file.iter().position(|&c| c == 0).unwrap_or(0);
    let picked = PathBuf::from(String::from_utf16_lossy(&file[..n]));
    // A zip is unpacked into a folder of its own, removed at the end.
    let unpacked = picked
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("zip"))
        .then(|| std::env::temp_dir().join(format!("revictory-xbox-import-{}", std::process::id())));
    if BUSY.swap(true, Ordering::AcqRel) {
        return;
    }
    let profile = with(|s| s.choices.save_profile.clone()).unwrap_or_default();
    *XBOX_JOB.lock().unwrap_or_else(|e| e.into_inner()) =
        Some(XboxJob { title_dir, profile, unpacked: unpacked.clone(), read: None, done: None });
    status(window, i18n::tr("Reading the Xbox save..."));
    let hwnd = window as usize;
    // Unpacking and reading off the window's thread (`XBOX_READ` goes on).
    std::thread::spawn(move || {
        let read = (|| -> Result<xboxsave::Export, String> {
            let look = match &unpacked {
                Some(dir) => {
                    let _ = std::fs::remove_dir_all(dir);
                    xboxsave::unzip(&picked, dir)?;
                    dir.clone()
                }
                None => picked.parent().map(Path::to_path_buf).unwrap_or_default(),
            };
            let root = xboxsave::find_root(&look).ok_or_else(|| {
                i18n::tr("No Xbox save export found there (its editable folder is missing).").to_owned()
            })?;
            xboxsave::read(&root)
        })();
        if let Some(job) = XBOX_JOB.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
            job.read = Some(read);
        }
        // SAFETY: posts to our launcher window.
        unsafe { PostMessageW(hwnd as HWND, XBOX_READ, 0, 0) };
    });
}

/// The Xbox save export was read (`XBOX_READ`): asks, then backs up and
/// imports off the window's thread (`XBOX_DONE` reports).
fn xbox_read(window: HWND) {
    use crate::support::xboxsave;
    let mut slot = XBOX_JOB.lock().unwrap_or_else(|e| e.into_inner());
    let Some(job) = slot.as_mut() else {
        BUSY.store(false, Ordering::Release);
        return;
    };
    let export = match job.read.take() {
        Some(Result::Ok(export)) => export,
        Some(Err(e)) => {
            let job = slot.take();
            drop(slot);
            xbox_end(window, job);
            say(window, &format!("{}: {e}", i18n::tr("The Xbox save was not imported")));
            return;
        }
        None => return,
    };
    let shown = profiles::display_name(&job.profile);
    let names: Vec<&str> = export.containers.iter().map(|c| c.name.as_str()).collect();
    let empty = if export.empty.is_empty() {
        String::new()
    } else {
        format!("\n\n{} {}", i18n::tr("Left out, as they hold nothing:"), export.empty.join(", "))
    };
    let prompt = format!(
        "{} \"{shown}\"?\n\n{}{empty}\n\n{}",
        i18n::tr("Import these Xbox saves into save profile"),
        names.join(", "),
        i18n::tr("The profile's current saves are backed up first (saves-backup), and the imported ones become the newest version of each save."),
    );
    let (title_dir, profile) = (job.title_dir.clone(), job.profile.clone());
    drop(slot);
    // SAFETY: a Yes/No box over our window.
    let answer = unsafe {
        MessageBoxW(window, wide(&prompt).as_ptr(), wide(i18n::tr("Import Xbox save")).as_ptr(), MB_YESNO | MB_ICONQUESTION)
    };
    if answer != IDYES {
        let job = XBOX_JOB.lock().unwrap_or_else(|e| e.into_inner()).take();
        xbox_end(window, job);
        status(window, i18n::tr("Xbox save import cancelled."));
        return;
    }
    status(window, i18n::tr("Importing the Xbox save..."));
    let hwnd = window as usize;
    std::thread::spawn(move || {
        let done = profiles::backup_saves(&title_dir, &profile)
            .map_err(|e| format!("{}: {e}", i18n::tr("Could not back up the saves")))
            .map(|_| xboxsave::import(&export.containers, &profiles::saves_dir_for(&title_dir, &profile)));
        if let Some(job) = XBOX_JOB.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
            job.done = Some(done);
        }
        // SAFETY: posts to our launcher window.
        unsafe { PostMessageW(hwnd as HWND, XBOX_DONE, 0, 0) };
    });
}

/// The Xbox save import finished (`XBOX_DONE`): what went in, said.
fn xbox_done(window: HWND) {
    let job = XBOX_JOB.lock().unwrap_or_else(|e| e.into_inner()).take();
    let done: Option<Result<(Vec<String>, Vec<(String, String)>), String>> = job
        .as_ref()
        .and_then(|j| j.done.clone())
        .map(|d| d.map(|i| (i.done, i.failed)));
    let shown = job.as_ref().map(|j| profiles::display_name(&j.profile)).unwrap_or_default();
    xbox_end(window, job);
    match done {
        Some(Result::Ok((done, failed))) if failed.is_empty() => status(
            window,
            &format!("{} {} \"{shown}\".", done.len(), i18n::tr("Xbox saves imported into save profile")),
        ),
        Some(Result::Ok((done, failed))) => {
            let failed: Vec<String> = failed.iter().map(|(n, why)| format!("{n}: {why}")).collect();
            let went_in = if done.is_empty() { i18n::tr("none").to_owned() } else { done.join(", ") };
            say(
                window,
                &format!(
                    "{}\n\n{} {went_in}\n\n{}\n{}\n\n{}",
                    i18n::tr("The Xbox save was only partly imported."),
                    i18n::tr("Imported:"),
                    i18n::tr("Not imported:"),
                    failed.join("\n"),
                    i18n::tr("The saves from before are in the profile's saves-backup folder."),
                ),
            );
        }
        Some(Err(e)) => say(window, &format!("{}: {e}", i18n::tr("The Xbox save was not imported"))),
        None => {}
    }
}

/// Ends an Xbox save import: its unpacked folder removed, the launcher free.
fn xbox_end(window: HWND, job: Option<XboxJob>) {
    if let Some(dir) = job.and_then(|j| j.unpacked) {
        let _ = std::fs::remove_dir_all(dir);
    }
    BUSY.store(false, Ordering::Release);
    refresh_profiles(window);
}

fn open_profile_folder(window: HWND) {
    let Some(title_dir) = require_title_data_dir(window) else {
        return;
    };
    let active = with(|s| s.choices.save_profile.clone()).unwrap_or_default();
    let dir = profiles::saves_dir_for(&title_dir, &active);
    let label = format!("{} save profile", profiles::display_name(&active));
    open_folder_in_explorer(window, &dir, &label);
}

/// Deletes the rebuilt-on-demand caches (`shaders`, `pipelines`, `images`) on a
/// background worker thread; saves, settings and profiles are untouched.
fn clear_caches(window: HWND) {
    if BUSY.swap(true, Ordering::AcqRel) {
        return;
    }
    status(window, "Clearing caches...");
    again(window);
    let hwnd = window as usize;
    std::thread::spawn(move || {
        let report = clear_caches_worker();
        *CACHE_CLEAR_RESULT.lock().unwrap_or_else(|e| e.into_inner()) = Some(report);
        // SAFETY: posting our completion message back to our own launcher window.
        unsafe { PostMessageW(hwnd as HWND, CACHE_CLEAR_DONE, 0, 0) };
    });
}

fn clear_caches_worker() -> CacheClearReport {
    let cfg = match larp_core::Config::load() {
        Result::Ok(cfg) => cfg,
        Result::Err(error) => {
            return CacheClearReport {
                freed_bytes: 0,
                failed: Vec::new(),
                config_error: Some(format!("{error:#}")),
            };
        }
    };
    let mut freed_bytes = 0u64;
    let mut failed = Vec::new();
    for sub in ["shaders", "pipelines", "images"] {
        let dir = cfg.cache_dir.join(sub);
        if let Result::Err(error) = larp_core::ensure_outside_repo(&dir) {
            tracing::warn!(%error, sub, "refusing to clear cache folder inside repo");
            failed.push(sub);
            continue;
        }
        if !dir.exists() {
            continue;
        }
        let before = tree_bytes(&dir);
        match std::fs::remove_dir_all(&dir) {
            Result::Ok(()) => freed_bytes = freed_bytes.saturating_add(before),
            Result::Err(error) => {
                tracing::warn!(%error, sub, "cache folder not fully removed");
                let after = tree_bytes(&dir);
                freed_bytes = freed_bytes.saturating_add(before.saturating_sub(after));
                failed.push(sub);
            }
        }
    }
    CacheClearReport {
        freed_bytes,
        failed,
        config_error: None,
    }
}

/// Bytes of every file under `dir`.
fn tree_bytes(dir: &Path) -> u64 {
    let Result::Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    let mut total = 0u64;
    for entry in entries.flatten() {
        let path = entry.path();
        match entry.file_type() {
            Result::Ok(kind) if kind.is_dir() => total += tree_bytes(&path),
            Result::Ok(kind) if kind.is_file() => {
                total += entry.metadata().map(|meta| meta.len()).unwrap_or(0)
            }
            _ => {}
        }
    }
    total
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
        What::Language => {
            let c = with(|s| {
                s.choices.chinese = !s.choices.chinese;
                i18n::set_chinese(s.choices.chinese);
                s.choices.clone()
            });
            if let Some(c) = c {
                let _ = keep(&c);
            }
            again(window);
            return;
        }
        What::ResetKeys => {
            with(|s| {
                s.choices.mouse.keys = controls::Controls::default().keys;
                s.capturing = None;
                s.status = "Key bindings reset to their defaults.".to_owned();
            });
            if let Some(c) = with(|s| s.choices.clone()) {
                let _ = keep(&c);
            }
            again(window);
            return;
        }
        What::ImportXbox => {
            import_xbox_save(window);
            return;
        }
        What::SavesFolder => {
            pick_saves_folder(window);
            return;
        }
        What::SavesDefault => {
            set_saves_folder(window, String::new());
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
                s.status = "Applied Fast (Recommended) renderer preset.".to_owned();
            });
            refresh_cache(window);
            return;
        }
        What::Defaults => {
            let cur = chosen(window);
            let vendor = with(|s| s.gpu.as_ref().map(|g| g.vendor)).flatten();
            show(
                window,
                // Defaults of the picture and engine options: where the game
                // and its saves are, the language, the controls and the
                // typed-in settings stay as they are.
                Choices {
                    exe: cur.exe,
                    adapter: cur.adapter,
                    save_profile: cur.save_profile,
                    prompts: cur.prompts,
                    data_dir: cur.data_dir,
                    chinese: cur.chinese,
                    mouse: cur.mouse,
                    controls_mode: cur.controls_mode,
                    extra: cur.extra,
                    ..Choices::default_for(vendor)
                },
            );
            refresh_cache(window);
            return;
        }
        What::Safe => {
            with(|s| {
                let c = &mut s.choices;
                (c.fast, c.stream, c.soft, c.gpu_opt, c.pc_quality, c.inplace) =
                    (false, false, false, false, false, 0);
                s.status = "Applied Safe Mode preset.".to_owned();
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
        What::ClearCaches => {
            if BUSY.load(Ordering::Acquire) {
                return;
            }
            // SAFETY: standard Win32 Yes/No confirmation box over our window.
            let go = unsafe {
                MessageBoxW(
                    window,
                    wide("Delete the translated shaders, compiled pipelines and cached images?\n\nSaves, settings and profiles are kept. Shaders are translated and pipelines compiled again on the next launch, which can take minutes.").as_ptr(),
                    wide("ReVictory-RDNA3 - Clear caches").as_ptr(),
                    MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2,
                )
            } == IDYES;
            if !go {
                return;
            }
            clear_caches(window);
            return;
        }
        What::Shaders => vec![Job::Shaders],
        What::Warm => vec![Job::Warm],
        What::WarmAll => vec![Job::WarmAll],
        w if is_play(w) && with(|s| s.progress.is_some()).unwrap_or(false) => {
            cancel();
            status(window, "Cancelling...");
            return;
        }
        w if is_play(w) => {
            let exe_ok = with(|s| Path::new(&s.choices.exe).is_file()).unwrap_or(false);
            if !exe_ok {
                browse(window);
                return;
            }
            // (`prepare`, v2's "prepare before each start", is no longer
            // offered: one kept in launcher.txt does nothing.)
            let cache = with(|s| s.cache).unwrap_or(CacheHealth::Checking);
            match cache {
                CacheHealth::Checking => return,
                CacheHealth::Cold | CacheHealth::NeedsWork(_) => warm_jobs_for(cache),
                CacheHealth::Warm(_) => vec![Job::Play],
            }
        }
        _ => return,
    };
    let c = chosen(window);
    if !Path::new(&c.exe).is_file() {
        return say(
            window,
            &format!("Choose the game's {TITLE} first (or put this program into its folder)."),
        );
    }
    if let Err(e) = keep(&c) {
        say(window, &format!("The settings could not be saved: {e:#}"));
    }
    if jobs
        .iter()
        .any(|j| matches!(j, Job::Warm | Job::WarmAll | Job::Play))
        && agility::needs_install()
    {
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
                    && matches!(
                        WIDGETS[i].kind,
                        Kind::Dropdown | Kind::Switch | Kind::Button
                    )
                {
                    s.selected = Some(i);
                }
                let prof_hot = profile_row_at(s, x, y);
                let prev_prof = std::mem::replace(&mut s.hot_profile_row, prof_hot);
                let key_hot = key_cell_at(s, x, y);
                let prev_key = std::mem::replace(&mut s.hot_key, key_hot);
                prev != now || prev_prof != prof_hot || prev_key != key_hot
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

            // A key binding box: wait for the key to bind (a second click on it
            // cancels; a click elsewhere cancels too).
            let key_hit = with(|s| {
                let at = key_cell_at(s, x, y);
                let was = s.capturing.take();
                if let Some(i) = at
                    && !back
                    && was != Some(i)
                {
                    s.capturing = Some(i);
                }
                (at.is_some(), was.is_some())
            });
            if let Some((hit, was)) = key_hit
                && (hit || was)
            {
                again(window);
                if hit {
                    return 0;
                }
            }

            // Check profile list row click on Tab::Profiles.
            if !back
                && !BUSY.load(Ordering::Acquire)
                && let Some(row_idx) = with(|s| profile_row_at(s, x, y)).flatten()
            {
                let saved = with(|s| {
                    if let Some(p) = s.profiles.get(row_idx) {
                        s.choices.save_profile = if p.is_default {
                            String::new()
                        } else {
                            p.name.clone()
                        };
                        s.status = format!("Active save profile: {}", p.name);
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
                if !back
                    || matches!(
                        WIDGETS[n].kind,
                        Kind::Dropdown | Kind::CompactDropdown | Kind::GpuPill
                    )
                {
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
                        if matches!(w.what, What::HomeStatusArea | What::DockStatusArea)
                            && s.progress.is_some()
                        {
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
            unsafe {
                SetCursor(LoadCursorW(
                    null_mut(),
                    if hand { IDC_HAND } else { IDC_ARROW },
                ))
            };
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
        // A key binding waiting for its key: the key pressed (Esc cancels), or
        // the middle and side mouse buttons.
        // (Alt is taken when it is let go, alone: pressed, it may start Alt+Tab.)
        WM_KEYDOWN | WM_SYSKEYDOWN | WM_MBUTTONDOWN | WM_XBUTTONDOWN | WM_KEYUP | WM_SYSKEYUP
            if with(|s| s.capturing.is_some()).unwrap_or(false)
                && (!matches!(message, WM_KEYUP | WM_SYSKEYUP) || w == 0x12) =>
        {
            if matches!(message, WM_KEYDOWN | WM_SYSKEYDOWN) && w == 0x12 {
                return 0;
            }
            let vk = match message {
                WM_MBUTTONDOWN => 0x04,
                WM_XBUTTONDOWN => {
                    if (w >> 16) & 0xffff == 1 {
                        0x05
                    } else {
                        0x06
                    }
                }
                _ => w as u32,
            };
            let changed = with(|s| {
                let i = s.capturing.take()?;
                if vk == u32::from(VK_ESCAPE) {
                    return None;
                }
                let name = controls::vk_name(vk)?;
                // The game always takes 1 to 4 as the D-pad (larp's
                // `build_bindings`), whatever else they are bound to: on
                // another action they would press both.
                let action = controls::ACTIONS.get(i).map_or("", |(k, _, _)| *k);
                if matches!(name.as_str(), "1" | "2" | "3" | "4") && !action.starts_with("dpad_") {
                    s.status = i18n::tr("Keys 1 to 4 are always the D-pad in the game; choose another key.").to_owned();
                    return None;
                }
                // A key bound elsewhere moves here (no two actions share one).
                for (j, k) in s.choices.mouse.keys.iter_mut().enumerate() {
                    if j != i && *k == name {
                        *k = "NONE".to_owned();
                    }
                }
                s.choices.mouse.keys[i] = name;
                Some(s.choices.clone())
            })
            .flatten();
            if let Some(c) = changed {
                let _ = keep(&c);
            }
            again(window);
            if message == WM_XBUTTONDOWN { 1 } else { 0 }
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
                switch_tab(
                    window,
                    if w == usize::from(b'Q') {
                        cur.prev()
                    } else {
                        cur.next()
                    },
                );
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
            if let Some(result) = AGILITY_RESULT
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take()
            {
                if result.is_ok() {
                    status(
                        window,
                        &format!(
                            "D3D12 Agility SDK {} installed. Ready.",
                            agility::SDK_VERSION
                        ),
                    );
                } else {
                    status(window, "D3D12 Agility SDK install failed.");
                }
                again(window);
                agility::notify_result(window, &result);
            }
            0
        }
        XBOX_READ => {
            xbox_read(window);
            0
        }
        XBOX_DONE => {
            xbox_done(window);
            0
        }
        CACHE_CLEAR_DONE => {
            BUSY.store(false, Ordering::Release);
            if let Some(report) = CACHE_CLEAR_RESULT
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take()
            {
                if let Some(error) = report.config_error {
                    status(window, "Could not clear caches.");
                    say(
                        window,
                        &format!("Could not load cache configuration: {error}"),
                    );
                } else if !report.failed.is_empty() {
                    let names = report.failed.join(", ");
                    status(
                        window,
                        &format!(
                            "Partially cleared caches ({} MiB freed); could not remove: {names}.",
                            report.freed_bytes >> 20
                        ),
                    );
                    say(
                        window,
                        &format!(
                            "Some cache folders could not be removed ({names}).\n\n\
                             Close any running game or process using them and try again."
                        ),
                    );
                } else {
                    status(
                        window,
                        &format!(
                            "Caches cleared ({} MiB); the next launch rebuilds them.",
                            report.freed_bytes >> 20
                        ),
                    );
                }
            }
            refresh_cache(window);
            again(window);
            0
        }
        DONE => {
            let (code, play) = (w as u32, l == Job::Play as LPARAM);
            show(window, kept());
            refresh_profiles(window);
            refresh_cache(window);
            // SAFETY: our window.
            unsafe {
                ShowWindow(window, SW_SHOW);
                SetForegroundWindow(window);
            }
            match code {
                0 => status(window, if play { "The game has ended." } else { "Done." }),
                CANCELLED_CODE => status(window, "Cancelled."),
                RESTARTS_STOPPED_CODE => {
                    status(
                        window,
                        &format!("The game asked to restart {QUICK_RESTARTS} times in a row; not started again."),
                    );
                    let log = home().map(|h| h.join("logs").join("launcher-output.txt"));
                    say(
                        window,
                        &format!(
                            "The game asked to start again {QUICK_RESTARTS} times, each within seconds of starting; it was not started again. \
                             Its log: {}",
                            log.map_or_else(|_| "launcher-output.txt".to_owned(), |p| p.display().to_string())
                        ),
                    );
                }
                u32::MAX => status(window, "Not started."),
                _ => status(
                    window,
                    &format!(
                        "Ended with {code:#010X}. Check logs: launcher-output.txt (earlier runs: launcher-output.1.txt to .5) and the newest play log."
                    ),
                ),
            }
            0
        }
        WM_CLOSE => {
            if BUSY.load(Ordering::Acquire) {
                let msg = if with(|s| s.progress.is_some()).unwrap_or(false) {
                    "A shader or pipeline build is running. Click CANCEL first, or wait for it to finish."
                } else {
                    "Wait until what is running has ended (or close its window)."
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

/// The three editable fields (shown only on the settings sub-tab that owns them).
fn edits(window: HWND) {
    for (id, [x, y, w, h], size, hint) in [
        (EXE, [272, 126, 708, 18], 13, "game_scarlett_master.exe"),
        (
            EXTRA,
            [710, 327, 396, 18],
            13,
            "LARP_NAME=value; LARP_OTHER=value",
        ),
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
            let font = CreateFontW(
                -px(size),
                0,
                0,
                0,
                400,
                0,
                0,
                0,
                1,
                0,
                0,
                5,
                0,
                wide("Segoe UI").as_ptr(),
            );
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
    let startup = GdiplusStartupInput {
        GdiplusVersion: 1,
        ..Default::default()
    };
    // SAFETY: a buffer of that length. Started from Explorer the console is
    // ours alone, and not needed. GDI+ for the life of the process.
    unsafe {
        if GetConsoleProcessList(processes.as_mut_ptr(), processes.len() as u32) == 1 {
            FreeConsole();
        }
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_SYSTEM_AWARE);
        DPI.store(GetDpiForSystem().max(96), Ordering::Relaxed);
        anyhow::ensure!(
            GdiplusStartup(&mut token, &startup, null_mut()) == Ok,
            "GDI+ could not be started"
        );
    }
    let mut first = kept();
    let (title_data_dir, profiles) = load_save_profiles(&first.exe);
    if !profiles::is_default_name(&first.save_profile)
        && !profiles
            .iter()
            .any(|p| p.name.eq_ignore_ascii_case(&first.save_profile))
    {
        first.save_profile.clear();
    }
    let gpus = detected_gpus().to_vec();
    let gpu = selected_gpu(&first.adapter);
    let pf = pagefile::probe();
    let ready = if first.exe.is_empty() {
        "Choose the game's executable to begin."
    } else {
        "Ready."
    };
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
        status: ready.to_owned(),
        cache: CacheHealth::Checking,
        progress: None,
        gpu,
        gpus,
        pagefile: pf,
        title_data_dir,
        profiles,
        capturing: None,
        hot_key: None,
    });
    let class = wide(super::LAUNCHER_CLASS);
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
        anyhow::ensure!(
            RegisterClassW(&description) != 0,
            "the launcher's window class was refused"
        );
        let style = WS_POPUP | WS_MINIMIZEBOX | WS_SYSMENU | WS_CLIPCHILDREN;
        let (w, h) = (px(WIDTH), px(HEIGHT));
        let x = (GetSystemMetrics(SM_CXSCREEN) - w) / 2;
        let y = (GetSystemMetrics(SM_CYSCREEN) - h) / 2;
        let name = wide("ReVictory-RDNA3");
        let window = CreateWindowExW(
            0,
            class.as_ptr(),
            name.as_ptr(),
            style,
            x,
            y,
            w,
            h,
            null_mut(),
            null_mut(),
            instance,
            null(),
        );
        anyhow::ensure!(!window.is_null(), "the launcher's window could not be made");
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
            // Esc in a text box acts as on the window; Enter there ends the
            // typing and does not start the game.
            if message.message == WM_KEYDOWN && message.hwnd != window {
                if message.wParam == usize::from(VK_ESCAPE) {
                    SendMessageW(window, WM_KEYDOWN, message.wParam, message.lParam);
                    continue;
                }
                if message.wParam == usize::from(VK_RETURN) {
                    SetFocus(window);
                    continue;
                }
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
            capturing: None,
            hot_key: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_saves_folder_inside_the_other_is_seen() {
        let base = std::env::temp_dir().join(format!("revictory-inside-{}", std::process::id()));
        let old = base.join("Data");
        std::fs::create_dir_all(&old).unwrap();
        assert!(same_or_inside(&old.join("New"), &old), "a new folder under the old one");
        assert!(same_or_inside(&old.join("a").join("b"), &old));
        assert!(same_or_inside(&old, &base), "the old one under the new");
        assert!(same_or_inside(Path::new(&old.to_string_lossy().to_uppercase()), &old), "any case");
        assert!(!same_or_inside(&base.join("Database"), &old), "a name that starts alike is apart");
        assert!(!same_or_inside(&base.join("Other"), &old));
        let _ = std::fs::remove_dir_all(base);
    }

    fn test_state(tab: Tab, sub: SettingsSub, advanced_engine: bool) -> State {
        let exe = std::env::current_exe()
            .unwrap()
            .to_string_lossy()
            .into_owned();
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
            choices: Choices {
                exe,
                ..Choices::default()
            },
            tab,
            settings_sub: sub,
            advanced_engine,
            hot: None,
            hot_profile_row: None,
            profile_scroll: 0,
            open_dropdown: None,
            selected: first_inspectable(sub),
            status: "Ready.".into(),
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
            capturing: None,
            hot_key: None,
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
            let visible: Vec<(usize, &Widget)> = WIDGETS
                .iter()
                .enumerate()
                .filter(|(_, w)| widget_visible(w, &state))
                .collect();
            for (pos, &(n, a)) in visible.iter().enumerate() {
                let [x, y, w, h] = a.at;
                assert!(
                    x >= 0 && y >= 0 && x + w <= WIDTH && y + h <= HEIGHT,
                    "{tab:?}/{sub:?} {:?}",
                    a.what
                );
                for &(_, b) in &visible[pos + 1..] {
                    let apart = x + w <= b.at[0]
                        || b.at[0] + b.at[2] <= x
                        || y + h <= b.at[1]
                        || b.at[1] + b.at[3] <= y;
                    assert!(apart, "{tab:?}/{sub:?}: {:?} and {:?}", a.what, b.what);
                }
                assert_eq!(
                    under(&state, x + w / 2, y + h / 2),
                    Some(n),
                    "{tab:?}/{sub:?} {:?}",
                    a.what
                );
            }
        }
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
            What::Prompts,
        ] {
            let all = values(what, &c).0.len();
            for at in 0..all {
                choose(what, at, &mut c);
                assert_eq!(values(what, &c).1, at, "{what:?}");
            }
        }
        // Reset console back to Series X before picking a size (the loop above
        // ends on Series S, which caps output at 1920x1080).
        choose(What::Console, 0, &mut c);
        let qhd = OUTPUT_RESOLUTIONS
            .iter()
            .position(|(k, _)| *k == "2560x1440")
            .unwrap();
        choose(What::Resolution, qhd, &mut c);
        assert_eq!(c.output, "2560x1440");
        choose(What::Resolution, 0, &mut c);
        assert!(c.output.is_empty());
        c.output = "3000x2000".into();
        assert_eq!(
            values(What::Resolution, &c).0.last().unwrap(),
            "3000x2000 (Custom)"
        );
        c.cap = "20.000".into();
        assert_eq!(values(What::Cap, &c).0.last().unwrap(), "50 fps");
        // AMD / non-NVIDIA hides NVIDIA DLSS and DLSS FG options; NVIDIA exposes both.
        let amd = Choices::default_for(Some(GpuVendor::Amd));
        assert_eq!(values(What::FsrVersion, &amd).0, vec!["FSR 4", "FSR 3.1"]);
        assert_eq!(values(What::FramegenVersion, &amd).0, vec!["AMD FSR"]);
        let nv = Choices::default_for(Some(GpuVendor::Nvidia));
        assert_eq!(
            values(What::FsrVersion, &nv).0,
            vec!["FSR 4", "FSR 3.1", "NVIDIA DLSS"]
        );
        assert_eq!(
            values(What::FramegenVersion, &nv).0,
            vec!["AMD FSR", "DLSS FG (2x)", "DLSS FG (3x)", "DLSS FG (4x)"]
        );
        // Each DLSS FG entry picks its multiplier and shows as picked.
        let mut nv_fg = nv.clone();
        for at in 0..4 {
            choose(What::FramegenVersion, at, &mut nv_fg);
            assert_eq!(values(What::FramegenVersion, &nv_fg).1, at);
        }
        assert_eq!(nv_fg.dlss_fg, 4);
        // DLSS FG leaves an FSR upscaler as it is (larp takes the pair).
        let mut fsr_fg = nv.clone();
        choose(What::FsrVersion, 1, &mut fsr_fg);
        choose(What::FramegenVersion, 2, &mut fsr_fg);
        assert!(!fsr_fg.dlss && fsr_fg.dlss_fg == 3);
        // Ultra Performance tier renders at 1/3 scale.
        assert_eq!(upscaler_render_size(4, (3840, 2160)), Some((1280, 720)));
        assert_eq!(upscaler_render_size(4, (5120, 2160)), Some((1706, 720)));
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
        assert_eq!(
            warm_jobs_for(CacheHealth::Cold),
            vec![Job::Shaders, Job::Warm]
        );
        assert_eq!(warm_jobs_for(stale_both), vec![Job::Shaders, Job::Warm]);
        assert_eq!(warm_jobs_for(warm_only), vec![Job::Warm]);
        assert!(warm_jobs_for(warm).is_empty());
    }

    #[test]
    fn embedded_assets_decode_and_tabs_render() {
        let mut token = 0;
        let startup = GdiplusStartupInput {
            GdiplusVersion: 1,
            ..Default::default()
        };
        // SAFETY: initialize GDI+ for headless bitmap verification.
        unsafe {
            assert_eq!(GdiplusStartup(&mut token, &startup, null_mut()), Ok);
        }
        let a = assets();
        assert_ne!(a.background, 0, "embedded background JPEG did not decode");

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
                    status: "Ready.".into(),
                    cache: warm_cache,
                    progress: None,
                    gpu: amd_gpu.clone(),
                    gpus: vec![amd_gpu.clone().unwrap(), nv_gpu.clone().unwrap()],
                    pagefile: pf_ok.clone(),
                    title_data_dir: Some(PathBuf::from(r"C:\Data\7952987A")),
                    profiles: sample_profiles.clone(),
                    capturing: None,
                    hot_key: None,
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
                    status: "Ready.".into(),
                    cache: warm_cache,
                    progress: None,
                    gpu: amd_gpu.clone(),
                    gpus: vec![amd_gpu.clone().unwrap()],
                    pagefile: pf_ok.clone(),
                    title_data_dir: Some(PathBuf::from(r"C:\Data\7952987A")),
                    profiles: sample_profiles.clone(),
                    capturing: None,
                    hot_key: None,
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
                    status: "Ready.".into(),
                    cache: warm_cache,
                    progress: None,
                    gpu: amd_gpu.clone(),
                    gpus: vec![amd_gpu.clone().unwrap()],
                    pagefile: pf_ok.clone(),
                    title_data_dir: Some(PathBuf::from(r"C:\Data\7952987A")),
                    profiles: sample_profiles.clone(),
                    capturing: None,
                    hot_key: None,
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
                    status: "Ready.".into(),
                    cache: warm_cache,
                    progress: None,
                    gpu: nv_gpu.clone(),
                    gpus: vec![nv_gpu.clone().unwrap()],
                    pagefile: pf_ok.clone(),
                    title_data_dir: Some(PathBuf::from(r"C:\Data\7952987A")),
                    profiles: sample_profiles.clone(),
                    capturing: None,
                    hot_key: None,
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
                    status: "Ready.".into(),
                    cache: warm_cache,
                    progress: None,
                    gpu: amd_gpu.clone(),
                    gpus: vec![amd_gpu.clone().unwrap()],
                    pagefile: pf_ok.clone(),
                    title_data_dir: Some(PathBuf::from(r"C:\Data\7952987A")),
                    profiles: sample_profiles.clone(),
                    capturing: None,
                    hot_key: None,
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
                    status: "Ready.".into(),
                    cache: warm_cache,
                    progress: None,
                    gpu: amd_gpu,
                    gpus: Vec::new(),
                    pagefile: pf_ok.clone(),
                    title_data_dir: Some(PathBuf::from(r"C:\Data\7952987A")),
                    profiles: sample_profiles.clone(),
                    capturing: None,
                    hot_key: None,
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
                    status: "Warming the pipelines you have used ...".into(),
                    cache: CacheHealth::Checking,
                    progress: Some(Progress {
                        step: 2,
                        steps: 2,
                        title: "Warming the pipelines you have used".into(),
                        done: 1_280,
                        total: 2_000,
                        detail: "1,280 / 2,000 \u{00b7} 420 cached, 860 compiled \u{00b7} 14s"
                            .into(),
                    }),
                    gpu: nv_gpu,
                    gpus: Vec::new(),
                    pagefile: pf_ok,
                    title_data_dir: None,
                    profiles: sample_profiles,
                    capturing: None,
                    hot_key: None,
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
