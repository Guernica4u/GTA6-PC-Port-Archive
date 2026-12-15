//! Pindu-inspired in-game Quick Access Menu (QAM) state machine, live engine overrides,
//! controller chord/navigation decoder, Mod Hub + Open Mod Bridge v1, and host file-IPC.
//!
//! Coexists cleanly with classic `F1` (`crate::menu`): `menu::is_open()` returns true when
//! **either** `F1` or the QAM is open, so every input-suppression site across `victory-hle`
//! and `victory-loader` (keyboard, mouse, map mouse, and real XInput/HID gamepads) blocks
//! title bleed-through automatically.

pub mod ipc;
pub mod json;
pub mod mod_bridge;

use std::path::PathBuf;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicI8, AtomicU8, AtomicU32, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use crate::menu::{self, Action as MenuAction, Menu};

pub use ipc::{GameTelemetry, HostState, IpcResponse, OverlayIpc, overlay_dir_from_env};
pub use json::JsonValue;
pub use mod_bridge::{
    HotkeyConflict, ModBridgeManifest, ModControl, ModControlKind, RuntimeModState,
    RuntimeModStatus, clear_runtime_mods, detect_hotkey_conflicts, dispatch_bridge_command,
    load_bridge_manifests, record_runtime_mod, runtime_mods,
};

// ---------------------------------------------------------------------------
// Global cross-crate runtime atomics (victory-core <-> gpu / hle / victory)
// ---------------------------------------------------------------------------

static QAM_OPEN: AtomicBool = AtomicBool::new(false);

/// Sentinel meaning "no live override; use env / startup default".
const FRAME_INTERVAL_UNSET: u64 = u64::MAX;
static LIVE_FRAME_INTERVAL_US: AtomicU64 = AtomicU64::new(FRAME_INTERVAL_UNSET);

/// Sentinel meaning "no live override; use VICTORY_FSR_SHARPNESS / default".
const SHARPNESS_UNSET: u32 = u32::MAX;
static LIVE_FSR_SHARPNESS_BITS: AtomicU32 = AtomicU32::new(SHARPNESS_UNSET);

pub fn is_open() -> bool {
    QAM_OPEN.load(Ordering::Relaxed)
}

pub fn set_open(open: bool) {
    QAM_OPEN.store(open, Ordering::Relaxed);
}

/// Visual presentation mode for all in-game overlays (QAM, F1 menu, F3 HUD).
///
/// - `Pc`: compact monospace tactical HUD + dark obsidian glass with red/orange accents.
/// - `Console`: sleek Pindu-launcher Lobby style (full-height dark glass drawers,
///   proportional Adwaita Sans typography, expanding pill tabs, 3-column Quick tiles,
///   soft glass boxed lists, crisp white focus rings, and controller button glyphs).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum OverlayStyle {
    Pc = 0,
    Console = 1,
}

impl OverlayStyle {
    pub fn label(self) -> &'static str {
        match self {
            Self::Pc => "PC",
            Self::Console => "Console",
        }
    }

    pub fn config_value(self) -> &'static str {
        match self {
            Self::Pc => "pc",
            Self::Console => "console",
        }
    }

    pub fn toggle(self) -> Self {
        match self {
            Self::Pc => Self::Console,
            Self::Console => Self::Pc,
        }
    }
}

pub fn parse_overlay_style(raw: Option<&str>) -> OverlayStyle {
    match raw.map(|s| s.trim().to_ascii_lowercase()).as_deref() {
        Some("console" | "pindu" | "deck" | "1") => OverlayStyle::Console,
        _ => OverlayStyle::Pc,
    }
}

fn overlay_style_cell() -> &'static AtomicU8 {
    static STYLE: OnceLock<AtomicU8> = OnceLock::new();
    STYLE.get_or_init(|| {
        AtomicU8::new(parse_overlay_style(std::env::var("VICTORY_OVERLAY_STYLE").ok().as_deref()) as u8)
    })
}

pub fn overlay_style() -> OverlayStyle {
    if overlay_style_cell().load(Ordering::Relaxed) == OverlayStyle::Console as u8 {
        OverlayStyle::Console
    } else {
        OverlayStyle::Pc
    }
}

pub fn set_overlay_style(style: OverlayStyle) {
    overlay_style_cell().store(style as u8, Ordering::Relaxed);
}

/// Configured keyboard toggle key label from `VICTORY_QAM_KEY` (default `"F11"`).
pub fn toggle_key_label() -> &'static str {
    parse_toggle_key_label(std::env::var("VICTORY_QAM_KEY").ok().as_deref())
}

pub fn parse_toggle_key_label(raw: Option<&str>) -> &'static str {
    match raw.map(|s| s.trim().to_ascii_uppercase()).as_deref() {
        Some("F6") => "F6",
        Some("F7") => "F7",
        Some("F8") => "F8",
        Some("F9") => "F9",
        Some("F11") => "F11",
        Some("HOME") => "Home",
        _ => "F11",
    }
}

/// Whether the QAM is enabled (`VICTORY_QAM=0` disables; always off in benchmarks).
pub fn enabled() -> bool {
    !crate::bench::running()
        && std::env::var("VICTORY_QAM").map_or(true, |v| v.trim() != "0")
}

/// Live frame-interval override in microseconds (`Some(0)` = uncapped, `None` = env default).
pub fn live_frame_interval() -> Option<Duration> {
    let raw = LIVE_FRAME_INTERVAL_US.load(Ordering::Relaxed);
    if raw == FRAME_INTERVAL_UNSET {
        None
    } else {
        Some(Duration::from_micros(raw))
    }
}

pub fn set_live_frame_interval_us(us: Option<u64>) {
    LIVE_FRAME_INTERVAL_US.store(us.unwrap_or(FRAME_INTERVAL_UNSET), Ordering::Relaxed);
}

/// Live FSR RCAS sharpening override (`0.0..=1.0`, `None` = env default).
pub fn live_fsr_sharpness() -> Option<f32> {
    let bits = LIVE_FSR_SHARPNESS_BITS.load(Ordering::Relaxed);
    if bits == SHARPNESS_UNSET {
        None
    } else {
        Some(f32::from_bits(bits).clamp(0.0, 1.0))
    }
}

pub fn set_live_fsr_sharpness(value: Option<f32>) {
    let bits = value.map_or(SHARPNESS_UNSET, |v| v.clamp(0.0, 1.0).to_bits());
    LIVE_FSR_SHARPNESS_BITS.store(bits, Ordering::Relaxed);
}

// ---------------------------------------------------------------------------
// Raw gamepad snapshot bridge (gameinput.rs -> QAM navigation & chords)
// ---------------------------------------------------------------------------

pub const PAD_MENU: u32 = 1 << 0;
pub const PAD_VIEW: u32 = 1 << 1;
pub const PAD_A: u32 = 1 << 2;
pub const PAD_B: u32 = 1 << 3;
pub const PAD_X: u32 = 1 << 4;
pub const PAD_Y: u32 = 1 << 5;
pub const PAD_DPAD_UP: u32 = 1 << 6;
pub const PAD_DPAD_DOWN: u32 = 1 << 7;
pub const PAD_DPAD_LEFT: u32 = 1 << 8;
pub const PAD_DPAD_RIGHT: u32 = 1 << 9;
pub const PAD_LB: u32 = 1 << 10;
pub const PAD_RB: u32 = 1 << 11;
pub const PAD_L3: u32 = 1 << 12;
pub const PAD_R3: u32 = 1 << 13;
pub const PAD_GUIDE: u32 = 1 << 14;
pub const PAD_MISC1: u32 = 1 << 15;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PadSnapshot {
    pub connected: bool,
    pub buttons: u32,
    /// Quantized left stick (-100..=100, right positive, up positive).
    pub left_x: i8,
    pub left_y: i8,
}

static PAD_CONNECTED: AtomicBool = AtomicBool::new(false);
static PAD_BUTTONS: AtomicU32 = AtomicU32::new(0);
static PAD_LEFT_X: AtomicI8 = AtomicI8::new(0);
static PAD_LEFT_Y: AtomicI8 = AtomicI8::new(0);

pub fn publish_pad_snapshot(snap: PadSnapshot) {
    PAD_CONNECTED.store(snap.connected, Ordering::Relaxed);
    PAD_BUTTONS.store(snap.buttons, Ordering::Relaxed);
    PAD_LEFT_X.store(snap.left_x, Ordering::Relaxed);
    PAD_LEFT_Y.store(snap.left_y, Ordering::Relaxed);
}

pub fn pad_snapshot() -> PadSnapshot {
    PadSnapshot {
        connected: PAD_CONNECTED.load(Ordering::Relaxed),
        buttons: PAD_BUTTONS.load(Ordering::Relaxed),
        left_x: PAD_LEFT_X.load(Ordering::Relaxed),
        left_y: PAD_LEFT_Y.load(Ordering::Relaxed),
    }
}

// ---------------------------------------------------------------------------
// Controller chord & navigation decoder (Pindu-style repeat & deadzone)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QamInput {
    Toggle,
    Up,
    Down,
    Left,
    Right,
    Activate,
    Back,
    PrevTab,
    NextTab,
    /// Direct tab switch (e.g., clicking a tab in the top strip).
    SelectTab(QamTab),
    /// Hover-focus a visible row index in `rows()` (ignored for non-selectable rows).
    FocusRow(usize),
    /// Click a visible row index in `rows()` (primary = activate Action / step Choice +1;
    /// secondary = step Choice -1).
    ClickRow {
        row_idx: usize,
        secondary: bool,
    },
}

const STICK_DEADZONE: i8 = 55;
const REPEAT_DELAY: Duration = Duration::from_millis(320);
const REPEAT_RATE: Duration = Duration::from_millis(110);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum NavDir {
    Up,
    Down,
    Left,
    Right,
}

#[derive(Default)]
pub struct QamPadDecoder {
    prev_buttons: u32,
    prev_toggle_chord: bool,
    held_dir: Option<NavDir>,
    held_since: Option<Instant>,
    last_repeat: Option<Instant>,
}

impl QamPadDecoder {
    pub fn poll(&mut self, snap: PadSnapshot, open: bool, now: Instant) -> Vec<QamInput> {
        let mut out = Vec::new();
        if !snap.connected {
            self.prev_buttons = 0;
            self.prev_toggle_chord = false;
            self.held_dir = None;
            return out;
        }
        let b = snap.buttons;
        let pressed = b & !self.prev_buttons;
        self.prev_buttons = b;

        // Universal chord LB+RB+View (never collides with Steam's Guide),
        // plus Pindu's Guide+A and Steam Deck's Misc1 ("...") when exposed.
        let lb_rb_view = (b & (PAD_LB | PAD_RB | PAD_VIEW)) == (PAD_LB | PAD_RB | PAD_VIEW);
        let guide_a = (b & (PAD_GUIDE | PAD_A)) == (PAD_GUIDE | PAD_A);
        let misc1 = (b & PAD_MISC1) != 0;
        let toggle_chord = lb_rb_view || guide_a || misc1;
        if toggle_chord && !self.prev_toggle_chord {
            out.push(QamInput::Toggle);
            self.prev_toggle_chord = true;
            self.held_dir = None;
            return out;
        }
        self.prev_toggle_chord = toggle_chord;

        if !open {
            self.held_dir = None;
            return out;
        }

        if pressed & PAD_LB != 0 {
            out.push(QamInput::PrevTab);
        }
        if pressed & PAD_RB != 0 {
            out.push(QamInput::NextTab);
        }
        if pressed & PAD_A != 0 {
            out.push(QamInput::Activate);
        }
        if pressed & PAD_B != 0 {
            out.push(QamInput::Back);
        }

        let dir = if (b & PAD_DPAD_UP != 0) || snap.left_y > STICK_DEADZONE {
            Some(NavDir::Up)
        } else if (b & PAD_DPAD_DOWN != 0) || snap.left_y < -STICK_DEADZONE {
            Some(NavDir::Down)
        } else if (b & PAD_DPAD_LEFT != 0) || snap.left_x < -STICK_DEADZONE {
            Some(NavDir::Left)
        } else if (b & PAD_DPAD_RIGHT != 0) || snap.left_x > STICK_DEADZONE {
            Some(NavDir::Right)
        } else {
            None
        };

        if let Some(d) = dir {
            let emit = if self.held_dir != Some(d) {
                self.held_dir = Some(d);
                self.held_since = Some(now);
                self.last_repeat = Some(now);
                true
            } else if self
                .held_since
                .is_some_and(|s| now.saturating_duration_since(s) >= REPEAT_DELAY)
                && self
                    .last_repeat
                    .is_some_and(|r| now.saturating_duration_since(r) >= REPEAT_RATE)
            {
                self.last_repeat = Some(now);
                true
            } else {
                false
            };
            if emit {
                out.push(match d {
                    NavDir::Up => QamInput::Up,
                    NavDir::Down => QamInput::Down,
                    NavDir::Left => QamInput::Left,
                    NavDir::Right => QamInput::Right,
                });
            }
        } else {
            self.held_dir = None;
            self.held_since = None;
            self.last_repeat = None;
        }
        out
    }
}

// ---------------------------------------------------------------------------
// Six Pindu-style QAM sections & unified row model
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QamTab {
    Quick = 0,
    Settings = 1,
    Mods = 2,
    Audio = 3,
    Saves = 4,
    Controls = 5,
}

impl QamTab {
    pub const ALL: [QamTab; 6] = [
        Self::Quick,
        Self::Settings,
        Self::Mods,
        Self::Audio,
        Self::Saves,
        Self::Controls,
    ];

    pub fn short_label(self) -> &'static str {
        match self {
            Self::Quick => "Quick",
            Self::Settings => "Config",
            Self::Mods => "Mods",
            Self::Audio => "Audio",
            Self::Saves => "Saves",
            Self::Controls => "Input",
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Self::Quick => "Performance & Quick",
            Self::Settings => "Display & Game Settings",
            Self::Mods => "Mods Hub",
            Self::Audio => "Audio & Media",
            Self::Saves => "Saves & Captures",
            Self::Controls => "Controller & Keybinds",
        }
    }

    pub fn next(self) -> Self {
        Self::ALL[(self as usize + 1) % Self::ALL.len()]
    }

    pub fn prev(self) -> Self {
        Self::ALL[(self as usize + Self::ALL.len() - 1) % Self::ALL.len()]
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RowBadge {
    None,
    Live,
    Restart,
    Warn,
    Bridge,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RowKind {
    Header,
    Info,
    Choice,
    Action,
}

#[derive(Clone, Debug, PartialEq)]
pub struct QamRow {
    pub kind: RowKind,
    pub label: String,
    pub value: String,
    pub badge: RowBadge,
    pub help: String,
    pub action: RowAction,
}

#[derive(Clone, Debug, PartialEq)]
pub enum RowAction {
    None,
    OverlayStyle,
    OpenAudioTab,
    HudMode,
    HudCorner,
    HudScale,
    HudResetStats,
    LiveFpsCap,
    LiveFsrSharpness,
    MangoAppToggle,
    BenchMode,
    BenchStart,
    SaveAndRestart,
    QuitGame,
    MenuSetting(usize),
    OpenBridgeMod(String),
    BridgeControl {
        mod_id: String,
        control_idx: usize,
    },
    ModProfileCycle,
    ModConfigCycle(usize),
    ViseReload,
    AudioSinkCycle,
    AudioVolume,
    AudioMute,
    MediaPlayPause,
    MediaPrev,
    MediaNext,
    QuickSaveBackup,
    TakeScreenshot,
    ReloadKeybinds,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum QamCommand {
    None,
    Redraw,
    SetOverlayStyle(OverlayStyle),
    SetHudMode(u8),
    SetHudCorner(u8),
    StepHudScale(i32),
    ResetHudScale,
    ResetHudStats,
    SaveAndRestart,
    StartBenchmark { rt: bool, minutes: u32 },
    QuitGame,
}

/// Ordered live FPS cap choices: `(label, microsecond interval or None for startup default)`.
pub const FPS_CAP_CHOICES: &[(&str, Option<u64>)] = &[
    ("Startup", None),
    ("Uncapped", Some(0)),
    ("120 fps", Some(8_333)),
    ("90 fps", Some(11_111)),
    ("60 fps", Some(16_667)),
    ("45 fps", Some(22_222)),
    ("40 fps", Some(25_000)),
    ("30 fps", Some(33_333)),
];

const HUD_MODE_NAMES: &[(&str, u8)] = &[
    ("Off", 0),
    ("FPS Pill", 4),
    ("Compact", 2),
    ("Full", 1),
];

const HUD_CORNER_NAMES: &[(&str, u8)] = &[
    ("Top-Left", 0),
    ("Top-Right", 1),
    ("Bottom-Left", 2),
    ("Bottom-Right", 3),
];

pub struct QamState {
    pub tab: QamTab,
    selected_per_tab: [usize; 6],
    /// Sub-level: viewing one Mod Bridge manifest's controls inside `Mods`.
    pub active_bridge_mod: Option<String>,
    pub bridge_selected: usize,
    pub menu: Menu,
    menu_file: Option<PathBuf>,
    pub ipc: Option<OverlayIpc>,
    pub host: HostState,
    pub bridge_mods: Vec<ModBridgeManifest>,
    pub hud_mode: u8,
    pub hud_corner: u8,
    pub hud_scale_steps: i32,
    pub fps_cap_idx: usize,
    pub fsr_sharpness_tenth: u8,
    pub bench_rt: bool,
    pub bench_minutes: u32,
    pub toast: Option<(String, bool, Instant)>,
    mod_profile_idx: usize,
    last_tile_col: usize,
}

/// Number of 3x2 Pindu Lobby Quick Tiles at the top of `Quick` in Console mode.
pub const CONSOLE_QUICK_TILES: usize = 6;

impl QamState {
    pub fn load(
        defs_path: &std::path::Path,
        conf_path: Option<PathBuf>,
        state_dir: &std::path::Path,
        overlay_dir: Option<PathBuf>,
        hud_mode: u8,
        hud_corner: u8,
        hud_scale_steps: i32,
    ) -> Self {
        let menu = Menu::load(
            defs_path,
            conf_path.as_deref().unwrap_or_else(|| std::path::Path::new("")),
            state_dir,
        );
        let mut ipc = overlay_dir.clone().map(OverlayIpc::new);
        let host = ipc
            .as_mut()
            .map(|i| i.poll_host_state().clone())
            .unwrap_or_default();
        let bridge_mods = overlay_dir
            .as_deref()
            .map(load_bridge_manifests)
            .unwrap_or_default();

        let fps_cap_idx = match live_frame_interval() {
            None => 0,
            Some(d) => FPS_CAP_CHOICES
                .iter()
                .position(|(_, us)| *us == Some(d.as_micros() as u64))
                .unwrap_or(0),
        };
        let initial_sharpness = live_fsr_sharpness().unwrap_or_else(|| {
            std::env::var("VICTORY_FSR_SHARPNESS")
                .ok()
                .and_then(|v| v.trim().parse::<f32>().ok())
                .filter(|v| v.is_finite())
                .unwrap_or(0.0)
                .clamp(0.0, 1.0)
        });
        let fsr_sharpness_tenth = (initial_sharpness * 10.0).round().clamp(0.0, 10.0) as u8;
        let mod_profile_idx = host
            .mods
            .profiles
            .iter()
            .position(|p| p == &host.mods.active_profile)
            .unwrap_or(0);

        Self {
            tab: QamTab::Quick,
            selected_per_tab: [0; 6],
            active_bridge_mod: None,
            bridge_selected: 0,
            menu,
            menu_file: conf_path,
            ipc,
            host,
            bridge_mods,
            hud_mode,
            hud_corner,
            hud_scale_steps,
            fps_cap_idx,
            fsr_sharpness_tenth,
            bench_rt: true,
            bench_minutes: 6,
            toast: None,
            mod_profile_idx,
            last_tile_col: 0,
        }
    }

    /// True when the Pindu-style 3x2 tile grid is shown at the top of the `Quick` tab.
    pub fn console_quick_tiles_active(&self) -> bool {
        overlay_style() == OverlayStyle::Console
            && self.active_bridge_mod.is_none()
            && self.tab == QamTab::Quick
    }

    /// Refreshes host IPC state, Mod Bridge manifests, and incoming responses.
    pub fn refresh_ipc(&mut self, telemetry: Option<&GameTelemetry>) -> bool {
        let mut dirty = false;
        if let Some((_, _, at)) = self.toast
            && at.elapsed() > Duration::from_secs(4)
        {
            self.toast = None;
            dirty = true;
        }
        let Some(ipc) = self.ipc.as_mut() else {
            return dirty;
        };
        let prev = self.host.clone();
        let next = ipc.poll_host_state().clone();
        if next != prev {
            self.host = next;
            if let Some(idx) = self
                .host
                .mods
                .profiles
                .iter()
                .position(|p| p == &self.host.mods.active_profile)
            {
                self.mod_profile_idx = idx;
            }
            dirty = true;
        }
        let fresh_mods = load_bridge_manifests(ipc.dir());
        if fresh_mods != self.bridge_mods {
            self.bridge_mods = fresh_mods;
            dirty = true;
        }
        for resp in ipc.poll_responses() {
            self.toast = Some((resp.message, resp.ok, Instant::now()));
            dirty = true;
        }
        if let Some(t) = telemetry {
            let _ = ipc.write_game_state(t, &runtime_mods());
        }
        dirty
    }

    pub fn fps_cap_label(&self) -> &'static str {
        FPS_CAP_CHOICES
            .get(self.fps_cap_idx)
            .map_or("Startup", |(l, _)| *l)
    }

    pub fn fsr_sharpness_value(&self) -> f32 {
        f32::from(self.fsr_sharpness_tenth) / 10.0
    }

    pub fn current_selected(&self) -> usize {
        if self.active_bridge_mod.is_some() {
            self.bridge_selected
        } else {
            self.selected_per_tab[self.tab as usize]
        }
    }

    fn set_current_selected(&mut self, idx: usize) {
        if self.active_bridge_mod.is_some() {
            self.bridge_selected = idx;
        } else {
            self.selected_per_tab[self.tab as usize] = idx;
        }
    }

    pub fn rows(&self) -> Vec<QamRow> {
        if let Some(mod_id) = &self.active_bridge_mod {
            return self.rows_for_bridge_mod(mod_id);
        }
        match self.tab {
            QamTab::Quick => self.rows_quick(),
            QamTab::Settings => self.rows_settings(),
            QamTab::Mods => self.rows_mods(),
            QamTab::Audio => self.rows_audio(),
            QamTab::Saves => self.rows_saves(),
            QamTab::Controls => self.rows_controls(),
        }
    }

    pub fn selectable_indices(rows: &[QamRow]) -> Vec<usize> {
        rows.iter()
            .enumerate()
            .filter(|(_, r)| matches!(r.kind, RowKind::Choice | RowKind::Action))
            .map(|(i, _)| i)
            .collect()
    }

    /// Ensures the cursor always points to a valid selectable row index (in `rows`).
    pub fn clamped_row_index(&self, rows: &[QamRow]) -> Option<usize> {
        let sel = Self::selectable_indices(rows);
        if sel.is_empty() {
            return None;
        }
        let pos = self.current_selected().min(sel.len() - 1);
        Some(sel[pos])
    }

    pub fn handle_input(&mut self, input: QamInput) -> (QamCommand, bool) {
        match input {
            QamInput::Toggle => (QamCommand::None, true),
            QamInput::PrevTab if self.active_bridge_mod.is_none() => {
                self.tab = self.tab.prev();
                (QamCommand::Redraw, false)
            }
            QamInput::NextTab if self.active_bridge_mod.is_none() => {
                self.tab = self.tab.next();
                (QamCommand::Redraw, false)
            }
            QamInput::PrevTab | QamInput::NextTab => (QamCommand::None, false),
            QamInput::SelectTab(tab) => {
                let changed = self.active_bridge_mod.take().is_some() || self.tab != tab;
                self.tab = tab;
                (
                    if changed {
                        QamCommand::Redraw
                    } else {
                        QamCommand::None
                    },
                    false,
                )
            }
            QamInput::FocusRow(row_idx) => {
                let rows = self.rows();
                let sel = Self::selectable_indices(&rows);
                if let Some(pos) = sel.iter().position(|&idx| idx == row_idx)
                    && pos != self.current_selected()
                {
                    self.set_current_selected(pos);
                    return (QamCommand::Redraw, false);
                }
                (QamCommand::None, false)
            }
            QamInput::ClickRow { row_idx, secondary } => {
                let rows = self.rows();
                let sel = Self::selectable_indices(&rows);
                let Some(pos) = sel.iter().position(|&idx| idx == row_idx) else {
                    return (QamCommand::None, false);
                };
                self.set_current_selected(pos);
                let kind = rows[row_idx].kind.clone();
                let cmd = match (kind, secondary) {
                    (RowKind::Action, false) => self.apply_selected(1, true),
                    (RowKind::Action, true) => self.apply_selected(-1, false),
                    (RowKind::Choice, false) => self.apply_selected(1, false),
                    (RowKind::Choice, true) => self.apply_selected(-1, false),
                    _ => QamCommand::None,
                };
                (cmd, false)
            }
            QamInput::Back => {
                if self.active_bridge_mod.take().is_some() {
                    self.bridge_selected = 0;
                    (QamCommand::Redraw, false)
                } else {
                    (QamCommand::None, true)
                }
            }
            QamInput::Up | QamInput::Down => {
                let rows = self.rows();
                let count = Self::selectable_indices(&rows).len();
                if count > 0 {
                    let cur = self.current_selected().min(count - 1);
                    let next = if self.console_quick_tiles_active() && count >= CONSOLE_QUICK_TILES {
                        if input == QamInput::Up {
                            if cur < 3 {
                                count - 1
                            } else if cur < CONSOLE_QUICK_TILES {
                                self.last_tile_col = cur % 3;
                                cur - 3
                            } else if cur == CONSOLE_QUICK_TILES {
                                3 + self.last_tile_col.min(2)
                            } else {
                                cur - 1
                            }
                        } else if cur < 3 {
                            self.last_tile_col = cur % 3;
                            cur + 3
                        } else if cur < CONSOLE_QUICK_TILES {
                            self.last_tile_col = cur % 3;
                            if CONSOLE_QUICK_TILES < count {
                                CONSOLE_QUICK_TILES
                            } else {
                                cur % 3
                            }
                        } else {
                            (cur + 1) % count
                        }
                    } else if input == QamInput::Up {
                        if cur == 0 { count - 1 } else { cur - 1 }
                    } else {
                        (cur + 1) % count
                    };
                    self.set_current_selected(next);
                }
                (QamCommand::Redraw, false)
            }
            QamInput::Left => {
                if self.console_quick_tiles_active() {
                    let cur = self.current_selected();
                    if cur < CONSOLE_QUICK_TILES {
                        if cur % 3 > 0 {
                            let next = cur - 1;
                            self.last_tile_col = next % 3;
                            self.set_current_selected(next);
                            return (QamCommand::Redraw, false);
                        }
                        return (QamCommand::None, false);
                    }
                }
                (self.apply_selected(-1, false), false)
            }
            QamInput::Right => {
                if self.console_quick_tiles_active() {
                    let cur = self.current_selected();
                    if cur < CONSOLE_QUICK_TILES {
                        if cur % 3 < 2 {
                            let next = cur + 1;
                            self.last_tile_col = next % 3;
                            self.set_current_selected(next);
                            return (QamCommand::Redraw, false);
                        }
                        return (QamCommand::None, false);
                    }
                }
                (self.apply_selected(1, false), false)
            }
            QamInput::Activate => (self.apply_selected(1, true), false),
        }
    }

    fn apply_selected(&mut self, delta: i32, activate: bool) -> QamCommand {
        let rows = self.rows();
        let Some(row_idx) = self.clamped_row_index(&rows) else {
            return QamCommand::None;
        };
        let action = rows[row_idx].action.clone();
        match action {
            RowAction::None => QamCommand::None,
            RowAction::OverlayStyle => {
                let next = overlay_style().toggle();
                set_overlay_style(next);
                self.sync_menu_value("VICTORY_OVERLAY_STYLE", next.config_value());
                // Reset Quick focus cleanly when switching between list and 3x2 tile layout.
                self.selected_per_tab[QamTab::Quick as usize] = 0;
                self.set_toast(format!("Overlay style: {} mode", next.label()), true);
                QamCommand::SetOverlayStyle(next)
            }
            RowAction::OpenAudioTab if activate => {
                self.tab = QamTab::Audio;
                QamCommand::Redraw
            }
            RowAction::HudMode => {
                let cur = HUD_MODE_NAMES
                    .iter()
                    .position(|(_, m)| *m == self.hud_mode)
                    .unwrap_or(0);
                let next = wrap_step(cur, HUD_MODE_NAMES.len(), delta);
                self.hud_mode = HUD_MODE_NAMES[next].1;
                QamCommand::SetHudMode(self.hud_mode)
            }
            RowAction::HudCorner => {
                let cur = HUD_CORNER_NAMES
                    .iter()
                    .position(|(_, c)| *c == self.hud_corner)
                    .unwrap_or(0);
                let next = wrap_step(cur, HUD_CORNER_NAMES.len(), delta);
                self.hud_corner = HUD_CORNER_NAMES[next].1;
                QamCommand::SetHudCorner(self.hud_corner)
            }
            RowAction::HudScale => {
                if activate {
                    self.hud_scale_steps = 0;
                    QamCommand::ResetHudScale
                } else {
                    self.hud_scale_steps = (self.hud_scale_steps + delta).clamp(-6, 12);
                    QamCommand::StepHudScale(delta)
                }
            }
            RowAction::HudResetStats if activate => {
                self.set_toast("Reset rolling FPS lows & hitches", true);
                QamCommand::ResetHudStats
            }
            RowAction::LiveFpsCap => {
                self.fps_cap_idx = wrap_step(self.fps_cap_idx, FPS_CAP_CHOICES.len(), delta);
                set_live_frame_interval_us(FPS_CAP_CHOICES[self.fps_cap_idx].1);
                self.set_toast(format!("Live FPS cap: {}", self.fps_cap_label()), true);
                QamCommand::Redraw
            }
            RowAction::LiveFsrSharpness => {
                let next = if activate {
                    // On a Quick Tile tap (A/Enter), cycle smoothly through 0.0..=1.0 in 0.2 steps.
                    if self.fsr_sharpness_tenth >= 10 {
                        0
                    } else {
                        (self.fsr_sharpness_tenth + 2).min(10)
                    }
                } else {
                    (i32::from(self.fsr_sharpness_tenth) + delta).clamp(0, 10) as u8
                };
                self.fsr_sharpness_tenth = next;
                let v = self.fsr_sharpness_value();
                set_live_fsr_sharpness(Some(v));
                self.set_toast(format!("Live FSR RCAS sharpness: {v:.1}"), true);
                QamCommand::Redraw
            }
            RowAction::MangoAppToggle => {
                if !self.host.mangoapp.available {
                    self.set_toast("MangoApp not active in this session", false);
                    return QamCommand::Redraw;
                }
                let next = !self.host.mangoapp.enabled;
                self.host.mangoapp.enabled = next;
                self.send_ipc("mangohud_toggle", vec![("enabled".into(), JsonValue::Bool(next))]);
                QamCommand::Redraw
            }
            RowAction::BenchMode => {
                self.bench_rt = !self.bench_rt;
                QamCommand::Redraw
            }
            RowAction::BenchStart => {
                if activate {
                    QamCommand::StartBenchmark {
                        rt: self.bench_rt,
                        minutes: self.bench_minutes,
                    }
                } else {
                    const MINS: [u32; 4] = [2, 6, 10, 20];
                    let cur = MINS.iter().position(|&m| m == self.bench_minutes).unwrap_or(1);
                    self.bench_minutes = MINS[wrap_step(cur, MINS.len(), delta)];
                    QamCommand::Redraw
                }
            }
            RowAction::SaveAndRestart if activate => QamCommand::SaveAndRestart,
            RowAction::QuitGame if activate => QamCommand::QuitGame,
            RowAction::MenuSetting(idx) => {
                self.menu.selected = idx;
                self.menu.change(delta);
                let name = self.menu.settings.get(idx).map(|s| s.name.clone());
                if let Some(path) = &self.menu_file {
                    let _ = self.menu.save(path);
                }
                if name.as_deref() == Some("VICTORY_FSR_SHARPNESS") {
                    let eff = self.menu.effective(idx).0;
                    if let Ok(v) = eff.parse::<f32>() {
                        set_live_fsr_sharpness(Some(v));
                        self.fsr_sharpness_tenth = (v.clamp(0.0, 1.0) * 10.0).round() as u8;
                    }
                } else if name.as_deref() == Some("VICTORY_OVERLAY_STYLE") {
                    let style = parse_overlay_style(Some(self.menu.effective(idx).0));
                    set_overlay_style(style);
                    self.selected_per_tab[QamTab::Quick as usize] = 0;
                    return QamCommand::SetOverlayStyle(style);
                }
                QamCommand::Redraw
            }
            RowAction::OpenBridgeMod(mod_id) if activate => {
                self.active_bridge_mod = Some(mod_id);
                self.bridge_selected = 0;
                QamCommand::Redraw
            }
            RowAction::BridgeControl {
                mod_id,
                control_idx,
            } => {
                self.apply_bridge_control(&mod_id, control_idx, delta, activate);
                QamCommand::Redraw
            }
            RowAction::ModProfileCycle => {
                if self.host.mods.profiles.is_empty() {
                    self.set_toast("No saved Mod Profiles yet (create in XmemLauncher)", false);
                    return QamCommand::Redraw;
                }
                if activate {
                    let name = self.host.mods.profiles[self.mod_profile_idx].clone();
                    self.send_ipc("mod_profile_apply", vec![("name".into(), JsonValue::String(name))]);
                } else {
                    self.mod_profile_idx =
                        wrap_step(self.mod_profile_idx, self.host.mods.profiles.len(), delta);
                }
                QamCommand::Redraw
            }
            RowAction::ModConfigCycle(idx) => {
                if let Some(cfg) = self.host.mods.configs.get_mut(idx)
                    && !cfg.choices.is_empty()
                {
                    let cur = cfg
                        .choices
                        .iter()
                        .position(|c| c.eq_ignore_ascii_case(&cfg.value))
                        .unwrap_or(0);
                    let next = wrap_step(cur, cfg.choices.len(), delta);
                    let new_val = cfg.choices[next].clone();
                    cfg.value = new_val.clone();
                    let rel_path = cfg.rel_path.clone();
                    let section = cfg.section.clone();
                    let key = cfg.key.clone();
                    self.send_ipc(
                        "mod_config_set",
                        vec![
                            ("rel_path".into(), JsonValue::String(rel_path)),
                            ("section".into(), JsonValue::String(section)),
                            ("key".into(), JsonValue::String(key)),
                            ("value".into(), JsonValue::String(new_val)),
                        ],
                    );
                }
                QamCommand::Redraw
            }
            RowAction::ViseReload if activate => {
                self.send_ipc("vise_reload", Vec::new());
                QamCommand::Redraw
            }
            RowAction::AudioSinkCycle => {
                if self.host.audio.sinks.is_empty() {
                    return QamCommand::Redraw;
                }
                let cur = self
                    .host
                    .audio
                    .sinks
                    .iter()
                    .position(|(id, _)| id == &self.host.audio.active_sink)
                    .unwrap_or(0);
                let next = wrap_step(cur, self.host.audio.sinks.len(), delta);
                let sink = self.host.audio.sinks[next].0.clone();
                self.host.audio.active_sink = sink.clone();
                self.send_ipc("audio_set_sink", vec![("sink".into(), JsonValue::String(sink))]);
                QamCommand::Redraw
            }
            RowAction::AudioVolume => {
                let next = (i32::from(self.host.audio.volume_pct) + delta * 5).clamp(0, 120) as u8;
                self.host.audio.volume_pct = next;
                self.send_ipc(
                    "audio_set_volume",
                    vec![("volume_pct".into(), JsonValue::Number(f64::from(next)))],
                );
                QamCommand::Redraw
            }
            RowAction::AudioMute => {
                let next = !self.host.audio.muted;
                self.host.audio.muted = next;
                self.send_ipc("audio_set_mute", vec![("muted".into(), JsonValue::Bool(next))]);
                QamCommand::Redraw
            }
            RowAction::MediaPlayPause if activate => {
                self.send_ipc("media_control", vec![("action".into(), JsonValue::String("play-pause".into()))]);
                QamCommand::Redraw
            }
            RowAction::MediaPrev if activate => {
                self.send_ipc("media_control", vec![("action".into(), JsonValue::String("previous".into()))]);
                QamCommand::Redraw
            }
            RowAction::MediaNext if activate => {
                self.send_ipc("media_control", vec![("action".into(), JsonValue::String("next".into()))]);
                QamCommand::Redraw
            }
            RowAction::QuickSaveBackup if activate => {
                self.send_ipc(
                    "quick_backup",
                    vec![("reason".into(), JsonValue::String("qam-quick-backup".into()))],
                );
                QamCommand::Redraw
            }
            RowAction::TakeScreenshot if activate => {
                self.send_ipc("screenshot", Vec::new());
                QamCommand::Redraw
            }
            RowAction::ReloadKeybinds if activate => {
                self.set_toast("native-keys.txt hot-reloads automatically every 1s", true);
                QamCommand::Redraw
            }
            _ => QamCommand::None,
        }
    }

    fn apply_bridge_control(&mut self, mod_id: &str, control_idx: usize, delta: i32, activate: bool) {
        let Some(manifest) = self.bridge_mods.iter_mut().find(|m| m.id == mod_id) else {
            return;
        };
        let Some(ctrl) = manifest.controls.get_mut(control_idx) else {
            return;
        };
        let payload = match &mut ctrl.kind {
            ModControlKind::Toggle(val) => {
                *val = !*val;
                JsonValue::Bool(*val)
            }
            ModControlKind::Choice { value, choices } if !choices.is_empty() => {
                let cur = choices.iter().position(|c| c == value).unwrap_or(0);
                let next = wrap_step(cur, choices.len(), delta);
                *value = choices[next].clone();
                JsonValue::String(value.clone())
            }
            ModControlKind::Slider {
                value,
                min,
                max,
                step,
            } => {
                *value = (*value + f64::from(delta) * *step).clamp(*min, *max);
                JsonValue::Number((*value * 1000.0).round() / 1000.0)
            }
            ModControlKind::Action if activate => JsonValue::Bool(true),
            _ => return,
        };
        let control_id = ctrl.id.clone();
        let label = ctrl.label.clone();
        if let Some(ipc) = &self.ipc {
            match dispatch_bridge_command(ipc.dir(), mod_id, &control_id, payload) {
                Ok(_) => self.set_toast(format!("Sent {label} to {mod_id}"), true),
                Err(e) => self.set_toast(format!("Bridge error: {e}"), false),
            }
        }
    }

    fn send_ipc(&mut self, kind: &str, extra: Vec<(String, JsonValue)>) {
        if let Some(ipc) = &self.ipc {
            if !self.host.daemon_alive {
                self.set_toast("Host overlay helper not running", false);
                return;
            }
            match ipc.send_request(kind, extra) {
                Ok(_) => self.set_toast(format!("Requested {kind}..."), true),
                Err(e) => self.set_toast(format!("IPC write failed: {e}"), false),
            }
        } else {
            self.set_toast("VICTORY_OVERLAY_DIR unset (host IPC unavailable)", false);
        }
    }

    fn sync_menu_value(&mut self, setting_name: &str, value: &str) {
        if let Some(idx) = self
            .menu
            .settings
            .iter()
            .position(|s| s.name == setting_name)
        {
            self.menu.selected = idx;
            for _ in 0..8 {
                if self.menu.effective(idx).0.eq_ignore_ascii_case(value) {
                    break;
                }
                self.menu.change(1);
            }
            if let Some(path) = &self.menu_file {
                let _ = self.menu.save(path);
            }
        }
    }

    fn set_toast(&mut self, msg: impl Into<String>, ok: bool) {
        self.toast = Some((msg.into(), ok, Instant::now()));
    }

    fn rows_quick(&self) -> Vec<QamRow> {
        let hud_name = HUD_MODE_NAMES
            .iter()
            .find(|(_, m)| *m == self.hud_mode)
            .map_or("Full", |(n, _)| *n);
        let corner_name = HUD_CORNER_NAMES
            .iter()
            .find(|(_, c)| *c == self.hud_corner)
            .map_or("Top-Left", |(n, _)| *n);
        let scale_text = if self.hud_scale_steps == 0 {
            "Default".to_owned()
        } else {
            format!("{:+} px", self.hud_scale_steps)
        };
        let mango_text = if !self.host.mangoapp.available {
            "Unavailable"
        } else if self.host.mangoapp.enabled {
            "On (Preset 2)"
        } else {
            "Off"
        };
        let style = overlay_style();
        let style_help = "Switch all overlays (QAM, F1 menu, F3 HUD) live between PC monospace and Console (Pindu) glass style.";
        if style == OverlayStyle::Console {
            let sink_short = self
                .host
                .audio
                .sinks
                .iter()
                .find(|(id, _)| id == &self.host.audio.active_sink)
                .map(|(_, label)| label.as_str())
                .unwrap_or(if self.host.audio.available {
                    "Default"
                } else {
                    "Offline"
                });
            return vec![
                // 3x2 Pindu Lobby Quick Tiles (indices 0..6)
                choice(
                    "F3 HUD",
                    hud_name,
                    RowBadge::Live,
                    "Press A / Enter to cycle the F3 diagnostics HUD (Off / FPS / Compact / Full).",
                    RowAction::HudMode,
                ),
                choice(
                    "FPS Cap",
                    self.fps_cap_label(),
                    RowBadge::Live,
                    "Press A / Enter to cycle the live frame-rate cap without restarting.",
                    RowAction::LiveFpsCap,
                ),
                choice(
                    "Overlay Style",
                    style.label(),
                    RowBadge::Live,
                    style_help,
                    RowAction::OverlayStyle,
                ),
                choice(
                    "Sharpness",
                    &format!("{:.1}", self.fsr_sharpness_value()),
                    RowBadge::Live,
                    "Press A / Enter to adjust FidelityFX RCAS sharpening live (0.0 = off).",
                    RowAction::LiveFsrSharpness,
                ),
                action(
                    "Sound Output",
                    sink_short,
                    RowBadge::Live,
                    "Jump to PipeWire output device, master volume, and Spotify controls.",
                    RowAction::OpenAudioTab,
                ),
                action(
                    "Quick Save",
                    "Snapshot",
                    RowBadge::Live,
                    "Create an atomic timestamped save backup immediately without pausing.",
                    RowAction::QuickSaveBackup,
                ),
                // Boxed-list rows underneath the 3x2 tile grid
                header("Display & HUD"),
                choice(
                    "HUD Corner",
                    corner_name,
                    RowBadge::Live,
                    "Move the F3 HUD to any screen corner immediately.",
                    RowAction::HudCorner,
                ),
                choice(
                    "HUD Scale",
                    &scale_text,
                    RowBadge::Live,
                    "Left/Right: step HUD font size; A/Enter: reset to default scale.",
                    RowAction::HudScale,
                ),
                action(
                    "Reset Lows & Hitches",
                    "Clear window",
                    RowBadge::Live,
                    "Clears rolling 1%/0.1% FPS lows, hitch counters, and worst-frame peak.",
                    RowAction::HudResetStats,
                ),
                choice(
                    "MangoApp Overlay",
                    mango_text,
                    RowBadge::Live,
                    "Rewrites MANGOHUD_CONFIGFILE in place inside gamescope --mangoapp sessions.",
                    RowAction::MangoAppToggle,
                ),
                header("Session"),
                choice(
                    "Benchmark Mode",
                    if self.bench_rt { "Ray Tracing ON" } else { "Ray Tracing OFF" },
                    RowBadge::Restart,
                    "Choose whether the automated benchmark runs with hardware ray tracing enabled.",
                    RowAction::BenchMode,
                ),
                action(
                    "Start Benchmark",
                    &format!("{} min", self.bench_minutes),
                    RowBadge::Restart,
                    "Left/Right: duration; A/Enter: saves run.conf and restarts into benchmark mode.",
                    RowAction::BenchStart,
                ),
                action(
                    "Save & Restart Game",
                    "Apply config",
                    RowBadge::Restart,
                    "Saves run.conf and asks run.sh to relaunch with updated startup switches.",
                    RowAction::SaveAndRestart,
                ),
                action(
                    "Quit Game",
                    "Clean exit",
                    RowBadge::None,
                    "Closes victory.exe cleanly (run.conf edits are already saved).",
                    RowAction::QuitGame,
                ),
            ];
        }
        vec![
            header("Diagnostics HUD"),
            choice(
                "Overlay Style",
                style.label(),
                RowBadge::Live,
                style_help,
                RowAction::OverlayStyle,
            ),
            choice(
                "F3 HUD Mode",
                hud_name,
                RowBadge::Live,
                "Switch the F3 telemetry overlay immediately (Off / FPS Pill / Compact / Full).",
                RowAction::HudMode,
            ),
            choice(
                "HUD Corner",
                corner_name,
                RowBadge::Live,
                "Move the F3 HUD to any screen corner immediately.",
                RowAction::HudCorner,
            ),
            choice(
                "HUD Scale",
                &scale_text,
                RowBadge::Live,
                "Left/Right: step HUD font size; A/Enter: reset to default scale.",
                RowAction::HudScale,
            ),
            action(
                "Reset Lows & Hitches",
                "Clear window",
                RowBadge::Live,
                "Clears rolling 1%/0.1% FPS lows, hitch counters, and worst-frame peak.",
                RowAction::HudResetStats,
            ),
            header("Live Performance"),
            choice(
                "Frame Rate Cap",
                self.fps_cap_label(),
                RowBadge::Live,
                "Paces victory-gpu frame clock live. Can cap downward from the launch-time ceiling without restart.",
                RowAction::LiveFpsCap,
            ),
            choice(
                "FSR RCAS Sharpening",
                &format!("{:.1}", self.fsr_sharpness_value()),
                RowBadge::Live,
                "Adjusts FidelityFX RCAS sharpening live on the next upscaling dispatch (0.0 = off).",
                RowAction::LiveFsrSharpness,
            ),
            choice(
                "MangoApp Overlay",
                mango_text,
                RowBadge::Live,
                "Rewrites MANGOHUD_CONFIGFILE in place inside gamescope --mangoapp sessions.",
                RowAction::MangoAppToggle,
            ),
            header("Session Actions"),
            choice(
                "Benchmark Mode",
                if self.bench_rt { "Ray Tracing ON" } else { "Ray Tracing OFF" },
                RowBadge::Restart,
                "Choose whether the automated benchmark runs with hardware ray tracing enabled.",
                RowAction::BenchMode,
            ),
            action(
                "Start Benchmark",
                &format!("{} min", self.bench_minutes),
                RowBadge::Restart,
                "Left/Right: duration; A/Enter: saves run.conf and restarts into benchmark mode.",
                RowAction::BenchStart,
            ),
            action(
                "Save & Restart Game",
                "Apply config",
                RowBadge::Restart,
                "Saves run.conf and asks run.sh to relaunch with updated startup switches.",
                RowAction::SaveAndRestart,
            ),
            action(
                "Quit Game",
                "Clean exit",
                RowBadge::None,
                "Closes victory.exe cleanly (run.conf edits are already saved).",
                RowAction::QuitGame,
            ),
        ]
    }

    fn rows_settings(&self) -> Vec<QamRow> {
        let mut out = Vec::new();
        let mut last_group = "";
        for (i, s) in self.menu.settings.iter().enumerate() {
            if !s.group.is_empty() && s.group != last_group {
                out.push(header(&s.group));
                last_group = &s.group;
            }
            let (val, is_default) = self.menu.effective(i);
            let value = if self.menu.attention_for(i).is_some() {
                "! Attention".to_owned()
            } else if val.is_empty() {
                "Not set".to_owned()
            } else if is_default {
                format!("{val} (def)")
            } else {
                val.to_owned()
            };
            let badge = if self.menu.attention_for(i).is_some() {
                RowBadge::Warn
            } else if matches!(
                s.name.as_str(),
                "VICTORY_PANEL" | "VICTORY_FSR_SHARPNESS" | "VICTORY_OVERLAY_STYLE"
            ) {
                RowBadge::Live
            } else {
                RowBadge::Restart
            };
            let help = self
                .menu
                .attention_for(i)
                .unwrap_or(s.help.as_str())
                .to_owned();
            out.push(QamRow {
                kind: RowKind::Choice,
                label: s.label.clone(),
                value,
                badge,
                help,
                action: RowAction::MenuSetting(i),
            });
        }
        out
    }

    fn rows_mods(&self) -> Vec<QamRow> {
        let mut out = Vec::new();
        let loaded = runtime_mods();

        // 1. Hotkey conflicts first if any exist!
        let mut hotkey_pairs = self.host.mods.catalog_hotkeys.clone();
        for m in &self.bridge_mods {
            if !m.hotkey.is_empty() {
                hotkey_pairs.push((m.name.clone(), m.hotkey.clone()));
            }
        }
        let conflicts = detect_hotkey_conflicts(&hotkey_pairs);
        if !conflicts.is_empty() {
            out.push(header("Hotkey Conflicts"));
            for c in conflicts {
                out.push(info(
                    &format!("Collision: {}", c.hotkey),
                    &c.mods.join(" vs "),
                    RowBadge::Warn,
                    "Two active mods share the same hotkey. Rebind one in its config file below.",
                ));
            }
        }

        // 2. Open Mod Bridge panels (zero-maintenance native mod UIs!)
        out.push(header("Mod Bridge Panels"));
        if self.bridge_mods.is_empty() {
            out.push(info(
                "No Bridge Mods Registered",
                "local/overlay/mods/*.json",
                RowBadge::Bridge,
                "Mods supporting VIctory Overlay Bridge v1 appear here automatically with native QAM controls.",
            ));
        } else {
            for m in &self.bridge_mods {
                let detail = if m.version.is_empty() {
                    format!("{} controls ->", m.controls.len())
                } else {
                    format!("v{} · {} ->", m.version, m.controls.len())
                };
                out.push(action(
                    &m.name,
                    &detail,
                    RowBadge::Bridge,
                    "A/Enter: open this mod's live QAM controls.",
                    RowAction::OpenBridgeMod(m.id.clone()),
                ));
            }
        }

        // 3. Mod Profiles & VISE actions
        out.push(header("Profiles & Framework"));
        let prof_val = self
            .host
            .mods
            .profiles
            .get(self.mod_profile_idx)
            .cloned()
            .unwrap_or_else(|| {
                if self.host.mods.active_profile.is_empty() {
                    "Current".into()
                } else {
                    self.host.mods.active_profile.clone()
                }
            });
        out.push(choice(
            "Mod Profile",
            &prof_val,
            RowBadge::Restart,
            "Left/Right: pick a saved Mod Profile; A/Enter: stage it, then Save & Restart.",
            RowAction::ModProfileCycle,
        ));
        out.push(action(
            "Reload VISE Scripts",
            "Trigger",
            RowBadge::Live,
            "Triggers a script reload for installed VISE Luau plugins.",
            RowAction::ViseReload,
        ));

        // 4. Live Editable Mod Configs (.ini/.toml/.json discovered by host IPC)
        if !self.host.mods.configs.is_empty() {
            out.push(header("Mod Configs (Live Edit)"));
            for (idx, cfg) in self.host.mods.configs.iter().enumerate() {
                out.push(choice(
                    &format!("{}: {}", cfg.mod_name, cfg.label),
                    &cfg.value,
                    RowBadge::Live,
                    &format!("Updates {} ({}) safely without losing comments.", cfg.rel_path, cfg.key),
                    RowAction::ModConfigCycle(idx),
                ));
            }
        }

        // 5. Runtime Loaded Mod Census
        out.push(header("Loaded Runtime Modules"));
        if loaded.is_empty() {
            out.push(info(
                "Runtime Mods",
                "None loaded",
                RowBadge::None,
                "Install mods in XmemLauncher -> Mods or drop .dll/.asi files in local/mods/.",
            ));
        } else {
            for m in &loaded {
                let badge = match m.state {
                    RuntimeModState::Failed(_) => RowBadge::Warn,
                    RuntimeModState::ViseCore => RowBadge::Live,
                    _ => RowBadge::None,
                };
                out.push(info(&m.name, m.state.label(), badge, &m.detail));
            }
        }

        out
    }

    fn rows_for_bridge_mod(&self, mod_id: &str) -> Vec<QamRow> {
        let Some(m) = self.bridge_mods.iter().find(|m| m.id == mod_id) else {
            return vec![info(
                "Mod Unavailable",
                mod_id,
                RowBadge::Warn,
                "Press B / Esc to return to Mods Hub.",
            )];
        };
        let mut out = vec![header(&format!("{} (Bridge v1)", m.name))];
        for (idx, c) in m.controls.iter().enumerate() {
            match &c.kind {
                ModControlKind::Toggle(v) => out.push(choice(
                    &c.label,
                    if *v { "On" } else { "Off" },
                    RowBadge::Bridge,
                    "Left/Right or A/Enter to toggle.",
                    RowAction::BridgeControl {
                        mod_id: m.id.clone(),
                        control_idx: idx,
                    },
                )),
                ModControlKind::Choice { value, .. } => out.push(choice(
                    &c.label,
                    value,
                    RowBadge::Bridge,
                    "Left/Right or A/Enter to cycle options.",
                    RowAction::BridgeControl {
                        mod_id: m.id.clone(),
                        control_idx: idx,
                    },
                )),
                ModControlKind::Slider { value, .. } => out.push(choice(
                    &c.label,
                    &format!("{value:.2}"),
                    RowBadge::Bridge,
                    "Left/Right to adjust value.",
                    RowAction::BridgeControl {
                        mod_id: m.id.clone(),
                        control_idx: idx,
                    },
                )),
                ModControlKind::Action => out.push(action(
                    &c.label,
                    "Run",
                    RowBadge::Bridge,
                    "A/Enter to trigger mod action.",
                    RowAction::BridgeControl {
                        mod_id: m.id.clone(),
                        control_idx: idx,
                    },
                )),
                ModControlKind::Badge(val) => {
                    out.push(info(&c.label, val, RowBadge::None, "Live mod status."))
                }
            }
        }
        out
    }

    fn rows_audio(&self) -> Vec<QamRow> {
        let sink_label = self
            .host
            .audio
            .sinks
            .iter()
            .find(|(id, _)| id == &self.host.audio.active_sink)
            .map(|(_, label)| label.as_str())
            .unwrap_or(if self.host.audio.available {
                "Default Output"
            } else {
                "Host IPC Offline"
            });
        let track = if !self.host.audio.media_title.is_empty() {
            if self.host.audio.media_artist.is_empty() {
                self.host.audio.media_title.clone()
            } else {
                format!("{} - {}", self.host.audio.media_artist, self.host.audio.media_title)
            }
        } else {
            "Nothing playing".to_owned()
        };
        let status = if self.host.audio.media_status.is_empty() {
            "Stopped"
        } else {
            self.host.audio.media_status.as_str()
        };
        vec![
            header("PipeWire Output"),
            choice(
                "Output Device",
                sink_label,
                RowBadge::Live,
                "Switch default PipeWire / PulseAudio output device immediately.",
                RowAction::AudioSinkCycle,
            ),
            choice(
                "Master Volume",
                &format!("{}%", self.host.audio.volume_pct),
                RowBadge::Live,
                "Left/Right adjusts system output volume in 5% steps.",
                RowAction::AudioVolume,
            ),
            choice(
                "Mute Audio",
                if self.host.audio.muted { "Muted" } else { "Unmuted" },
                RowBadge::Live,
                "Toggle mute on the active PipeWire output sink.",
                RowAction::AudioMute,
            ),
            header("Spotify Radio / MPRIS"),
            info("Now Playing", &track, RowBadge::None, "Live track reported by host playerctl / Spotify bridge."),
            action(
                "Play / Pause",
                status,
                RowBadge::Live,
                "Toggle playback on active MPRIS / Spotify player.",
                RowAction::MediaPlayPause,
            ),
            action(
                "Previous Track",
                "<<",
                RowBadge::Live,
                "Skip to previous track on Spotify / MPRIS.",
                RowAction::MediaPrev,
            ),
            action(
                "Next Track",
                ">>",
                RowBadge::Live,
                "Skip to next track on Spotify / MPRIS.",
                RowAction::MediaNext,
            ),
        ]
    }

    fn rows_saves(&self) -> Vec<QamRow> {
        let profile = if self.host.saves.active_profile.is_empty() {
            "Default"
        } else {
            self.host.saves.active_profile.as_str()
        };
        let last = if self.host.saves.last_backup.is_empty() {
            "None yet"
        } else {
            self.host.saves.last_backup.as_str()
        };
        vec![
            header("Saves & Profiles"),
            info(
                "Active Save Profile",
                profile,
                RowBadge::None,
                "Switch Save Profiles in XmemLauncher -> Saves while the game is closed.",
            ),
            info(
                "Story Slots / Backups",
                &format!("{} slots · {} backups", self.host.saves.slot_count, self.host.saves.backup_count),
                RowBadge::None,
                "Atomic backup count managed by XmemLauncher Saves engine.",
            ),
            info("Last Backup", last, RowBadge::None, "Most recent atomic backup snapshot."),
            action(
                "Quick Save Backup",
                "Snapshot now",
                RowBadge::Live,
                "Creates an atomic timestamped backup in the background without pausing gameplay.",
                RowAction::QuickSaveBackup,
            ),
            header("Captures"),
            action(
                "Capture Screenshot",
                "Host PNG",
                RowBadge::Live,
                "Saves a PNG screenshot via your desktop screenshot tool (or use Steam F12).",
                RowAction::TakeScreenshot,
            ),
        ]
    }

    fn rows_controls(&self) -> Vec<QamRow> {
        let pad = pad_snapshot();
        let steam_mode = if self.host.steam_overlay.mode.is_empty() {
            "Stand-alone (not via Steam)"
        } else {
            self.host.steam_overlay.mode.as_str()
        };
        let kb_text = if self.host.keybinds.file_exists {
            format!("{} overrides (1s hot-reload)", self.host.keybinds.override_count)
        } else {
            "Default bindings".to_owned()
        };
        let mut out = vec![
            header("Device & Overlay Status"),
            info(
                "Controller Slot 0",
                if pad.connected { "Connected (XInput/HID)" } else { "Stand-in KB/M" },
                RowBadge::Live,
                "Real controllers are cleanly suppressed from the title while QAM or F1 is open.",
            ),
            info(
                "Steam Overlay Bridge",
                steam_mode,
                if self.host.steam_overlay.wayland_layer || self.host.steam_overlay.preload_active {
                    RowBadge::Live
                } else {
                    RowBadge::None
                },
                "GE-Proton Wayland layer + Wine-only gameoverlayrenderer.so status.",
            ),
            action(
                "Native Keybinds",
                &kb_text,
                RowBadge::Live,
                "Edit in XmemLauncher -> Keybinds; changes hot-reload every 1 second.",
                RowAction::ReloadKeybinds,
            ),
            header("What Each Button Does"),
            info(
                "Open / Close QAM",
                &format!("{} · Ctrl+2 · LB+RB+View", toggle_key_label()),
                RowBadge::None,
                "Also Guide+A or Steam Deck '...' when exposed.",
            ),
            info("Switch QAM Section", "LB / RB · [ / ]", RowBadge::None, "Cycles all 6 sections without losing row focus."),
            info("Classic Config Menu", "F1", RowBadge::None, "Original run.conf list menu remains available anytime."),
            info("Diagnostics HUD", "F3 · Shift+F3 · F3+Arrows", RowBadge::None, "Toggle, cycle Full/Compact/FPS, move corner, or F3+R reset."),
            info("Steam Overlay", "Shift+Tab · Guide", RowBadge::None, "Supported on X11, Gamescope, and GE-Proton Wine-Wayland."),
            info("Mouse Look Lock", "F2 · `", RowBadge::None, "Toggles raw mouse-look capture under VICTORY_KBM_PC=1."),
        ];
        if !self.host.mods.catalog_hotkeys.is_empty() {
            out.push(header("Installed Mod Hotkeys"));
            for (name, key) in &self.host.mods.catalog_hotkeys {
                out.push(info(name, key, RowBadge::None, "Mod hotkey from catalog."));
            }
        }
        out
    }
}

fn wrap_step(cur: usize, len: usize, delta: i32) -> usize {
    if len == 0 {
        return 0;
    }
    let m = len as i32;
    (((cur as i32 + delta) % m) + m) as usize % len
}

fn header(title: &str) -> QamRow {
    QamRow {
        kind: RowKind::Header,
        label: title.to_owned(),
        value: String::new(),
        badge: RowBadge::None,
        help: String::new(),
        action: RowAction::None,
    }
}

fn info(label: &str, value: &str, badge: RowBadge, help: &str) -> QamRow {
    QamRow {
        kind: RowKind::Info,
        label: label.to_owned(),
        value: value.to_owned(),
        badge,
        help: help.to_owned(),
        action: RowAction::None,
    }
}

fn choice(label: &str, value: &str, badge: RowBadge, help: &str, action: RowAction) -> QamRow {
    QamRow {
        kind: RowKind::Choice,
        label: label.to_owned(),
        value: value.to_owned(),
        badge,
        help: help.to_owned(),
        action,
    }
}

fn action(label: &str, detail: &str, badge: RowBadge, help: &str, action: RowAction) -> QamRow {
    QamRow {
        kind: RowKind::Action,
        label: label.to_owned(),
        value: detail.to_owned(),
        badge,
        help: help.to_owned(),
        action,
    }
}

/// Ensures `menu::is_open()` covers both classic F1 and QAM.
pub fn any_overlay_open() -> bool {
    menu::f1_open() || is_open()
}

/// Kept for clarity when `MenuAction` is referenced by callers.
pub fn _menu_action_unused(_: MenuAction) {}

#[cfg(test)]
mod tests {
    use super::*;

    static TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn pad_decoder_detects_chords_navigation_and_repeat() {
        let mut dec = QamPadDecoder::default();
        let t0 = Instant::now();

        // LB+RB+View opens QAM even when closed.
        let ev = dec.poll(
            PadSnapshot {
                connected: true,
                buttons: PAD_LB | PAD_RB | PAD_VIEW,
                left_x: 0,
                left_y: 0,
            },
            false,
            t0,
        );
        assert_eq!(ev, vec![QamInput::Toggle]);

        // Holding the same chord doesn't re-toggle.
        let ev2 = dec.poll(
            PadSnapshot {
                connected: true,
                buttons: PAD_LB | PAD_RB | PAD_VIEW,
                left_x: 0,
                left_y: 0,
            },
            true,
            t0 + Duration::from_millis(50),
        );
        assert!(ev2.is_empty());

        // Release, then press RB -> NextTab, stick down -> Down + hold-repeat.
        dec.poll(
            PadSnapshot {
                connected: true,
                buttons: 0,
                left_x: 0,
                left_y: 0,
            },
            true,
            t0 + Duration::from_millis(80),
        );
        let ev3 = dec.poll(
            PadSnapshot {
                connected: true,
                buttons: PAD_RB,
                left_x: 0,
                left_y: -80,
            },
            true,
            t0 + Duration::from_millis(100),
        );
        assert_eq!(ev3, vec![QamInput::NextTab, QamInput::Down]);

        let ev_rep = dec.poll(
            PadSnapshot {
                connected: true,
                buttons: 0,
                left_x: 0,
                left_y: -80,
            },
            true,
            t0 + Duration::from_millis(450),
        );
        assert_eq!(ev_rep, vec![QamInput::Down]);
    }

    #[test]
    fn qam_live_controls_tabs_and_bridge_sublevel_work() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        set_overlay_style(OverlayStyle::Pc);
        let tmp = tempfile::tempdir().unwrap();
        let defs = tmp.path().join("run.conf.default");
        std::fs::write(&defs, "# group: Graphics\n# label: FSR\n# choices: quality|balanced\nVICTORY_FSR=\n").unwrap();
        let overlay = tmp.path().join("overlay");
        std::fs::create_dir_all(overlay.join("mods")).unwrap();
        std::fs::write(
            overlay.join("mods/demo.json"),
            r#"{"schema":1,"id":"demo","name":"Demo Mod","version":"1.0","controls":[{"id":"god","kind":"toggle","label":"God Mode","value":false}]}"#,
        )
        .unwrap();

        set_live_frame_interval_us(None);
        set_live_fsr_sharpness(None);

        let mut qam = QamState::load(&defs, None, tmp.path(), Some(overlay.clone()), 1, 0, 0);
        assert_eq!(qam.tab, QamTab::Quick);

        // Move to Live FPS Cap and adjust right -> Uncapped (0 us).
        let rows = qam.rows();
        let sel = QamState::selectable_indices(&rows);
        let fps_pos = sel
            .iter()
            .position(|&idx| rows[idx].action == RowAction::LiveFpsCap)
            .unwrap();
        for _ in 0..fps_pos {
            qam.handle_input(QamInput::Down);
        }
        qam.handle_input(QamInput::Right);
        assert_eq!(live_frame_interval(), Some(Duration::from_micros(0)));

        // Adjust FSR sharpness live -> 0.1.
        qam.handle_input(QamInput::Down);
        qam.handle_input(QamInput::Right);
        assert!((live_fsr_sharpness().unwrap() - 0.1).abs() < 1e-4);

        // Switch to Mods tab (Quick -> Settings -> Mods), open Demo Mod, toggle God Mode, back out.
        qam.handle_input(QamInput::NextTab);
        assert_eq!(qam.tab, QamTab::Settings);
        qam.handle_input(QamInput::NextTab);
        assert_eq!(qam.tab, QamTab::Mods);

        let (_, close) = qam.handle_input(QamInput::Activate);
        assert!(!close);
        assert_eq!(qam.active_bridge_mod.as_deref(), Some("demo"));

        qam.handle_input(QamInput::Activate);
        assert!(overlay.join("mods/demo.cmd.json").is_file());

        // Back exits bridge sub-level first (does NOT close QAM), second Back closes QAM.
        let (_, close1) = qam.handle_input(QamInput::Back);
        assert!(!close1);
        assert!(qam.active_bridge_mod.is_none());
        let (_, close2) = qam.handle_input(QamInput::Back);
        assert!(close2);

        // Clean up global atomics for test isolation.
        set_live_frame_interval_us(None);
        set_live_fsr_sharpness(None);
    }

    #[test]
    fn qam_mouse_select_tab_focus_and_click_row_work() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        set_overlay_style(OverlayStyle::Pc);
        let tmp = tempfile::tempdir().unwrap();
        let defs = tmp.path().join("run.conf.default");
        std::fs::write(&defs, "# group: Graphics\n# label: FSR\n# choices: quality|balanced\nVICTORY_FSR=\n").unwrap();

        let mut qam = QamState::load(&defs, None, tmp.path(), None, 1, 0, 0);
        assert_eq!(parse_toggle_key_label(None), "F11");
        assert_eq!(parse_toggle_key_label(Some("f8")), "F8");
        assert_eq!(parse_toggle_key_label(Some("home")), "Home");

        // Clicking a tab switches directly.
        let (cmd, close) = qam.handle_input(QamInput::SelectTab(QamTab::Audio));
        assert_eq!(cmd, QamCommand::Redraw);
        assert!(!close);
        assert_eq!(qam.tab, QamTab::Audio);

        // Switch back to Quick, hover-focus HUD Mode, click primary (+1) and secondary (-1).
        qam.handle_input(QamInput::SelectTab(QamTab::Quick));
        let rows = qam.rows();
        let hud_row = rows
            .iter()
            .position(|r| r.action == RowAction::HudMode)
            .unwrap();
        let corner_row = rows
            .iter()
            .position(|r| r.action == RowAction::HudCorner)
            .unwrap();

        let (fcmd, _) = qam.handle_input(QamInput::FocusRow(corner_row));
        assert_eq!(fcmd, QamCommand::Redraw);
        assert_eq!(qam.clamped_row_index(&rows), Some(corner_row));

        let (click_fwd, _) = qam.handle_input(QamInput::ClickRow {
            row_idx: hud_row,
            secondary: false,
        });
        assert_eq!(click_fwd, QamCommand::SetHudMode(qam.hud_mode));
        let after_fwd = qam.hud_mode;
        assert_ne!(after_fwd, 1);

        let (click_back, _) = qam.handle_input(QamInput::ClickRow {
            row_idx: hud_row,
            secondary: true,
        });
        assert_eq!(click_back, QamCommand::SetHudMode(1));
        assert_eq!(qam.hud_mode, 1);
    }

    #[test]
    fn overlay_style_toggles_live_and_console_quick_uses_2d_tile_grid() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        let tmp = tempfile::tempdir().unwrap();
        let defs = tmp.path().join("run.conf.default");
        std::fs::write(
            &defs,
            "# group: UI\n# label: Overlay style\n# choices: pc|console\nVICTORY_OVERLAY_STYLE=pc\n",
        )
        .unwrap();
        let conf = tmp.path().join("run.conf");
        set_overlay_style(OverlayStyle::Pc);

        let mut qam = QamState::load(&defs, Some(conf.clone()), tmp.path(), None, 1, 0, 0);
        assert_eq!(overlay_style(), OverlayStyle::Pc);
        assert!(!qam.console_quick_tiles_active());

        // First row on PC Quick is Overlay Style -> Right toggles live to Console and persists.
        let (cmd, _) = qam.handle_input(QamInput::Right);
        assert_eq!(cmd, QamCommand::SetOverlayStyle(OverlayStyle::Console));
        assert_eq!(overlay_style(), OverlayStyle::Console);
        assert!(qam.console_quick_tiles_active());
        assert!(std::fs::read_to_string(&conf).unwrap().contains("VICTORY_OVERLAY_STYLE=console"));

        // 3x2 tile grid navigation: 0 -> Right -> 1 -> Down -> 4 (Sound Output) -> Activate -> Audio tab.
        assert_eq!(qam.current_selected(), 0);
        qam.handle_input(QamInput::Right);
        assert_eq!(qam.current_selected(), 1);
        qam.handle_input(QamInput::Down);
        assert_eq!(qam.current_selected(), 4);
        qam.handle_input(QamInput::Activate);
        assert_eq!(qam.tab, QamTab::Audio);

        // Clean up global atomic for test isolation.
        set_overlay_style(OverlayStyle::Pc);
    }
}
