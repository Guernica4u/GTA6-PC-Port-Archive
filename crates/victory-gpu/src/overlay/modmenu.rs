//! Controller-first GTA-style floating Mod Menu, separate from the F1 drawer.
//!
//! Styled in ReVIctory's **Tactical Slate** palette (matte obsidian, crisp
//! architectural hairlines, Vice Amber accent, Emerald active state) and
//! anchored to the top-left corner so gameplay remains visible and playable.
//!
//! - Toggle open/close with a customizable controller button or 2-button combo
//!   (default: `LB + D-Pad Right`), configured in F1 → `HUD & Overlay`.
//! - Navigate with D-Pad Up/Down, adjust steppers with D-Pad Left/Right,
//!   confirm/toggle with A, and go back / close with B.
//! - Left/Right sticks and triggers remain free so the player can keep moving
//!   or driving while the Mod Menu is open.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Mutex, Once};
use std::time::Instant;

use egui::{Align2, Color32, CornerRadius, FontId, Pos2, Rect, Stroke, StrokeKind, pos2, vec2};

use super::feed::{self, Cheat};
use super::ui;
use victory_core::mods as modset;

/// GameInput controller button bitmask constants (identical to
/// `victory_hle::modules::gameinput`).
pub mod btn {
    pub const MENU: u32 = 0x0001;
    pub const VIEW: u32 = 0x0002;
    pub const A: u32 = 0x0004;
    pub const B: u32 = 0x0008;
    pub const X: u32 = 0x0010;
    pub const Y: u32 = 0x0020;
    pub const UP: u32 = 0x0040;
    pub const DOWN: u32 = 0x0080;
    pub const LEFT: u32 = 0x0100;
    pub const RIGHT: u32 = 0x0200;
    pub const LB: u32 = 0x0400;
    pub const RB: u32 = 0x0800;
    pub const LS: u32 = 0x1000;
    pub const RS: u32 = 0x2000;
    pub const ALL: u32 = 0x3FFF;
    /// Default toggle combo: `LB + D-Pad Right`.
    pub const DEFAULT_TOGGLE: u32 = LB | RIGHT;
}

/// Ordered button names for display (modifiers first, then D-Pad, then face).
const BUTTON_LABELS: &[(u32, &str)] = &[
    (btn::LB, "LB"),
    (btn::RB, "RB"),
    (btn::LS, "L3"),
    (btn::RS, "R3"),
    (btn::VIEW, "View"),
    (btn::MENU, "Menu"),
    (btn::UP, "D-Pad Up"),
    (btn::DOWN, "D-Pad Down"),
    (btn::LEFT, "D-Pad Left"),
    (btn::RIGHT, "D-Pad Right"),
    (btn::A, "A"),
    (btn::B, "B"),
    (btn::X, "X"),
    (btn::Y, "Y"),
];

/// Short button labels for the compact footer legend strip.
const SHORT_BUTTON_LABELS: &[(u32, &str)] = &[
    (btn::LB, "LB"),
    (btn::RB, "RB"),
    (btn::LS, "L3"),
    (btn::RS, "R3"),
    (btn::VIEW, "View"),
    (btn::MENU, "Menu"),
    (btn::UP, "▲"),
    (btn::DOWN, "▼"),
    (btn::LEFT, "◀"),
    (btn::RIGHT, "▶"),
    (btn::A, "A"),
    (btn::B, "B"),
    (btn::X, "X"),
    (btn::Y, "Y"),
];

/// Controller navigation events pushed by `victory_hle::modules::gameinput`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Nav {
    Up,
    Down,
    Left,
    Right,
    Confirm,
    Back,
    Toggle,
}

// ============================================================================
// Persistent settings & live state atomics
// ============================================================================

static ENABLED: AtomicBool = AtomicBool::new(true);
static OPEN: AtomicBool = AtomicBool::new(false);
static BIND_MASK: AtomicU32 = AtomicU32::new(btn::DEFAULT_TOGGLE);
static DIRTY_SEQ: AtomicU64 = AtomicU64::new(1);

static CAPTURING_BIND: AtomicBool = AtomicBool::new(false);
static CAPTURE_WAIT_CLEAR: AtomicBool = AtomicBool::new(false);
static CAPTURE_PEAK: AtomicU32 = AtomicU32::new(0);

fn enabled_initial_state(env_val: Option<&std::ffi::OsStr>, saved_val: Option<&str>) -> bool {
    if let Some(v) = env_val {
        return !matches!(v.to_string_lossy().trim().to_ascii_lowercase().as_str(), "" | "0" | "off" | "false");
    }
    saved_val.is_none_or(|v| !matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "off" | "false"))
}

fn init_settings() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let env = std::env::var_os("VICTORY_MOD_MENU");
        let saved_en = super::saved("mod_menu_enabled");
        ENABLED.store(enabled_initial_state(env.as_deref(), saved_en.as_deref()), Ordering::Relaxed);
        if let Some(saved_bind) = super::saved("mod_menu_bind")
            && let Some(mask) = parse_bind(&saved_bind)
        {
            BIND_MASK.store(mask, Ordering::Relaxed);
        }
    });
}

fn bump_dirty() {
    DIRTY_SEQ.fetch_add(1, Ordering::Relaxed);
}

/// Called by `overlay::feed` when game-thread cheat state or catalogs update
/// so an open Mod Menu reflects toggles/catalogs immediately on the next frame.
pub(crate) fn notify_external_change() {
    if OPEN.load(Ordering::Relaxed) {
        bump_dirty();
    }
}

static STATUS: Mutex<Option<(String, bool, Instant)>> = Mutex::new(None);

fn set_status(msg: impl Into<String>, ok: bool) {
    *STATUS.lock().unwrap_or_else(|e| e.into_inner()) = Some((msg.into(), ok, Instant::now()));
}

/// Records the real game-thread outcome for the status line when the Mod Menu is open.
pub(crate) fn on_cheat_outcome(ok: bool, text: &str) {
    if OPEN.load(Ordering::Relaxed) {
        set_status(text.to_owned(), ok);
        bump_dirty();
    }
}

/// Monotonic revision bumped whenever the Mod Menu opens, closes, navigates, or
/// changes state so `Panel` only re-tessellates when needed.
pub(crate) fn dirty_seq() -> u64 {
    DIRTY_SEQ.load(Ordering::Relaxed)
}

/// Whether the Controller Mod Menu feature is enabled in settings (default on).
pub fn is_enabled() -> bool {
    init_settings();
    super::enabled() && ENABLED.load(Ordering::Relaxed)
}

/// Enables or disables the Controller Mod Menu and persists to `overlay.txt`.
pub fn set_enabled(on: bool) {
    init_settings();
    if ENABLED.swap(on, Ordering::Relaxed) != on {
        super::save("mod_menu_enabled", if on { "1" } else { "0" });
        tracing::info!(enabled = on, "modmenu: toggled");
    }
    if !on {
        cancel_bind_capture();
        set_open(false);
    }
    bump_dirty();
}

/// Whether the floating Mod Menu is currently visible on screen.
pub fn is_open() -> bool {
    is_enabled() && OPEN.load(Ordering::Relaxed)
}

/// Opens or closes the floating Mod Menu.
pub fn set_open(open: bool) {
    let want = open && is_enabled();
    let prev = OPEN.swap(want, Ordering::Relaxed);
    if want && !prev {
        // Ensure vehicle/weapon/weather/ped/clothing catalogs populate automatically.
        if feed::vehicles().is_empty() || feed::weapons().is_empty() {
            feed::request_cheat(Cheat::RefreshCatalogs);
        }
    }
    if want != prev {
        bump_dirty();
    }
}

/// Active controller toggle button/combo bitmask (never zero).
pub fn bind_mask() -> u32 {
    init_settings();
    let m = BIND_MASK.load(Ordering::Relaxed) & btn::ALL;
    if m == 0 { btn::DEFAULT_TOGGLE } else { m }
}

/// Updates the controller toggle button/combo bitmask and persists to `overlay.txt`.
pub fn set_bind_mask(mask: u32) {
    init_settings();
    let cleaned = mask & btn::ALL;
    if cleaned == 0 {
        return;
    }
    BIND_MASK.store(cleaned, Ordering::Relaxed);
    super::save("mod_menu_bind", &format!("{cleaned:#06x}"));
    tracing::info!(bind = %format_bind(cleaned), mask = format_args!("{cleaned:#06x}"), "modmenu: controller bind updated");
    bump_dirty();
}

/// Resets the controller toggle bind to the default (`LB + D-Pad Right`).
pub fn reset_bind() {
    cancel_bind_capture();
    set_bind_mask(btn::DEFAULT_TOGGLE);
}

/// Formats a GameInput button bitmask as human-readable text (e.g. `"LB + D-Pad Right"`).
pub fn format_bind(mask: u32) -> String {
    let mask = mask & btn::ALL;
    let parts: Vec<&str> = BUTTON_LABELS.iter().filter_map(|&(bit, name)| (mask & bit != 0).then_some(name)).collect();
    if parts.is_empty() { "Unbound".to_owned() } else { parts.join(" + ") }
}

/// Compact button combo label for the bottom legend strip (e.g. `"LB+▶"`).
fn format_bind_short(mask: u32) -> String {
    let mask = mask & btn::ALL;
    let parts: Vec<&str> =
        SHORT_BUTTON_LABELS.iter().filter_map(|&(bit, name)| (mask & bit != 0).then_some(name)).collect();
    if parts.is_empty() { "?".to_owned() } else { parts.join("+") }
}

/// Parses a persisted hex (`0x0600`) or decimal bitmask string.
pub fn parse_bind(raw: &str) -> Option<u32> {
    let s = raw.trim();
    let parsed = s
        .strip_prefix("0x")
        .or_else(|| s.strip_prefix("0X"))
        .and_then(|hex| u32::from_str_radix(hex, 16).ok())
        .or_else(|| s.parse::<u32>().ok())?;
    let masked = parsed & btn::ALL;
    (masked != 0).then_some(masked)
}

// ============================================================================
// Live controller bind capture (used in F1 -> HUD & Overlay)
// ============================================================================

/// Begins listening for the next controller button or 2-button combo.
pub fn start_bind_capture() {
    CAPTURE_PEAK.store(0, Ordering::Relaxed);
    CAPTURE_WAIT_CLEAR.store(true, Ordering::Relaxed);
    CAPTURING_BIND.store(true, Ordering::Release);
    bump_dirty();
}

/// Cancels any in-progress controller bind capture.
pub fn cancel_bind_capture() {
    if CAPTURING_BIND.swap(false, Ordering::Release) {
        CAPTURE_PEAK.store(0, Ordering::Relaxed);
        CAPTURE_WAIT_CLEAR.store(false, Ordering::Relaxed);
        bump_dirty();
    }
}

/// Whether the F1 menu is currently listening for a controller button bind.
pub fn is_capturing_bind() -> bool {
    CAPTURING_BIND.load(Ordering::Acquire)
}

/// Returns the buttons currently captured in an in-progress bind preview.
pub fn bind_capture_preview() -> u32 {
    CAPTURE_PEAK.load(Ordering::Relaxed)
}

/// Feeds the current raw physical controller button mask during bind capture.
///
/// Supports both single-button taps and 2-button combos:
/// - Waits for an initial all-released state so previously held buttons aren't recorded.
/// - Accumulates up to 2 distinct buttons pressed while held.
/// - Commits the captured bind once all buttons are released.
///
/// Returns `true` when a new bind has just been committed.
pub fn feed_bind_capture(raw_buttons: u32) -> bool {
    if !CAPTURING_BIND.load(Ordering::Acquire) {
        return false;
    }
    let held = raw_buttons & btn::ALL;
    if CAPTURE_WAIT_CLEAR.load(Ordering::Relaxed) {
        if held == 0 {
            CAPTURE_WAIT_CLEAR.store(false, Ordering::Relaxed);
        }
        return false;
    }
    let peak = CAPTURE_PEAK.load(Ordering::Relaxed);
    if held != 0 {
        // Add newly pressed buttons up to a maximum of 2 buttons in a combo.
        let mut next = peak;
        for &(bit, _) in BUTTON_LABELS {
            if held & bit != 0 && next & bit == 0 && next.count_ones() < 2 {
                next |= bit;
            }
        }
        if next != peak {
            CAPTURE_PEAK.store(next, Ordering::Relaxed);
            bump_dirty();
        }
        return false;
    }
    // All buttons released: commit if at least one button was pressed.
    if peak != 0 {
        CAPTURING_BIND.store(false, Ordering::Release);
        CAPTURE_PEAK.store(0, Ordering::Relaxed);
        set_bind_mask(peak);
        return true;
    }
    false
}

// ============================================================================
// Menu hierarchy & state
// ============================================================================

const MAX_VISIBLE_ROWS: usize = 11;

const TIME_SCALE_STEPS: &[(f32, &str)] = &[
    (0.25, "0.25×"),
    (0.50, "0.50×"),
    (0.75, "0.75×"),
    (1.00, "1.0×"),
    (1.50, "1.5×"),
    (2.00, "2.0×"),
    (3.00, "3.0×"),
];

const GRAVITY_STEPS: &[(f32, &str)] = &[
    (-9.8, "Normal"),
    (-1.62, "Moon"),
    (-3.5, "Low"),
    (0.0, "Zero-G"),
    (-20.0, "Heavy"),
    (9.8, "Reverse"),
];

const SUPER_JUMP_LABELS: [&str; 4] = ["Off", "2×", "4×", "8×"];
const SNOW_LABELS: [&str; 4] = ["Off", "Ground", "Snowfall", "Blizzard"];

const FOV_STEPS: &[(f32, &str)] = &[
    (0.0, "Native"),
    (45.0, "45°"),
    (55.0, "55°"),
    (65.0, "65°"),
    (75.0, "75°"),
    (85.0, "85°"),
    (95.0, "95°"),
    (105.0, "105°"),
    (115.0, "115°"),
];

const FPS_STEPS: &[(Option<f32>, &str)] = &[
    (None, "Game Default"),
    (Some(33.333), "30 FPS"),
    (Some(25.0), "40 FPS"),
    (Some(22.222), "45 FPS"),
    (Some(16.667), "60 FPS"),
    (Some(13.889), "72 FPS"),
    (Some(11.111), "90 FPS"),
    (Some(8.333), "120 FPS"),
    (Some(6.944), "144 FPS"),
    (Some(0.0), "Uncapped"),
];

/// Verified Rockstar timecycle visual modes (matching F1 Trainer).
const VISUAL_MODE_STEPS: &[(u32, &str)] = &[
    (0, "Off"),
    (0x9b1e_41eb, "Rainbow Chrome"),
    (0x6f07_75fe, "All-White Clay"),
    (0x8263_1cb5, "All-Black Noir"),
    (0xc395_dd3e, "Pastel Pop-Art"),
    (0xcf79_f506, "Blueprint World"),
    (0x812e_8de0, "Blood Moon"),
    (0x496b_aac7, "Hot-Pink Vaporwave"),
    (0x26a6_58d1, "10× Hyperlapse"),
    (0x93ca_bf68, "Motion Trails"),
    (0xd910_3da6, "Fisheye Lens"),
    (0xc2ca_111a, "Barrel Warp"),
    (0xa7ac_e748, "Neon Water"),
    (0x3975_0ada, "Monochrome B&W"),
    (0x00ab_9944, "Vintage Film"),
    (0x5b28_4e40, "Warm Cinema"),
    (0x818c_1aeb, "High-Contrast"),
    (0x2796_a53e, "Sketch Whiteout"),
    (0x8655_eac1, "Night Vision"),
    (0x4ad6_5417, "Arcade CRT"),
    (0x35e3_b679, "Security Cam"),
    (0x125a_960c, "5× Super-Moon"),
    (0xbeea_b780, "Light Blackout"),
    (0xcb4c_2c7f, "Mandy Trip"),
    (0x03e4_b6c9, "Weed Haze"),
    (0x1f06_240b, "Coke Rush"),
    (0xd554_bce7, "MKU Trip"),
    (0x284f_e3d3, "Circle of Hell"),
    (0xe992_8d30, "Acid Trip"),
    (0xb211_4fee, "UFO Abandoned"),
    (0xf281_3c17, "Ghost Hotel"),
    (0x5469_07f3, "Clown Blackout"),
];

#[derive(Clone, Debug, PartialEq, Eq)]
enum Page {
    Root,
    Player,
    Vehicles,
    VehicleClasses,
    VehicleClass(String),
    Weapons,
    WeaponCategories,
    WeaponCategory(String),
    World,
    WeatherList,
    Npcs,
    NpcGroup(String),
    Wardrobe,
    Outfits,
    ClothingItems,
    Visuals,
    QuickSettings,
    Mods,
}

impl Page {
    fn title(&self) -> String {
        match self {
            Page::Root => "MAIN MENU".to_owned(),
            Page::Player => "PLAYER".to_owned(),
            Page::Vehicles => "VEHICLES".to_owned(),
            Page::VehicleClasses => "VEHICLES › SPAWN".to_owned(),
            Page::VehicleClass(c) => format!("SPAWN › {}", c.to_ascii_uppercase()),
            Page::Weapons => "WEAPONS".to_owned(),
            Page::WeaponCategories => "WEAPONS › GIVE".to_owned(),
            Page::WeaponCategory(c) => format!("WEAPONS › {}", c.to_ascii_uppercase()),
            Page::World => "WORLD & WEATHER".to_owned(),
            Page::WeatherList => "WORLD › WEATHER".to_owned(),
            Page::Npcs => "NPC SPAWNER".to_owned(),
            Page::NpcGroup(g) => format!("NPCS › {}", g.to_ascii_uppercase()),
            Page::Wardrobe => "WARDROBE".to_owned(),
            Page::Outfits => "WARDROBE › OUTFITS".to_owned(),
            Page::ClothingItems => "WARDROBE › CLOTHING".to_owned(),
            Page::Visuals => "VISUALS & CAMERA".to_owned(),
            Page::QuickSettings => "QUICK SETTINGS".to_owned(),
            Page::Mods => "MODS › NEXT START".to_owned(),
        }
    }
}

#[derive(Clone, Debug)]
struct Frame {
    page: Page,
    selected: usize,
    scroll: usize,
}

#[derive(Clone, Debug)]
enum ItemKind {
    Submenu { target: Page, badge: Option<String> },
    Toggle { on: bool },
    Stepper { value: String },
    Action,
    Info { value: String },
}

#[derive(Clone, Copy, Debug)]
enum ItemAction {
    None,
    // Player
    GodMode,
    FortifiedHealth,
    Heal,
    AddCash,
    NeverWanted,
    SixStar,
    WantedStep,
    ClearWanted,
    InfiniteStamina,
    Invisible,
    SuperJump,
    RevealMap,
    TeleportWaypoint,
    TeleportFreeCam,
    // Vehicles
    WarpInSpawnToggle,
    SpawnVehicle(u64),
    RepairVehicle,
    FlipVehicle,
    VehicleGodMode,
    NoVehicleTracker,
    VehicleBoost,
    VehicleSuperBrake,
    VehicleJump,
    WarpIntoLastVehicle,
    DeleteVehicle,
    // Weapons
    InfiniteAmmo,
    AutoEquipToggle,
    GiveWeapon(u32),
    // World
    LockWeatherToggle,
    ClearWeatherOverride,
    NextWeather,
    SetWeather(u32),
    SnowMode,
    HourStep,
    FreezeTime,
    TimeScaleStep,
    GravityStep,
    CityBlackout,
    LightningFlash,
    LightningBolt,
    // NPCs
    SpawnPed(u64),
    DeleteLastPed,
    // Wardrobe
    EquipOutfit(u32),
    EquipClothing(u32),
    RefreshCatalogs,
    // Visuals & Camera
    FreeCam,
    FovStep,
    VisualModeStep,
    Vignette,
    DepthOfField,
    // Quick Settings
    HwRayTracing,
    FpsCapStep,
    ShowF3Hud,
    ShowSpeedo,
    SpeedoUnitStep,
    // Mods (next start)
    ToggleMod(usize),
    RefreshMods,
    // Global
    ResetAllCheats,
}

#[derive(Clone, Debug)]
struct MenuItem {
    label: String,
    desc: String,
    kind: ItemKind,
    action: ItemAction,
}

struct ModMenuState {
    stack: Vec<Frame>,
    warp_into_vehicle: bool,
    auto_equip_weapon: bool,
    lock_weather: bool,
    hour_cursor: u8,
}

impl Default for ModMenuState {
    fn default() -> Self {
        Self {
            stack: vec![Frame { page: Page::Root, selected: 0, scroll: 0 }],
            warp_into_vehicle: true,
            auto_equip_weapon: true,
            lock_weather: false,
            hour_cursor: 12,
        }
    }
}

impl ModMenuState {
    fn top(&self) -> &Frame {
        self.stack.last().expect("modmenu stack is never empty")
    }

    fn top_mut(&mut self) -> &mut Frame {
        if self.stack.is_empty() {
            self.stack.push(Frame { page: Page::Root, selected: 0, scroll: 0 });
        }
        self.stack.last_mut().unwrap()
    }

    fn set_status(&mut self, msg: impl Into<String>, ok: bool) {
        set_status(msg, ok);
    }

    fn clamp_top(&mut self, len: usize) {
        let top = self.top_mut();
        if len == 0 {
            top.selected = 0;
            top.scroll = 0;
            return;
        }
        if top.selected >= len {
            top.selected = len - 1;
        }
        if top.selected < top.scroll {
            top.scroll = top.selected;
        } else if top.selected >= top.scroll + MAX_VISIBLE_ROWS {
            top.scroll = top.selected + 1 - MAX_VISIBLE_ROWS;
        }
        let max_scroll = len.saturating_sub(MAX_VISIBLE_ROWS);
        if top.scroll > max_scroll {
            top.scroll = max_scroll;
        }
    }
}

static STATE: Mutex<Option<ModMenuState>> = Mutex::new(None);

fn with_state<R>(f: impl FnOnce(&mut ModMenuState) -> R) -> R {
    let mut guard = STATE.lock().unwrap_or_else(|e| e.into_inner());
    let st = guard.get_or_insert_with(ModMenuState::default);
    f(st)
}

fn npc_bucket_label(name: &str) -> String {
    let first = name.chars().find(|c| c.is_ascii_alphanumeric()).map(|c| c.to_ascii_uppercase());
    match first {
        Some('A'..='C') => "A – C".to_owned(),
        Some('D'..='F') => "D – F".to_owned(),
        Some('G'..='I') => "G – I".to_owned(),
        Some('J'..='L') => "J – L".to_owned(),
        Some('M'..='O') => "M – O".to_owned(),
        Some('P'..='R') => "P – R".to_owned(),
        Some('S'..='U') => "S – U".to_owned(),
        Some('V'..='Z') => "V – Z".to_owned(),
        _ => "0 – 9 / Other".to_owned(),
    }
}

fn current_time_scale_idx() -> usize {
    let cur = feed::time_scale();
    TIME_SCALE_STEPS
        .iter()
        .enumerate()
        .min_by(|(_, (a, _)), (_, (b, _))| (cur - *a).abs().total_cmp(&(cur - *b).abs()))
        .map_or(3, |(i, _)| i)
}

fn current_gravity_idx() -> usize {
    let cur = feed::gravity();
    GRAVITY_STEPS
        .iter()
        .enumerate()
        .min_by(|(_, (a, _)), (_, (b, _))| (cur - *a).abs().total_cmp(&(cur - *b).abs()))
        .map_or(0, |(i, _)| i)
}

fn current_fov_idx() -> usize {
    let cur = feed::camera_fov_override();
    if cur <= 0.1 {
        return 0;
    }
    FOV_STEPS
        .iter()
        .enumerate()
        .skip(1)
        .min_by(|(_, (a, _)), (_, (b, _))| (cur - *a).abs().total_cmp(&(cur - *b).abs()))
        .map_or(0, |(i, _)| i)
}

fn current_visual_mode_idx() -> usize {
    let h = feed::visual_mode_hash();
    VISUAL_MODE_STEPS.iter().position(|&(hash, _)| hash == h).unwrap_or(0)
}

fn current_fps_step_idx() -> usize {
    if !crate::live::FRAME_INTERVAL_SET.get() {
        return 0;
    }
    let ms = crate::live::FRAME_INTERVAL_MS.get();
    if ms <= 0.05 {
        return FPS_STEPS.len() - 1;
    }
    FPS_STEPS
        .iter()
        .enumerate()
        .skip(1)
        .filter_map(|(i, &(opt, _))| opt.filter(|&v| v > 0.05).map(|v| (i, (ms - v).abs())))
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map_or(0, |(i, _)| i)
}

fn active_cheat_count() -> usize {
    usize::from(feed::god_mode())
        + usize::from(feed::fortified_health())
        + usize::from(feed::invisible())
        + usize::from(feed::super_jump() > 0)
        + usize::from(feed::never_wanted())
        + usize::from(feed::six_star_unlock())
        + usize::from(feed::infinite_ammo())
        + usize::from(feed::infinite_stamina())
        + usize::from(feed::vehicle_god_mode())
        + usize::from(feed::no_vehicle_tracker())
        + usize::from(feed::snow_mode() > 0)
        + usize::from(feed::city_blackout())
        + usize::from(feed::freeze_time())
        + usize::from(feed::reveal_map())
        + usize::from((feed::time_scale() - 1.0).abs() > 0.02)
        + usize::from((feed::gravity() - (-9.8)).abs() > 0.05)
        + usize::from(feed::visual_mode_hash() != 0)
        + usize::from(feed::freecam_enabled())
        + usize::from(feed::camera_fov_override() > 0.0)
}

fn build_items(st: &ModMenuState) -> Vec<MenuItem> {
    let sub = |label: &str, desc: &str, target: Page, badge: Option<String>| MenuItem {
        label: label.to_owned(),
        desc: desc.to_owned(),
        kind: ItemKind::Submenu { target, badge },
        action: ItemAction::None,
    };
    let tog = |label: &str, desc: &str, on: bool, action: ItemAction| MenuItem {
        label: label.to_owned(),
        desc: desc.to_owned(),
        kind: ItemKind::Toggle { on },
        action,
    };
    let step = |label: &str, desc: &str, value: String, action: ItemAction| MenuItem {
        label: label.to_owned(),
        desc: desc.to_owned(),
        kind: ItemKind::Stepper { value },
        action,
    };
    let act = |label: &str, desc: &str, action: ItemAction| MenuItem {
        label: label.to_owned(),
        desc: desc.to_owned(),
        kind: ItemKind::Action,
        action,
    };
    let info = |label: &str, value: &str| MenuItem {
        label: label.to_owned(),
        desc: String::new(),
        kind: ItemKind::Info { value: value.to_owned() },
        action: ItemAction::None,
    };

    match &st.top().page {
        Page::Root => {
            let active = active_cheat_count();
            let active_badge = (active > 0).then(|| format!("{active} ON"));
            vec![
                sub("Player", "God mode, wanted level, health, cash, stamina, super jump & teleports.", Page::Player, None),
                sub("Vehicles", "Spawn any vehicle, repair, flip, god mode, rocket boost & super brake.", Page::Vehicles, None),
                sub("Weapons", "Infinite ammo and live weapon giver from the game catalog.", Page::Weapons, None),
                sub("World & Weather", "Weather picker, snow mode, clock, game speed, gravity & blackout.", Page::World, None),
                sub("NPC Spawner", "Spawn NPC peds from the live model catalog or delete last spawned.", Page::Npcs, None),
                sub("Wardrobe", "Equip or remove live character outfits and clothing items.", Page::Wardrobe, None),
                sub("Visuals & Camera", "Free-Cam, FOV override, Rockstar visual filters, vignette & DoF.", Page::Visuals, None),
                sub("Quick Settings", "Live DXR 1.1 Ray Tracing, FPS cap, F3 HUD & Vehicle Speedometer.", Page::QuickSettings, None),
                sub(
                    "Mods",
                    "Which .dll/.asi mods in the mods folders load on the next start. Changes apply after a restart.",
                    Page::Mods,
                    mods_badge(),
                ),
                MenuItem {
                    label: "Reset All Cheats".to_owned(),
                    desc: "Disables all active trainer toggles and resets gravity, time scale, FOV & visual filter.".to_owned(),
                    kind: if let Some(b) = active_badge {
                        ItemKind::Info { value: b }
                    } else {
                        ItemKind::Action
                    },
                    action: ItemAction::ResetAllCheats,
                },
            ]
        }

        Page::Player => vec![
            tog("God Mode", "Native player invincibility with automatic health refill.", feed::god_mode(), ItemAction::GodMode),
            tog("Fortified Overhealth", "Grants golden fortified overhealth layer.", feed::fortified_health(), ItemAction::FortifiedHealth),
            act("Heal Player", "Immediately refills player health to full.", ItemAction::Heal),
            act("Add Cash", "Awards cash through the game's native reward path.", ItemAction::AddCash),
            tog("Never Wanted", "Pins maximum wanted level to zero so police never pursue you.", feed::never_wanted(), ItemAction::NeverWanted),
            tog("6-Star Max Wanted", "Unlocks 6-star maximum wanted level (default is 5).", feed::six_star_unlock(), ItemAction::SixStar),
            step("Wanted Level", "D-Pad Left / Right to lower or raise stars · A to clear wanted.", "-1 ★  /  +1 ★".to_owned(), ItemAction::WantedStep),
            act("Clear Wanted", "Immediately clears your current wanted level.", ItemAction::ClearWanted),
            tog("Infinite Stamina", "Keeps sprint and motion stamina permanently full.", feed::infinite_stamina(), ItemAction::InfiniteStamina),
            tog("Invisible", "Toggles player ped render invisibility.", feed::invisible(), ItemAction::Invisible),
            step(
                "Super Jump",
                "D-Pad Left / Right or A to cycle jump height multiplier.",
                SUPER_JUMP_LABELS[usize::from(feed::super_jump().min(3))].to_owned(),
                ItemAction::SuperJump,
            ),
            tog("Reveal Full Map", "Clears Fog-of-War on the pause map and minimap.", feed::reveal_map(), ItemAction::RevealMap),
            act("Teleport to Waypoint", "Teleports you (or your current vehicle) to the active map GPS waypoint.", ItemAction::TeleportWaypoint),
            act("Teleport to Free-Cam", "Moves your player or vehicle to the current Free-Cam coordinates.", ItemAction::TeleportFreeCam),
        ],

        Page::Vehicles => {
            let count = feed::vehicles().len();
            let badge = (count > 0).then(|| count.to_string());
            vec![
                sub("Spawn Vehicle", "Browse live vehicle models grouped by class.", Page::VehicleClasses, badge),
                tog("Warp Into Spawned", "Automatically place the player into the driver seat on spawn.", st.warp_into_vehicle, ItemAction::WarpInSpawnToggle),
                act("Repair Vehicle", "Fully repairs body damage and broken parts on your current vehicle.", ItemAction::RepairVehicle),
                act("Flip Upright", "Sets your current vehicle back on its wheels.", ItemAction::FlipVehicle),
                tog("Vehicle God Mode", "Native vehicle invincibility, damage immunity & auto-repair.", feed::vehicle_god_mode(), ItemAction::VehicleGodMode),
                tog("No GPS Tracker", "Strips anti-theft trackers from current & nearby vehicles.", feed::no_vehicle_tracker(), ItemAction::NoVehicleTracker),
                act("Rocket Boost", "Instant forward velocity burst on your current vehicle.", ItemAction::VehicleBoost),
                act("Super Brake", "Stops your current vehicle dead in its tracks.", ItemAction::VehicleSuperBrake),
                act("Vehicle Jump", "Launches your current vehicle upward.", ItemAction::VehicleJump),
                act("Warp Into Last Vehicle", "Teleports you into the driver seat of the last spawned vehicle.", ItemAction::WarpIntoLastVehicle),
                act("Delete Vehicle", "Deletes your current or last spawned vehicle.", ItemAction::DeleteVehicle),
            ]
        }

        Page::VehicleClasses => {
            let vehicles = feed::vehicles();
            if vehicles.is_empty() {
                return vec![act(
                    "Refresh Vehicle Catalog",
                    "Catalog loads once in-world. Press A to refresh now.",
                    ItemAction::RefreshCatalogs,
                )];
            }
            let mut by_class: BTreeMap<String, usize> = BTreeMap::new();
            for v in &vehicles {
                let cls = if v.class_name.trim().is_empty() { "Other" } else { v.class_name.trim() };
                *by_class.entry(cls.to_owned()).or_default() += 1;
            }
            by_class
                .into_iter()
                .map(|(cls, n)| {
                    sub(
                        &cls,
                        &format!("{n} vehicles in {cls}. Press A to browse and spawn."),
                        Page::VehicleClass(cls.clone()),
                        Some(n.to_string()),
                    )
                })
                .collect()
        }

        Page::VehicleClass(class) => {
            let mut list: Vec<_> = feed::vehicles()
                .into_iter()
                .filter(|v| {
                    let cls = if v.class_name.trim().is_empty() { "Other" } else { v.class_name.trim() };
                    cls.eq_ignore_ascii_case(class)
                })
                .collect();
            list.sort_by(|a, b| a.display_label().to_ascii_lowercase().cmp(&b.display_label().to_ascii_lowercase()));
            if list.is_empty() {
                return vec![MenuItem {
                    label: "No vehicles in class".to_owned(),
                    desc: "Press B to go back.".to_owned(),
                    kind: ItemKind::Info { value: String::new() },
                    action: ItemAction::None,
                }];
            }
            let warp_hint = if st.warp_into_vehicle { "spawns & warps you in" } else { "spawns ahead of you" };
            list.into_iter()
                .map(|v| {
                    let label = v.display_label();
                    act(&label, &format!("Press A to spawn {label} ({warp_hint})."), ItemAction::SpawnVehicle(v.hash))
                })
                .collect()
        }

        Page::Weapons => {
            let count = feed::weapons().len();
            let badge = (count > 0).then(|| count.to_string());
            vec![
                tog("Infinite Ammo", "Bottomless clip and infinite reserve ammo for weapons & vehicles.", feed::infinite_ammo(), ItemAction::InfiniteAmmo),
                tog("Auto-Equip Given", "Equip weapons directly into your hand when given.", st.auto_equip_weapon, ItemAction::AutoEquipToggle),
                sub("Give Weapon", "Browse all weapons from the live weapon catalog.", Page::WeaponCategories, badge),
            ]
        }

        Page::WeaponCategories => {
            let weapons = feed::weapons();
            if weapons.is_empty() {
                return vec![act(
                    "Refresh Weapon Catalog",
                    "Weapon list populates once in-world. Press A to refresh now.",
                    ItemAction::RefreshCatalogs,
                )];
            }
            let mut by_cat: BTreeMap<String, usize> = BTreeMap::new();
            for w in &weapons {
                let cat = if w.category.trim().is_empty() { "Other" } else { w.category.trim() };
                *by_cat.entry(cat.to_owned()).or_default() += 1;
            }
            by_cat
                .into_iter()
                .map(|(cat, n)| {
                    sub(
                        &cat,
                        &format!("{n} weapons in {cat}. Press A to browse."),
                        Page::WeaponCategory(cat.clone()),
                        Some(n.to_string()),
                    )
                })
                .collect()
        }

        Page::WeaponCategory(cat) => {
            let mut list: Vec<_> = feed::weapons()
                .into_iter()
                .filter(|w| {
                    let c = if w.category.trim().is_empty() { "Other" } else { w.category.trim() };
                    c.eq_ignore_ascii_case(cat)
                })
                .collect();
            list.sort_by(|a, b| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()));
            list.into_iter()
                .map(|w| {
                    let desc = if w.has_ammo {
                        format!("Press A to give {} with full ammo.", w.name)
                    } else {
                        format!("Press A to give {}.", w.name)
                    };
                    act(&w.name, &desc, ItemAction::GiveWeapon(w.hash))
                })
                .collect()
        }

        Page::World => {
            let wc = feed::weathers();
            let cur_weather = wc
                .entries
                .iter()
                .find(|w| w.index == wc.current_to)
                .map(|w| w.name.clone());
            vec![
                sub("Weather Picker", "Pick any live game weather or resume the dynamic cycle.", Page::WeatherList, cur_weather),
                tog("Lock Selected Weather", "When ON, weather chosen in Weather Picker stays locked.", st.lock_weather, ItemAction::LockWeatherToggle),
                step(
                    "Snow Mode",
                    "D-Pad Left / Right or A to cycle ground snow, snowfall, and blizzard.",
                    SNOW_LABELS[usize::from(feed::snow_mode().min(3))].to_owned(),
                    ItemAction::SnowMode,
                ),
                step(
                    "Time of Day",
                    "D-Pad Left / Right to adjust clock hour immediately · A applies.",
                    format!("{:02}:00", st.hour_cursor),
                    ItemAction::HourStep,
                ),
                tog("Freeze Time", "Pauses or resumes the in-game clock.", feed::freeze_time(), ItemAction::FreezeTime),
                step(
                    "Game Speed",
                    "D-Pad Left / Right to change global simulation speed.",
                    TIME_SCALE_STEPS[current_time_scale_idx()].1.to_owned(),
                    ItemAction::TimeScaleStep,
                ),
                step(
                    "World Gravity",
                    "D-Pad Left / Right to switch gravity preset (Normal, Moon, Zero-G, Reverse).",
                    GRAVITY_STEPS[current_gravity_idx()].1.to_owned(),
                    ItemAction::GravityStep,
                ),
                tog("City Blackout", "Cuts city-wide power-grid lighting across all zones.", feed::city_blackout(), ItemAction::CityBlackout),
                act("Lightning Flash", "Triggers an immediate sky lightning flash.", ItemAction::LightningFlash),
                act("Lightning Bolt", "Strikes a lightning bolt onto the ground ahead of you.", ItemAction::LightningBolt),
            ]
        }

        Page::WeatherList => {
            let wc = feed::weathers();
            let mut items = vec![
                act("Resume Dynamic Weather", "Clears any weather lock and resumes the natural cycle.", ItemAction::ClearWeatherOverride),
                act("Next Weather", "Advances immediately to the next weather state.", ItemAction::NextWeather),
            ];
            if wc.entries.is_empty() {
                items.push(act("Refresh Weather Catalog", "Weather list populates once in-world. Press A to refresh.", ItemAction::RefreshCatalogs));
            } else {
                for w in &wc.entries {
                    let active = w.index == wc.current_to;
                    items.push(MenuItem {
                        label: w.name.clone(),
                        desc: if st.lock_weather {
                            format!("Press A to set and lock weather to {}.", w.name)
                        } else {
                            format!("Press A to transition weather to {}.", w.name)
                        },
                        kind: if active {
                            ItemKind::Info { value: if wc.locked { "LOCKED".to_owned() } else { "ACTIVE".to_owned() } }
                        } else {
                            ItemKind::Action
                        },
                        action: ItemAction::SetWeather(w.index),
                    });
                }
            }
            items
        }

        Page::Npcs => {
            let peds = feed::peds();
            let mut items = vec![act("Delete Last Spawned NPC", "Removes the most recently spawned trainer NPC.", ItemAction::DeleteLastPed)];
            if peds.is_empty() {
                items.push(act("Refresh NPC Catalog", "NPC catalog loads once in-world. Press A to refresh now.", ItemAction::RefreshCatalogs));
                return items;
            }
            let mut buckets: BTreeMap<String, usize> = BTreeMap::new();
            for p in &peds {
                *buckets.entry(npc_bucket_label(&p.name)).or_default() += 1;
            }
            for (bucket, n) in buckets {
                items.push(sub(
                    &format!("Models  {bucket}"),
                    &format!("{n} NPC models in {bucket}. Press A to browse and spawn."),
                    Page::NpcGroup(bucket),
                    Some(n.to_string()),
                ));
            }
            items
        }

        Page::NpcGroup(bucket) => {
            let mut list: Vec<_> = feed::peds()
                .into_iter()
                .filter(|p| npc_bucket_label(&p.name) == *bucket)
                .collect();
            list.sort_by(|a, b| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()));
            list.into_iter()
                .map(|p| act(&p.name, &format!("Press A to spawn NPC '{}' in front of you.", p.name), ItemAction::SpawnPed(p.hash)))
                .collect()
        }

        Page::Wardrobe => {
            let cat = feed::clothing();
            let outfit_badge = (!cat.outfits.is_empty()).then(|| cat.outfits.len().to_string());
            let item_badge = (!cat.items.is_empty()).then(|| cat.items.len().to_string());
            vec![
                sub("Outfits", "Equip or remove full character outfits (A = Equip, Left = Remove).", Page::Outfits, outfit_badge),
                sub("Clothing Items", "Equip or remove individual clothing pieces (A = Equip, Left = Remove).", Page::ClothingItems, item_badge),
                act("Refresh Wardrobe", "Re-scans live outfits and clothing items for the active character.", ItemAction::RefreshCatalogs),
            ]
        }

        Page::Outfits => {
            let cat = feed::clothing();
            if cat.outfits.is_empty() {
                return vec![act("Refresh Wardrobe", "No outfits loaded yet. Press A to refresh once in-world.", ItemAction::RefreshCatalogs)];
            }
            cat.outfits
                .into_iter()
                .map(|o| act(&o.name, "Press A or D-Pad Right to equip · D-Pad Left to remove.", ItemAction::EquipOutfit(o.hash)))
                .collect()
        }

        Page::ClothingItems => {
            let cat = feed::clothing();
            if cat.items.is_empty() {
                return vec![act("Refresh Wardrobe", "No clothing items loaded yet. Press A to refresh once in-world.", ItemAction::RefreshCatalogs)];
            }
            cat.items
                .into_iter()
                .map(|c| act(&c.name, "Press A or D-Pad Right to equip · D-Pad Left to remove.", ItemAction::EquipClothing(c.hash)))
                .collect()
        }

        Page::Visuals => vec![
            tog("Free-Cam", "Detaches the camera so you can fly freely around the world.", feed::freecam_enabled(), ItemAction::FreeCam),
            act("Teleport to Free-Cam", "Moves your player or vehicle to the Free-Cam position.", ItemAction::TeleportFreeCam),
            step(
                "Camera FOV",
                "D-Pad Left / Right to override camera field of view (Native = game default).",
                FOV_STEPS[current_fov_idx()].1.to_owned(),
                ItemAction::FovStep,
            ),
            step(
                "Visual Filter",
                "D-Pad Left / Right to cycle built-in Rockstar timecycle filters.",
                VISUAL_MODE_STEPS[current_visual_mode_idx()].1.to_owned(),
                ItemAction::VisualModeStep,
            ),
            tog("Vignette", "Toggles screen-edge PostFX vignette live.", crate::live::VIGNETTE.get(), ItemAction::Vignette),
            tog("Depth of Field", "Toggles PostFX Depth of Field blur live.", crate::live::DOF.get(), ItemAction::DepthOfField),
        ],

        Page::QuickSettings => {
            let mut items = Vec::new();
            #[cfg(windows)]
            {
                if crate::hwrt::ready() {
                    items.push(tog(
                        "Hardware Ray Tracing",
                        "Live-toggles DXR 1.1 hardware ray tracing (same as F5 / Display tab).",
                        crate::hwrt::live_enabled(),
                        ItemAction::HwRayTracing,
                    ));
                } else {
                    items.push(MenuItem {
                        label: "Hardware Ray Tracing".to_owned(),
                        desc: "Start with Ray Tracing enabled in the launcher to live-toggle DXR 1.1.".to_owned(),
                        kind: ItemKind::Info { value: "OFF".to_owned() },
                        action: ItemAction::None,
                    });
                }
            }
            items.push(step(
                "Framerate Cap",
                "D-Pad Left / Right to change live FPS cap (remembered across runs).",
                FPS_STEPS[current_fps_step_idx()].1.to_owned(),
                ItemAction::FpsCapStep,
            ));
            items.push(tog("Show F3 HUD", "Toggles the F3 performance telemetry overlay.", super::hud_shown(), ItemAction::ShowF3Hud));
            items.push(tog("Vehicle Speedometer", "Bottom-right RPM, gear & speed cluster when driving.", super::speedo_enabled(), ItemAction::ShowSpeedo));
            items.push(step(
                "Speedometer Units",
                "D-Pad Left / Right or A to switch between MPH and KM/H.",
                if super::speedo_metric() { "KM/H".to_owned() } else { "MPH".to_owned() },
                ItemAction::SpeedoUnitStep,
            ));
            items
        }

        Page::Mods => {
            // The same catalogue `apps/victory` used to load this session (and
            // will use again next time); scans the folders at most every
            // `modset::RESCAN`.
            modset::refresh(false);
            let report = modset::report();
            let mut items = Vec::new();
            if report.blocked {
                items.push(info("Mods are off", "VICTORY_NO_MODS=1: no folder mod loads."));
            } else if report.session == modset::Session::Off {
                items.push(info(
                    "Not loading this session",
                    "Start with VICTORY_MODS=1 to load these.",
                ));
            }
            if let Some(error) = &report.error {
                items.push(info("Saved selection unavailable", error));
            }
            for (i, entry) in report.entries.iter().enumerate() {
                let file = entry
                    .path
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_else(|| entry.path.display().to_string());
                let label = if entry.available {
                    file
                } else {
                    format!("{file} (removed)")
                };
                let desc = format!(
                    "{} — {}. Switches what the NEXT start loads; nothing changes this session.",
                    entry.status.label(),
                    entry.path.display()
                );
                items.push(tog(&label, &desc, entry.enabled, ItemAction::ToggleMod(i)));
            }
            if report.entries.is_empty() {
                items.push(info(
                    "No mods found",
                    "Put .dll/.asi files in the game's mods folder or %LOCALAPPDATA%\\revictory\\mods.",
                ));
            }
            items.push(act(
                "Rescan Mods Folders",
                "Re-reads the mods folders and the saved selection now.",
                ItemAction::RefreshMods,
            ));
            items
        }
    }
}

fn cycle_index(cur: usize, len: usize, delta: i32) -> usize {
    if len == 0 {
        return 0;
    }
    ((cur as isize + delta as isize).rem_euclid(len as isize)) as usize
}

/// How many discovered mods the saved selection keeps off, for the Mods row's
/// badge (`None` when everything loads).
fn mods_badge() -> Option<String> {
    modset::refresh(false);
    let off = modset::report()
        .entries
        .iter()
        .filter(|entry| !entry.enabled)
        .count();
    (off > 0).then(|| format!("{off} OFF"))
}

fn apply_item(st: &mut ModMenuState, item: &MenuItem, delta: i32) {
    // Submenus open on Confirm or Right.
    if let ItemKind::Submenu { target, .. } = &item.kind {
        if delta >= 0 {
            st.stack.push(Frame { page: target.clone(), selected: 0, scroll: 0 });
        }
        return;
    }

    // For plain actions, only fire on Confirm (`delta == 0`).
    if matches!(item.kind, ItemKind::Action | ItemKind::Info { .. })
        && delta != 0
        && !matches!(item.action, ItemAction::EquipOutfit(_) | ItemAction::EquipClothing(_))
    {
        return;
    }

    let step = if delta == 0 { 1 } else { delta };
    match item.action {
        ItemAction::None => {}
        // Player
        ItemAction::GodMode => {
            let next = !feed::god_mode();
            feed::request_cheat(Cheat::GodMode(next));
            st.set_status(if next { "God Mode: ON" } else { "God Mode: OFF" }, true);
        }
        ItemAction::FortifiedHealth => {
            let next = !feed::fortified_health();
            feed::request_cheat(Cheat::FortifiedHealth(next));
            st.set_status(if next { "Fortified Overhealth: ON" } else { "Fortified Overhealth: OFF" }, true);
        }
        ItemAction::Heal => {
            feed::request_cheat(Cheat::Heal);
            st.set_status("Player healed", true);
        }
        ItemAction::AddCash => {
            feed::request_cheat(Cheat::AddCash);
            st.set_status("Cash added", true);
        }
        ItemAction::NeverWanted => {
            let next = !feed::never_wanted();
            feed::request_cheat(Cheat::NeverWanted(next));
            st.set_status(if next { "Never Wanted: ON" } else { "Never Wanted: OFF" }, true);
        }
        ItemAction::SixStar => {
            let next = !feed::six_star_unlock();
            feed::request_cheat(Cheat::UnlockSixStar(next));
            st.set_status(if next { "6-Star Max Wanted: ON" } else { "6-Star Max Wanted: OFF" }, true);
        }
        ItemAction::WantedStep => {
            if delta < 0 {
                feed::request_cheat(Cheat::WantedDown);
                st.set_status("Wanted level lowered", true);
            } else if delta > 0 {
                feed::request_cheat(Cheat::WantedUp);
                st.set_status("Wanted level raised", true);
            } else {
                feed::request_cheat(Cheat::ClearWanted);
                st.set_status("Wanted level cleared", true);
            }
        }
        ItemAction::ClearWanted => {
            feed::request_cheat(Cheat::ClearWanted);
            st.set_status("Wanted level cleared", true);
        }
        ItemAction::InfiniteStamina => {
            let next = !feed::infinite_stamina();
            feed::request_cheat(Cheat::InfiniteStamina(next));
            st.set_status(if next { "Infinite Stamina: ON" } else { "Infinite Stamina: OFF" }, true);
        }
        ItemAction::Invisible => {
            let next = !feed::invisible();
            feed::request_cheat(Cheat::Invisible(next));
            st.set_status(if next { "Invisible: ON" } else { "Invisible: OFF" }, true);
        }
        ItemAction::SuperJump => {
            let next = cycle_index(usize::from(feed::super_jump()), 4, step) as u8;
            feed::request_cheat(Cheat::SuperJump(next));
            st.set_status(format!("Super Jump: {}", SUPER_JUMP_LABELS[usize::from(next)]), true);
        }
        ItemAction::RevealMap => {
            let next = !feed::reveal_map();
            feed::request_cheat(Cheat::RevealMap(next));
            st.set_status(if next { "Reveal Map: ON" } else { "Reveal Map: OFF" }, true);
        }
        ItemAction::TeleportWaypoint => {
            feed::request_cheat(Cheat::TeleportWaypoint);
            st.set_status("Teleporting to GPS waypoint", true);
        }
        ItemAction::TeleportFreeCam => {
            feed::request_cheat(Cheat::TeleportToFreeCam);
            st.set_status("Teleported to Free-Cam", true);
        }

        // Vehicles
        ItemAction::WarpInSpawnToggle => {
            st.warp_into_vehicle = !st.warp_into_vehicle;
        }
        ItemAction::SpawnVehicle(hash) => {
            feed::request_cheat(Cheat::SpawnVehicle { hash, warp_in: st.warp_into_vehicle });
            st.set_status(format!("Spawning {}", item.label), true);
        }
        ItemAction::RepairVehicle => {
            feed::request_cheat(Cheat::RepairVehicle);
            st.set_status("Vehicle repaired", true);
        }
        ItemAction::FlipVehicle => {
            feed::request_cheat(Cheat::FlipVehicle);
            st.set_status("Vehicle flipped upright", true);
        }
        ItemAction::VehicleGodMode => {
            let next = !feed::vehicle_god_mode();
            feed::request_cheat(Cheat::VehicleGodMode(next));
            st.set_status(if next { "Vehicle God Mode: ON" } else { "Vehicle God Mode: OFF" }, true);
        }
        ItemAction::NoVehicleTracker => {
            let next = !feed::no_vehicle_tracker();
            feed::request_cheat(Cheat::NoVehicleTracker(next));
            st.set_status(if next { "No GPS Tracker: ON" } else { "No GPS Tracker: OFF" }, true);
        }
        ItemAction::VehicleBoost => {
            feed::request_cheat(Cheat::VehicleBoost);
            st.set_status("Rocket boost fired", true);
        }
        ItemAction::VehicleSuperBrake => {
            feed::request_cheat(Cheat::VehicleSuperBrake);
            st.set_status("Super brake applied", true);
        }
        ItemAction::VehicleJump => {
            feed::request_cheat(Cheat::VehicleJump);
            st.set_status("Vehicle jump", true);
        }
        ItemAction::WarpIntoLastVehicle => {
            feed::request_cheat(Cheat::WarpIntoLastVehicle);
            st.set_status("Warped into last vehicle", true);
        }
        ItemAction::DeleteVehicle => {
            feed::request_cheat(Cheat::DeleteVehicle);
            st.set_status("Vehicle deleted", true);
        }

        // Weapons
        ItemAction::InfiniteAmmo => {
            let next = !feed::infinite_ammo();
            feed::request_cheat(Cheat::InfiniteAmmo(next));
            st.set_status(if next { "Infinite Ammo: ON" } else { "Infinite Ammo: OFF" }, true);
        }
        ItemAction::AutoEquipToggle => {
            st.auto_equip_weapon = !st.auto_equip_weapon;
        }
        ItemAction::GiveWeapon(hash) => {
            feed::request_cheat(Cheat::GiveWeapon { hash, equip: st.auto_equip_weapon });
            st.set_status(format!("Gave {}", item.label), true);
        }

        // World
        ItemAction::LockWeatherToggle => {
            st.lock_weather = !st.lock_weather;
        }
        ItemAction::ClearWeatherOverride => {
            feed::request_cheat(Cheat::ClearWeatherOverride);
            st.set_status("Dynamic weather resumed", true);
        }
        ItemAction::NextWeather => {
            feed::request_cheat(Cheat::NextWeather);
            st.set_status("Switched to next weather", true);
        }
        ItemAction::SetWeather(index) => {
            feed::request_cheat(Cheat::SetWeather { index, lock: st.lock_weather });
            let suffix = if st.lock_weather { " (locked)" } else { "" };
            st.set_status(format!("Weather: {}{suffix}", item.label), true);
        }
        ItemAction::SnowMode => {
            let next = cycle_index(usize::from(feed::snow_mode()), 4, step) as u8;
            feed::request_cheat(Cheat::SetSnow(next));
            st.set_status(format!("Snow: {}", SNOW_LABELS[usize::from(next)]), true);
        }
        ItemAction::HourStep => {
            if delta != 0 {
                st.hour_cursor = cycle_index(usize::from(st.hour_cursor), 24, delta) as u8;
            }
            feed::request_cheat(Cheat::SetHour(st.hour_cursor));
            st.set_status(format!("Time set to {:02}:00", st.hour_cursor), true);
        }
        ItemAction::FreezeTime => {
            let next = !feed::freeze_time();
            feed::request_cheat(Cheat::FreezeTime(next));
            st.set_status(if next { "Clock frozen" } else { "Clock resumed" }, true);
        }
        ItemAction::TimeScaleStep => {
            let idx = cycle_index(current_time_scale_idx(), TIME_SCALE_STEPS.len(), step);
            let (val, label) = TIME_SCALE_STEPS[idx];
            feed::request_cheat(Cheat::SetTimeScale(val.to_bits()));
            st.set_status(format!("Game Speed: {label}"), true);
        }
        ItemAction::GravityStep => {
            let idx = cycle_index(current_gravity_idx(), GRAVITY_STEPS.len(), step);
            let (gz, label) = GRAVITY_STEPS[idx];
            feed::request_cheat(Cheat::SetGravity(gz.to_bits()));
            st.set_status(format!("Gravity: {label}"), true);
        }
        ItemAction::CityBlackout => {
            let next = !feed::city_blackout();
            feed::request_cheat(Cheat::CityBlackout(next));
            st.set_status(if next { "City Blackout: ON" } else { "City Blackout: OFF" }, true);
        }
        ItemAction::LightningFlash => {
            feed::request_cheat(Cheat::ForceLightning(false));
            st.set_status("Lightning flash triggered", true);
        }
        ItemAction::LightningBolt => {
            feed::request_cheat(Cheat::ForceLightning(true));
            st.set_status("Lightning bolt triggered", true);
        }

        // NPCs
        ItemAction::SpawnPed(hash) => {
            feed::request_cheat(Cheat::SpawnPed { hash });
            st.set_status(format!("Spawning NPC {}", item.label), true);
        }
        ItemAction::DeleteLastPed => {
            feed::request_cheat(Cheat::DeleteLastPed);
            st.set_status("Deleted last spawned NPC", true);
        }

        // Wardrobe
        ItemAction::EquipOutfit(hash) => {
            if delta < 0 {
                feed::request_cheat(Cheat::RemoveClothing { hash, is_outfit: true });
                st.set_status(format!("Removed {}", item.label), true);
            } else {
                feed::request_cheat(Cheat::EquipClothing { hash, is_outfit: true });
                st.set_status(format!("Equipped {}", item.label), true);
            }
        }
        ItemAction::EquipClothing(hash) => {
            if delta < 0 {
                feed::request_cheat(Cheat::RemoveClothing { hash, is_outfit: false });
                st.set_status(format!("Removed {}", item.label), true);
            } else {
                feed::request_cheat(Cheat::EquipClothing { hash, is_outfit: false });
                st.set_status(format!("Equipped {}", item.label), true);
            }
        }
        ItemAction::RefreshCatalogs => {
            feed::request_cheat(Cheat::RefreshCatalogs);
            st.set_status("Refreshing live catalogs…", true);
        }

        // Visuals & Camera
        ItemAction::FreeCam => {
            let next = !feed::freecam_enabled();
            feed::request_cheat(Cheat::FreeCam(next));
            st.set_status(if next { "Free-Cam: ON" } else { "Free-Cam: OFF" }, true);
        }
        ItemAction::FovStep => {
            let idx = cycle_index(current_fov_idx(), FOV_STEPS.len(), step);
            let (fov, label) = FOV_STEPS[idx];
            feed::set_camera_fov_override(fov);
            st.set_status(format!("Camera FOV: {label}"), true);
        }
        ItemAction::VisualModeStep => {
            let idx = cycle_index(current_visual_mode_idx(), VISUAL_MODE_STEPS.len(), step);
            let (hash, label) = VISUAL_MODE_STEPS[idx];
            feed::request_cheat(Cheat::SetVisualMode { hash });
            st.set_status(format!("Visual Filter: {label}"), true);
        }
        ItemAction::Vignette => {
            let next = !crate::live::VIGNETTE.get();
            crate::live::VIGNETTE.set(next);
            super::save("vignette", if next { "1" } else { "0" });
            feed::notify_postfx(next, crate::live::DOF.get());
            st.set_status(if next { "Vignette: ON" } else { "Vignette: OFF" }, true);
        }
        ItemAction::DepthOfField => {
            let next = !crate::live::DOF.get();
            crate::live::DOF.set(next);
            super::save("dof", if next { "1" } else { "0" });
            feed::notify_postfx(crate::live::VIGNETTE.get(), next);
            st.set_status(if next { "Depth of Field: ON" } else { "Depth of Field: OFF" }, true);
        }

        // Quick Settings
        ItemAction::HwRayTracing => {
            #[cfg(windows)]
            {
                let next = !crate::hwrt::live_enabled();
                crate::live::HW_RT.set(next);
                crate::hwrt::apply_live();
                st.set_status(if next { "Hardware Ray Tracing: ON" } else { "Hardware Ray Tracing: PAUSED" }, true);
            }
        }
        ItemAction::FpsCapStep => {
            let idx = cycle_index(current_fps_step_idx(), FPS_STEPS.len(), step);
            let (opt_ms, label) = FPS_STEPS[idx];
            match opt_ms {
                None => {
                    crate::live::FRAME_INTERVAL_SET.set(false);
                    crate::frame::interval_changed();
                }
                Some(ms) => {
                    crate::live::FRAME_INTERVAL_SET.set(true);
                    crate::live::FRAME_INTERVAL_MS.set(ms);
                    crate::frame::interval_changed();
                }
            }
            st.set_status(format!("Framerate Cap: {label}"), true);
        }
        ItemAction::ShowF3Hud => {
            let next = !super::hud_shown();
            super::set_hud(next);
            st.set_status(if next { "F3 HUD: ON" } else { "F3 HUD: OFF" }, true);
        }
        ItemAction::ShowSpeedo => {
            let next = !super::speedo_enabled();
            super::set_speedo(next);
            st.set_status(if next { "Vehicle Speedometer: ON" } else { "Vehicle Speedometer: OFF" }, true);
        }
        ItemAction::SpeedoUnitStep => {
            let next = !super::speedo_metric();
            super::set_speedo_metric(next);
            st.set_status(if next { "Speedo Units: KM/H" } else { "Speedo Units: MPH" }, true);
        }

        // Mods (next start): the saved selection, never a live load/unload.
        ItemAction::ToggleMod(index) => {
            let entries = modset::report().entries;
            if let Some(entry) = entries.get(index).filter(|entry| entry.available) {
                match modset::toggle(&entry.path) {
                    Ok(enabled) => {
                        modset::refresh(true);
                        st.set_status(
                            if enabled {
                                "Mod enabled for the next start"
                            } else {
                                "Mod disabled for the next start"
                            },
                            true,
                        );
                    }
                    Err(error) => st.set_status(format!("Mods: {error}"), false),
                }
            }
        }
        ItemAction::RefreshMods => {
            let changed = modset::refresh(true);
            st.set_status(
                if changed {
                    "Mods folders re-read: the list changed"
                } else {
                    "Mods folders re-read"
                },
                true,
            );
        }

        // Global reset
        ItemAction::ResetAllCheats => {
            reset_all_cheats();
            st.set_status("All active cheats reset", true);
        }
    }
}

fn reset_all_cheats() {
    if feed::god_mode() {
        feed::request_cheat(Cheat::GodMode(false));
    }
    if feed::fortified_health() {
        feed::request_cheat(Cheat::FortifiedHealth(false));
    }
    if feed::invisible() {
        feed::request_cheat(Cheat::Invisible(false));
    }
    if feed::super_jump() > 0 {
        feed::request_cheat(Cheat::SuperJump(0));
    }
    if feed::never_wanted() {
        feed::request_cheat(Cheat::NeverWanted(false));
    }
    if feed::six_star_unlock() {
        feed::request_cheat(Cheat::UnlockSixStar(false));
    }
    if feed::infinite_ammo() {
        feed::request_cheat(Cheat::InfiniteAmmo(false));
    }
    if feed::infinite_stamina() {
        feed::request_cheat(Cheat::InfiniteStamina(false));
    }
    if feed::vehicle_god_mode() {
        feed::request_cheat(Cheat::VehicleGodMode(false));
    }
    if feed::no_vehicle_tracker() {
        feed::request_cheat(Cheat::NoVehicleTracker(false));
    }
    if feed::snow_mode() > 0 {
        feed::request_cheat(Cheat::SetSnow(0));
    }
    if feed::city_blackout() {
        feed::request_cheat(Cheat::CityBlackout(false));
    }
    if feed::freeze_time() {
        feed::request_cheat(Cheat::FreezeTime(false));
    }
    if feed::reveal_map() {
        feed::request_cheat(Cheat::RevealMap(false));
    }
    if (feed::time_scale() - 1.0).abs() > 0.02 {
        feed::request_cheat(Cheat::SetTimeScale(1.0_f32.to_bits()));
    }
    if (feed::gravity() - (-9.8)).abs() > 0.05 {
        feed::request_cheat(Cheat::SetGravity((-9.8_f32).to_bits()));
    }
    if feed::visual_mode_hash() != 0 {
        feed::request_cheat(Cheat::SetVisualMode { hash: 0 });
    }
    if feed::freecam_enabled() {
        feed::request_cheat(Cheat::FreeCam(false));
    }
    if feed::camera_fov_override() > 0.0 {
        feed::set_camera_fov_override(0.0);
    }
}

/// Applies a controller navigation event synchronously.
/// Returns `true` if the Mod Menu is open after processing `nav`.
pub fn push_nav(nav: Nav) -> bool {
    if !is_enabled() {
        set_open(false);
        return false;
    }
    if nav == Nav::Toggle {
        let next = !is_open();
        set_open(next);
        return next;
    }
    if !is_open() {
        return false;
    }
    let still_open = with_state(|st| {
        let items = build_items(st);
        st.clamp_top(items.len());
        match nav {
            Nav::Up => {
                if !items.is_empty() {
                    let top = st.top_mut();
                    top.selected = if top.selected == 0 { items.len() - 1 } else { top.selected - 1 };
                    st.clamp_top(items.len());
                }
                true
            }
            Nav::Down => {
                if !items.is_empty() {
                    let top = st.top_mut();
                    top.selected = (top.selected + 1) % items.len();
                    st.clamp_top(items.len());
                }
                true
            }
            Nav::Left => {
                if let Some(item) = items.get(st.top().selected).cloned() {
                    apply_item(st, &item, -1);
                }
                true
            }
            Nav::Right => {
                if let Some(item) = items.get(st.top().selected).cloned() {
                    apply_item(st, &item, 1);
                }
                true
            }
            Nav::Confirm => {
                if let Some(item) = items.get(st.top().selected).cloned() {
                    apply_item(st, &item, 0);
                }
                true
            }
            Nav::Back => {
                if st.stack.len() > 1 {
                    st.stack.pop();
                    true
                } else {
                    false
                }
            }
            Nav::Toggle => unreachable!(),
        }
    });
    if !still_open {
        set_open(false);
    } else {
        bump_dirty();
    }
    still_open
}

// ============================================================================
// Tactical Slate Renderer (top-left floating GTA Mod Menu)
// ============================================================================

const fn rgba(r: u8, g: u8, b: u8, a: u8) -> Color32 {
    Color32::from_rgba_premultiplied(
        ((r as u16 * a as u16 + 127) / 255) as u8,
        ((g as u16 * a as u16 + 127) / 255) as u8,
        ((b as u16 * a as u16 + 127) / 255) as u8,
        a,
    )
}

const BG_PANEL: Color32 = rgba(11, 12, 15, 238);
const BG_ROW_ALT: Color32 = rgba(16, 19, 26, 234);
const BG_HEADER: Color32 = rgba(18, 21, 29, 248);
const BG_WELL: Color32 = rgba(9, 10, 13, 248);
const BG_DESC: Color32 = rgba(14, 17, 23, 242);

const BORDER_OUTER: Color32 = Color32::from_rgb(38, 44, 56);
const BORDER_SUBTLE: Color32 = Color32::from_rgb(28, 32, 42);

const TEXT: Color32 = Color32::from_rgb(238, 241, 246);
const SUBTEXT: Color32 = Color32::from_rgb(196, 203, 216);
const DIM: Color32 = Color32::from_rgb(138, 147, 166);
const FAINT: Color32 = Color32::from_rgb(92, 100, 117);

const AMBER: Color32 = Color32::from_rgb(240, 178, 58);
const AMBER_TEXT: Color32 = Color32::from_rgb(247, 195, 92);
const AMBER_ROW: Color32 = rgba(240, 178, 58, 40);
const AMBER_LINE: Color32 = rgba(240, 178, 58, 110);

const EMERALD: Color32 = Color32::from_rgb(75, 194, 123);
const EMERALD_SOFT: Color32 = rgba(75, 194, 123, 34);
const CORAL: Color32 = Color32::from_rgb(217, 76, 87);

/// Draws the top-left controller Mod Menu overlay when open.
pub(crate) fn draw(ctx: &egui::Context, _stats: &ui::Stats) {
    let (title, items, selected, scroll, bind_short, active_count) = with_state(|st| {
        let items = build_items(st);
        st.clamp_top(items.len());
        let top = st.top();
        (
            top.page.title(),
            items,
            top.selected,
            top.scroll,
            format_bind_short(bind_mask()),
            active_cheat_count(),
        )
    });
    let status_line = STATUS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .and_then(|(msg, ok, at)| (at.elapsed().as_secs_f32() < 4.0).then(|| (msg.clone(), *ok)));

    let total = items.len();
    let visible_end = (scroll + MAX_VISIBLE_ROWS).min(total);
    let visible = &items[scroll.min(total)..visible_end];
    let has_overflow = total > MAX_VISIBLE_ROWS;
    let desc_text = items.get(selected).map(|i| i.desc.as_str()).unwrap_or("");

    let width = 314.0;
    let header_h = 56.0;
    let subbar_h = 25.0;
    let row_h = 28.0;
    let list_h = (visible.len().max(1) as f32) * row_h;
    let scroll_bar_h = if has_overflow { 16.0 } else { 0.0 };
    let status_h = if status_line.is_some() { 22.0 } else { 0.0 };
    let desc_h = 40.0;
    let footer_h = 24.0;
    let total_h = header_h + subbar_h + list_h + scroll_bar_h + status_h + desc_h + footer_h;

    egui::Area::new(egui::Id::new("victory_controller_mod_menu"))
        .order(egui::Order::Foreground)
        .fixed_pos(pos2(24.0, 24.0))
        .interactable(false)
        .show(ctx, |ui| {
            let (rect, _) = ui.allocate_exact_size(vec2(width, total_h), egui::Sense::hover());
            let p = ui.painter();

            // Outer drop shadow & Tactical Slate obsidian body.
            let shadow_rect = rect.translate(vec2(0.0, 6.0)).expand(2.0);
            p.rect_filled(shadow_rect, CornerRadius::same(4), rgba(0, 0, 0, 120));
            p.rect_filled(rect, CornerRadius::same(2), BG_PANEL);

            // 1. Header Banner
            let header_rect = Rect::from_min_size(rect.min, vec2(width, header_h));
            p.rect_filled(header_rect, CornerRadius { nw: 2, ne: 2, sw: 0, se: 0 }, BG_HEADER);

            // Subtle architectural diagonal lines in header right corner.
            for i in 0..4 {
                let offset = i as f32 * 12.0;
                p.line_segment(
                    [
                        pos2(header_rect.right() - 62.0 + offset, header_rect.top()),
                        pos2(header_rect.right() - 28.0 + offset, header_rect.bottom()),
                    ],
                    Stroke::new(1.0_f32, rgba(240, 178, 58, 16)),
                );
            }

            // Crisp 2.5px Vice Amber top accent bar.
            p.rect_filled(
                Rect::from_min_size(header_rect.min, vec2(width, 2.5)),
                CornerRadius::ZERO,
                AMBER,
            );

            // Title + subtitle inside header.
            p.text(
                pos2(header_rect.left() + 14.0, header_rect.top() + 21.0),
                Align2::LEFT_CENTER,
                "REVICTORY",
                FontId::proportional(17.5),
                TEXT,
            );
            p.text(
                pos2(header_rect.left() + 14.0, header_rect.top() + 41.0),
                Align2::LEFT_CENTER,
                "CONTROLLER MOD MENU",
                FontId::proportional(9.5),
                AMBER_TEXT,
            );

            // Right-side active cheats badge in header.
            if active_count > 0 {
                let pill_text = format!("{active_count} ACTIVE");
                let pill_rect = Rect::from_min_size(
                    pos2(header_rect.right() - 78.0, header_rect.center().y - 10.0),
                    vec2(66.0, 20.0),
                );
                p.rect_filled(pill_rect, CornerRadius::same(2), EMERALD_SOFT);
                p.rect_stroke(pill_rect, CornerRadius::same(2), Stroke::new(1.0_f32, rgba(75, 194, 123, 120)), StrokeKind::Inside);
                p.text(pill_rect.center(), Align2::CENTER_CENTER, pill_text, FontId::proportional(9.5), EMERALD);
            } else {
                let pill_rect = Rect::from_min_size(
                    pos2(header_rect.right() - 64.0, header_rect.center().y - 9.5),
                    vec2(52.0, 19.0),
                );
                p.rect_filled(pill_rect, CornerRadius::same(2), rgba(240, 178, 58, 22));
                p.rect_stroke(pill_rect, CornerRadius::same(2), Stroke::new(1.0_f32, rgba(240, 178, 58, 80)), StrokeKind::Inside);
                p.text(pill_rect.center(), Align2::CENTER_CENTER, "PAD", FontId::proportional(9.5), AMBER_TEXT);
            }

            // 2. Sub-header breadcrumb + counter bar (`MAIN MENU` / `3 / 9`).
            let sub_rect = Rect::from_min_size(pos2(rect.left(), header_rect.bottom()), vec2(width, subbar_h));
            p.rect_filled(sub_rect, CornerRadius::ZERO, BG_WELL);
            p.line_segment([sub_rect.left_top(), sub_rect.right_top()], Stroke::new(1.0_f32, BORDER_OUTER));
            p.line_segment([sub_rect.left_bottom(), sub_rect.right_bottom()], Stroke::new(1.0_f32, BORDER_OUTER));

            p.text(
                pos2(sub_rect.left() + 12.0, sub_rect.center().y),
                Align2::LEFT_CENTER,
                &title,
                FontId::proportional(10.5),
                AMBER_TEXT,
            );
            let counter = if total == 0 {
                "0 / 0".to_owned()
            } else {
                format!("{} / {}", selected + 1, total)
            };
            p.text(
                pos2(sub_rect.right() - 12.0, sub_rect.center().y),
                Align2::RIGHT_CENTER,
                counter,
                FontId::monospace(10.5),
                DIM,
            );

            // 3. Item rows
            let mut y = sub_rect.bottom();
            for (offset, item) in visible.iter().enumerate() {
                let idx = scroll + offset;
                let is_sel = idx == selected;
                let row_rect = Rect::from_min_size(pos2(rect.left(), y), vec2(width, row_h));

                let fill = if is_sel {
                    AMBER_ROW
                } else if offset % 2 == 1 {
                    BG_ROW_ALT
                } else {
                    BG_PANEL
                };
                p.rect_filled(row_rect, CornerRadius::ZERO, fill);

                if is_sel {
                    // Crisp Vice Amber active left bar + top/bottom hairlines.
                    p.rect_filled(
                        Rect::from_min_size(row_rect.min, vec2(3.0, row_h)),
                        CornerRadius::ZERO,
                        AMBER,
                    );
                    p.line_segment([row_rect.left_top(), row_rect.right_top()], Stroke::new(1.0_f32, AMBER_LINE));
                    p.line_segment([row_rect.left_bottom(), row_rect.right_bottom()], Stroke::new(1.0_f32, AMBER_LINE));
                } else if offset > 0 {
                    p.line_segment(
                        [pos2(row_rect.left() + 10.0, row_rect.top()), pos2(row_rect.right() - 10.0, row_rect.top())],
                        Stroke::new(0.5_f32, BORDER_SUBTLE),
                    );
                }

                // Left label (truncate gracefully if very long).
                let label_color = if is_sel { TEXT } else { SUBTEXT };
                let label_text = truncate_label(&item.label, 28);
                p.text(
                    pos2(row_rect.left() + 12.0, row_rect.center().y),
                    Align2::LEFT_CENTER,
                    label_text,
                    FontId::proportional(if is_sel { 12.5 } else { 12.0 }),
                    label_color,
                );

                // Right-side indicator per item kind.
                let rx = row_rect.right() - 12.0;
                let cy = row_rect.center().y;
                match &item.kind {
                    ItemKind::Submenu { badge, .. } => {
                        p.text(
                            pos2(rx, cy),
                            Align2::RIGHT_CENTER,
                            "›",
                            FontId::proportional(15.0),
                            if is_sel { AMBER_TEXT } else { DIM },
                        );
                        if let Some(b) = badge {
                            p.text(
                                pos2(rx - 14.0, cy),
                                Align2::RIGHT_CENTER,
                                truncate_label(b, 12),
                                FontId::monospace(10.0),
                                if is_sel { SUBTEXT } else { FAINT },
                            );
                        }
                    }
                    ItemKind::Toggle { on } => {
                        let pill_w = 42.0;
                        let pill_h = 17.0;
                        let pill = Rect::from_min_size(pos2(rx - pill_w, cy - pill_h * 0.5), vec2(pill_w, pill_h));
                        if *on {
                            p.rect_filled(pill, CornerRadius::same(2), EMERALD_SOFT);
                            p.rect_stroke(pill, CornerRadius::same(2), Stroke::new(1.0_f32, rgba(75, 194, 123, 130)), StrokeKind::Inside);
                            p.circle_filled(pos2(pill.left() + 8.5, cy), 3.0, EMERALD);
                            p.text(pos2(pill.right() - 6.0, cy), Align2::RIGHT_CENTER, "ON", FontId::proportional(9.5), EMERALD);
                        } else {
                            p.rect_filled(pill, CornerRadius::same(2), BG_WELL);
                            p.rect_stroke(pill, CornerRadius::same(2), Stroke::new(1.0_f32, BORDER_OUTER), StrokeKind::Inside);
                            p.circle_filled(pos2(pill.left() + 8.5, cy), 2.8, FAINT);
                            p.text(pos2(pill.right() - 5.5, cy), Align2::RIGHT_CENTER, "OFF", FontId::proportional(9.5), FAINT);
                        }
                    }
                    ItemKind::Stepper { value } => {
                        let text = format!("◀  {}  ▶", truncate_label(value, 16));
                        p.text(
                            pos2(rx, cy),
                            Align2::RIGHT_CENTER,
                            text,
                            FontId::proportional(11.0),
                            if is_sel { AMBER_TEXT } else { DIM },
                        );
                    }
                    ItemKind::Info { value } => {
                        if !value.is_empty() {
                            p.text(
                                pos2(rx, cy),
                                Align2::RIGHT_CENTER,
                                value,
                                FontId::monospace(10.0),
                                if is_sel { EMERALD } else { DIM },
                            );
                        }
                    }
                    ItemKind::Action => {
                        if is_sel {
                            p.text(
                                pos2(rx, cy),
                                Align2::RIGHT_CENTER,
                                "A",
                                FontId::monospace(10.0),
                                AMBER_TEXT,
                            );
                        }
                    }
                }

                y += row_h;
            }

            // 4. Optional scroll overflow indicator bar (matches GTA NativeUI / Director Mode).
            if has_overflow {
                let sb_rect = Rect::from_min_size(pos2(rect.left(), y), vec2(width, scroll_bar_h));
                p.rect_filled(sb_rect, CornerRadius::ZERO, BG_WELL);
                p.line_segment([sb_rect.left_top(), sb_rect.right_top()], Stroke::new(1.0_f32, BORDER_SUBTLE));
                let can_up = scroll > 0;
                let can_down = scroll + MAX_VISIBLE_ROWS < total;
                p.text(
                    pos2(sb_rect.center().x - 8.0, sb_rect.center().y),
                    Align2::CENTER_CENTER,
                    "▲",
                    FontId::proportional(9.0),
                    if can_up { AMBER_TEXT } else { FAINT },
                );
                p.text(
                    pos2(sb_rect.center().x + 8.0, sb_rect.center().y),
                    Align2::CENTER_CENTER,
                    "▼",
                    FontId::proportional(9.0),
                    if can_down { AMBER_TEXT } else { FAINT },
                );
                y += scroll_bar_h;
            }

            // 5. Optional transient feedback toast line.
            if let Some((msg, ok)) = &status_line {
                let st_rect = Rect::from_min_size(pos2(rect.left(), y), vec2(width, status_h));
                p.rect_filled(st_rect, CornerRadius::ZERO, BG_WELL);
                p.line_segment([st_rect.left_top(), st_rect.right_top()], Stroke::new(1.0_f32, BORDER_SUBTLE));
                let color = if *ok { EMERALD } else { CORAL };
                p.text(
                    pos2(st_rect.left() + 12.0, st_rect.center().y),
                    Align2::LEFT_CENTER,
                    format!("• {}", truncate_label(msg, 42)),
                    FontId::proportional(10.5),
                    color,
                );
                y += status_h;
            }

            // 6. Footer description box.
            let desc_rect = Rect::from_min_size(pos2(rect.left(), y), vec2(width, desc_h));
            p.rect_filled(desc_rect, CornerRadius::ZERO, BG_DESC);
            p.line_segment([desc_rect.left_top(), desc_rect.right_top()], Stroke::new(1.0_f32, BORDER_OUTER));
            let galley = p.layout(desc_text.to_owned(), FontId::proportional(10.5), SUBTEXT, width - 24.0);
            p.galley(pos2(desc_rect.left() + 12.0, desc_rect.top() + 7.0), galley, SUBTEXT);
            y += desc_h;

            // 7. Compact controller legend strip.
            let foot_rect = Rect::from_min_size(pos2(rect.left(), y), vec2(width, footer_h));
            p.rect_filled(foot_rect, CornerRadius { nw: 0, ne: 0, sw: 2, se: 2 }, BG_WELL);
            p.line_segment([foot_rect.left_top(), foot_rect.right_top()], Stroke::new(1.0_f32, BORDER_SUBTLE));
            let legend = format!("A Select  ·  B Back  ·  ▲▼◀▶ Nav  ·  {bind_short} Close");
            p.text(
                Pos2::new(foot_rect.center().x, foot_rect.center().y),
                Align2::CENTER_CENTER,
                legend,
                FontId::proportional(9.5),
                DIM,
            );

            // Outer crisp architectural hairline border.
            p.rect_stroke(rect, CornerRadius::same(2), Stroke::new(1.0_f32, BORDER_OUTER), StrokeKind::Inside);
        });
}

fn truncate_label(s: &str, max_chars: usize) -> String {
    let mut chars = s.chars();
    let taken: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{taken}…")
    } else {
        taken
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bind_format_and_parse_roundtrip() {
        assert_eq!(format_bind(btn::DEFAULT_TOGGLE), "LB + D-Pad Right");
        assert_eq!(format_bind(btn::LB | btn::RB), "LB + RB");
        assert_eq!(format_bind(btn::VIEW), "View");
        assert_eq!(format_bind(0), "Unbound");
        assert_eq!(parse_bind("0x0600"), Some(btn::DEFAULT_TOGGLE));
        assert_eq!(parse_bind("1536"), Some(btn::DEFAULT_TOGGLE));
        assert_eq!(parse_bind("0"), None);
        assert_eq!(parse_bind("bogus"), None);
    }

    #[test]
    fn bind_capture_supports_single_button_and_two_button_combo() {
        let prev = bind_mask();

        // Single button: must wait for release first if already held.
        start_bind_capture();
        assert!(is_capturing_bind());
        assert!(!feed_bind_capture(btn::A)); // still waiting for clear
        assert!(!feed_bind_capture(0)); // cleared
        assert!(!feed_bind_capture(btn::VIEW)); // pressed View
        assert_eq!(bind_capture_preview(), btn::VIEW);
        assert!(feed_bind_capture(0)); // released -> committed!
        assert!(!is_capturing_bind());
        assert_eq!(bind_mask(), btn::VIEW);

        // Two-button combo: hold LB, press RB, release RB, release LB -> commits LB | RB.
        start_bind_capture();
        assert!(!feed_bind_capture(0));
        assert!(!feed_bind_capture(btn::LB));
        assert!(!feed_bind_capture(btn::LB | btn::RB));
        // A 3rd button is ignored to keep combos to 2 buttons.
        assert!(!feed_bind_capture(btn::LB | btn::RB | btn::X));
        assert_eq!(bind_capture_preview(), btn::LB | btn::RB);
        assert!(!feed_bind_capture(btn::LB)); // still holding LB
        assert!(feed_bind_capture(0)); // all released -> committed!
        assert_eq!(bind_mask(), btn::LB | btn::RB);

        // Restore previous mask.
        BIND_MASK.store(prev, Ordering::Relaxed);
    }

    #[test]
    fn navigation_stack_and_scrolling_work() {
        ENABLED.store(true, Ordering::Relaxed);
        set_open(true);
        with_state(|st| *st = ModMenuState::default());

        assert!(is_open());
        // Up from 0 wraps to last item on Root.
        assert!(push_nav(Nav::Up));
        let root_len = with_state(|st| build_items(st).len());
        assert_eq!(with_state(|st| st.top().selected), root_len - 1);

        // Down wraps back to 0 ("Player").
        assert!(push_nav(Nav::Down));
        assert_eq!(with_state(|st| st.top().selected), 0);

        // Confirm enters Player submenu.
        assert!(push_nav(Nav::Confirm));
        assert_eq!(with_state(|st| st.top().page.clone()), Page::Player);
        assert_eq!(with_state(|st| st.stack.len()), 2);

        // Back pops to Root.
        assert!(push_nav(Nav::Back));
        assert_eq!(with_state(|st| st.top().page.clone()), Page::Root);
        assert!(is_open());

        // Back at Root closes the menu.
        assert!(!push_nav(Nav::Back));
        assert!(!is_open());
    }

    #[test]
    fn draw_smoke_renders_root_and_submenus() {
        ENABLED.store(true, Ordering::Relaxed);
        set_open(true);
        with_state(|st| *st = ModMenuState::default());

        let ctx = egui::Context::default();
        let stats = ui::Stats::default();
        let raw = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1920.0, 1080.0))),
            ..Default::default()
        };
        let out = ctx.run(raw.clone(), |ctx| draw(ctx, &stats));
        assert!(!out.shapes.is_empty(), "root mod menu must emit shapes");

        // Enter Player submenu (which overflows 11 rows) and verify scroll bar + render.
        push_nav(Nav::Confirm);
        for _ in 0..12 {
            push_nav(Nav::Down);
        }
        let out2 = ctx.run(raw, |ctx| draw(ctx, &stats));
        assert!(!out2.shapes.is_empty(), "player submenu must emit shapes");

        set_open(false);
    }
}
