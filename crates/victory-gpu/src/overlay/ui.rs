//! What the overlay shows:
//! - **F3 HUD:** Tactical Slate **Frameless** micro-meters by default (crisp
//!   drop-shadow monospace telemetry with sharp left accent ticks and an amber
//!   sparkline over the game frame — zero card clutter), plus selectable
//!   Compact Bar, Telemetry Card, and Compact Badge styles, corner anchor,
//!   opacity, metric toggles, and persistent open/closed visibility saved in
//!   `overlay.txt`.
//! - **F1 Menu:** Sharp matte obsidian **Tactical Slate** side drawer so the
//!   live game world remains visible on the right while tweaking Display,
//!   Graphics, Overlay, and opt-in Cheats, Tunables, and Dev tabs.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

use egui::epaint::{CornerRadius, Mesh, Shadow};
use egui::{Align, Align2, Color32, FontId, Key, Layout, Margin, Pos2, Rect, RichText, Sense, Stroke, StrokeKind, pos2, vec2};

use super::feed::TitleKnob;
use crate::live::{Entry, HudCorner, HudStyle, Kind, MenuLayout};

/// egui has a text field's keyboard focus (Esc is then its, not the menu's).
static WANTS_KEYBOARD: AtomicBool = AtomicBool::new(false);

pub(crate) fn wants_keyboard() -> bool {
    WANTS_KEYBOARD.load(Relaxed)
}

pub(crate) fn set_wants_keyboard(wants: bool) {
    WANTS_KEYBOARD.store(wants, Relaxed);
}

/// The seconds of frames the graph shows.
pub(crate) const GRAPH_SECONDS: f32 = 10.0;

/// Const-friendly unmultiplied-to-premultiplied RGBA color constructor.
const fn rgba(r: u8, g: u8, b: u8, a: u8) -> Color32 {
    let a16 = a as u16;
    Color32::from_rgba_premultiplied(
        ((r as u16 * a16 + 127) / 255) as u8,
        ((g as u16 * a16 + 127) / 255) as u8,
        ((b as u16 * a16 + 127) / 255) as u8,
        a,
    )
}

fn rgba_f(r: u8, g: u8, b: u8, alpha: f32) -> Color32 {
    rgba(r, g, b, (alpha.clamp(0.0, 1.0) * 255.0).round() as u8)
}

const fn white_alpha(alpha: u8) -> Color32 {
    rgba(255, 255, 255, alpha)
}

// ============================================================================
// Tactical Slate Palette (matte obsidian + architectural hairlines + Vice Amber)
// ============================================================================
const GLASS_PANEL: Color32 = rgba(18, 21, 29, 236);
const GLASS_PANEL_HOVER: Color32 = rgba(25, 29, 40, 245);
const GLASS_WELL: Color32 = rgba(9, 10, 13, 244);
const GLASS_POPUP: Color32 = rgba(13, 15, 20, 252);
const HUD_SCRIM_DARK: Color32 = rgba(11, 12, 15, 238);

const BORDER_GLASS: Color32 = Color32::from_rgb(38, 44, 56);
const BORDER_SUBTLE: Color32 = Color32::from_rgb(28, 32, 42);
const BORDER_HOVER: Color32 = Color32::from_rgb(56, 64, 82);

const INK_DARK: Color32 = Color32::from_rgb(11, 12, 15);
const TEXT: Color32 = Color32::from_rgb(238, 241, 246);
const SUBTEXT: Color32 = Color32::from_rgb(196, 203, 216);
const DIM: Color32 = Color32::from_rgb(138, 147, 166);
const FAINT: Color32 = Color32::from_rgb(92, 100, 117);

// Disciplined Vice Amber accent & semantic telemetry colors.
const ROSE: Color32 = Color32::from_rgb(240, 178, 58);
const ROSE_TEXT: Color32 = Color32::from_rgb(247, 195, 92);
const ROSE_SOFT: Color32 = rgba(240, 178, 58, 34);
const ROSE_BORDER: Color32 = rgba(240, 178, 58, 135);
const ORANGE: Color32 = Color32::from_rgb(235, 140, 62);
const TEAL: Color32 = Color32::from_rgb(75, 194, 123);
const TEAL_SOFT: Color32 = rgba(75, 194, 123, 32);
const AMBER: Color32 = Color32::from_rgb(240, 178, 58);
const BAD: Color32 = Color32::from_rgb(217, 76, 87);
const BLUE_ACCENT: Color32 = Color32::from_rgb(111, 168, 232);
const VIOLET_ACCENT: Color32 = Color32::from_rgb(163, 139, 230);

/// Framerate cap presets for the unified Display -> Framerate Cap dropdown.
pub(crate) const FPS_CAP_PRESETS: [(&str, f32); 9] = [
    ("30 FPS  (33.3 ms)", 33.333),
    ("40 FPS  (25.0 ms)", 25.0),
    ("45 FPS  (22.2 ms)", 22.222),
    ("60 FPS  (16.7 ms)", 16.667),
    ("72 FPS  (13.9 ms)", 13.889),
    ("90 FPS  (11.1 ms)", 11.111),
    ("120 FPS  (8.3 ms)", 8.333),
    ("144 FPS  (6.9 ms)", 6.944),
    ("Uncapped", 0.0),
];

/// Returns the short display label for the currently active frame cap.
pub(crate) fn current_fps_cap_label(capped: bool, ms: f32) -> String {
    if !capped {
        return "Game Default (30 FPS)".to_owned();
    }
    if ms <= 0.05 {
        return "Uncapped".to_owned();
    }
    for (label, target_ms) in FPS_CAP_PRESETS {
        if target_ms > 0.0 && (ms - target_ms).abs() < 0.2 {
            return label.to_owned();
        }
    }
    format!("{:.0} FPS  ({ms:.1} ms)", 1000.0 / ms)
}

/// Short badge label for the drawer footer ("60 FPS cap" / "Uncapped").
fn short_fps_cap_badge(capped: bool, ms: f32) -> String {
    if !capped {
        return "Game Default".to_owned();
    }
    if ms <= 0.05 {
        return "Uncapped".to_owned();
    }
    format!("{:.0} FPS cap", (1000.0 / ms).round())
}

/// The overlay's look, put on a context once.
pub(crate) fn apply_style(ctx: &egui::Context) {
    use egui::TextStyle;
    ctx.set_visuals(egui::Visuals::dark());
    ctx.style_mut(|s| {
        s.text_styles.insert(TextStyle::Heading, FontId::proportional(17.0));
        s.text_styles.insert(TextStyle::Body, FontId::proportional(12.5));
        s.text_styles.insert(TextStyle::Button, FontId::proportional(12.0));
        s.text_styles.insert(TextStyle::Small, FontId::proportional(10.5));
        s.text_styles.insert(TextStyle::Monospace, FontId::monospace(11.0));
        let sp = &mut s.spacing;
        sp.item_spacing = vec2(8.0, 6.0);
        sp.button_padding = vec2(10.0, 5.0);
        sp.window_margin = Margin::same(0);
        sp.interact_size = vec2(32.0, 24.0);
        sp.slider_width = 148.0;
        sp.combo_width = 210.0;
        sp.icon_width = 14.0;
        sp.scroll.bar_width = 4.0;
        sp.scroll.floating = false;
        sp.scroll.foreground_color = false;

        let v = &mut s.visuals;
        v.window_fill = GLASS_POPUP;
        v.panel_fill = Color32::TRANSPARENT;
        v.window_stroke = Stroke::new(1.0f32, BORDER_GLASS);
        v.window_corner_radius = CornerRadius::same(2);
        v.menu_corner_radius = CornerRadius::same(2);
        v.window_shadow = Shadow { offset: [0, 8], blur: 20, spread: 0, color: Color32::from_black_alpha(190) };
        v.popup_shadow = Shadow { offset: [0, 8], blur: 18, spread: 0, color: Color32::from_black_alpha(200) };
        v.extreme_bg_color = GLASS_WELL;
        v.faint_bg_color = white_alpha(8);
        v.code_bg_color = white_alpha(12);
        v.hyperlink_color = ROSE_TEXT;
        v.selection.bg_fill = ROSE;
        v.selection.stroke = Stroke::new(1.0f32, INK_DARK);
        v.slider_trailing_fill = true;
        v.handle_shape = egui::style::HandleShape::Rect { aspect_ratio: 0.45 };

        let radius = CornerRadius::same(2);
        let w = &mut v.widgets;
        w.noninteractive.bg_fill = GLASS_PANEL;
        w.noninteractive.weak_bg_fill = GLASS_PANEL;
        w.noninteractive.bg_stroke = Stroke::new(1.0f32, BORDER_SUBTLE);
        w.noninteractive.fg_stroke = Stroke::new(1.0f32, TEXT);
        w.noninteractive.corner_radius = radius;

        w.inactive.bg_fill = GLASS_WELL;
        w.inactive.weak_bg_fill = GLASS_PANEL;
        w.inactive.bg_stroke = Stroke::new(1.0f32, BORDER_GLASS);
        w.inactive.fg_stroke = Stroke::new(1.0f32, TEXT);
        w.inactive.corner_radius = radius;

        w.hovered.bg_fill = GLASS_PANEL_HOVER;
        w.hovered.weak_bg_fill = GLASS_PANEL_HOVER;
        w.hovered.bg_stroke = Stroke::new(1.0f32, BORDER_HOVER);
        w.hovered.fg_stroke = Stroke::new(1.25f32, Color32::WHITE);
        w.hovered.corner_radius = radius;
        w.hovered.expansion = 0.0;

        w.active.bg_fill = ROSE;
        w.active.weak_bg_fill = ROSE;
        w.active.bg_stroke = Stroke::new(1.0f32, ROSE);
        w.active.fg_stroke = Stroke::new(1.5f32, INK_DARK);
        w.active.corner_radius = radius;
        w.active.expansion = 0.0;

        w.open = w.hovered;
        w.open.bg_fill = GLASS_WELL;
        w.open.bg_stroke = Stroke::new(1.0f32, ROSE_BORDER);
    });
}

/// The translator threads' numbers, per frame over the last second
/// (`crate::list::thin`).
#[derive(Clone, Copy, Default, Debug)]
pub(crate) struct Translators {
    pub(crate) calls: f64,
    pub(crate) ms: f64,
    pub(crate) lists: f64,
    pub(crate) abandoned: f64,
    pub(crate) late_lists: f64,
    pub(crate) late_ms: f64,
    pub(crate) latest_ms: f64,
}

/// Frame generation's rates over the last second (`crate::framegen`).
#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub(crate) struct Generation {
    /// Frames the swap chain presented, real and generated.
    pub(crate) presented_fps: f64,
    /// The game's own frames.
    pub(crate) real_fps: f64,
    /// `presented_fps` is the swap chain's count, not real frames times the
    /// share of them a frame was generated for.
    pub(crate) measured: bool,
    /// The share of real frames a frame was generated before.
    pub(crate) share: f64,
    /// The share of generated frames given the HUD-less picture (the
    /// title's UI kept out of interpolation).
    pub(crate) hudless: f64,
}

/// What the overlay shows, taken a few times a second.
#[derive(Clone, Default)]
pub(crate) struct Stats {
    pub(crate) fps: f64,
    pub(crate) frame_ms: f64,
    pub(crate) p90_ms: f64,
    pub(crate) low1_fps: f64,
    pub(crate) max_ms: f64,
    /// The card's busy share (percent) and the milliseconds that is a frame.
    pub(crate) card_busy: f64,
    pub(crate) card_ms: f64,
    /// The submitting thread's work per frame.
    pub(crate) submit_ms: f64,
    /// Copies and texture refreshes per frame (ms).
    pub(crate) copies_ms: f64,
    pub(crate) textures_ms: f64,
    /// Recording the title's lists into ours per frame, all threads
    /// (diagnostics builds: `crate::copystat`).
    pub(crate) record_ms: Option<f64>,
    pub(crate) draws: u64,
    pub(crate) dropped: u64,
    pub(crate) size: (u32, u32),
    pub(crate) gpu_name: String,
    pub(crate) cpu_name: String,
    pub(crate) cpu_pct: f32,
    /// The game process's own share of the processor (percent).
    pub(crate) cpu_game_pct: f32,
    pub(crate) cores_pct: Vec<f32>,
    /// Bytes. A failed query is `None`, not 0.
    pub(crate) vram_local: Option<(u64, u64)>,
    pub(crate) vram_reserved: Option<u64>,
    pub(crate) vram_dedicated: Option<u64>,
    pub(crate) vram_shared: Option<u64>,
    pub(crate) vram_parts: [u64; 4],
    pub(crate) vram_other: Option<u64>,
    /// Other processes on the same adapter: `(estimated_total_bytes, top_processes)`.
    pub(crate) vram_others: Option<(u64, Vec<(String, u64)>)>,
    pub(crate) commit: u64,
    /// Game process physical RAM in use (working set) and total installed RAM.
    pub(crate) ram_used: u64,
    pub(crate) ram_total: u64,
    /// The PC's free physical RAM, in bytes.
    pub(crate) ram_free: u64,
    pub(crate) commit_used: u64,
    pub(crate) commit_total: u64,
    pub(crate) translators: Option<Translators>,
    /// Slots, due, waiting for memory, partly uploaded, oldest due (frames);
    /// uploads and bytes since the start.
    pub(crate) texture_queue: [u64; 5],
    pub(crate) texture_uploads: (u64, u64),
    /// Being made; made, loaded, started early (since the start); by path
    /// (library, library recompiled, driver cache, fresh): count, us, longest
    /// us; shader cache hits and misses.
    pub(crate) pipelines_making: u64,
    pub(crate) pipelines: [u64; 3],
    pub(crate) pipeline_paths: [[u64; 3]; 4],
    pub(crate) shader_cache: (u64, u64),
    /// Our frame clock's interval and the title's (ms).
    pub(crate) interval_ms: Option<f64>,
    pub(crate) title_interval_ms: Option<f64>,
    /// Frame times (ms) and when (seconds since the overlay began).
    pub(crate) history: VecDeque<(f32, f32)>,
    pub(crate) now: f32,
    /// With FSR frame generation's swap chain: its rates (`fps` above is the
    /// game's frames).
    pub(crate) generation: Option<Generation>,
}

/// The frame rate the HUD shows big, and what it says under "FPS": the
/// presented frames while frames are generated (the game's below), else the
/// game's.
pub(crate) fn shown_rate(s: &Stats) -> (f64, Option<String>) {
    match s.generation {
        Some(g) if g.share > 0.0 => {
            let estimated = if g.measured { "" } else { " · est." };
            (g.presented_fps, Some(format!("real {:.0}{estimated}", g.real_fps)))
        }
        _ => (s.fps, None),
    }
}

/// What the menu asks the presenter to do.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Action {
    /// The counters to the log now.
    DumpCounters,
    /// The video memory's use to the log now.
    LogVideoMemory,
    /// The pipeline library saved now.
    SavePipelines,
    /// A frame recorded (`VICTORY_RECORD`'s trigger file).
    Record,
    /// Close the title's window, letting its own shutdown run.
    Quit,
    /// The same, then a new run (the exit code tells the launcher).
    Restart,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(crate) enum Tab {
    #[default]
    Display,
    Graphics,
    Overlay,
    Achievements,
    Cheats,
    Tunables,
    Dev,
}

const TABS: [(Tab, &str); 7] = [
    (Tab::Display, "Display"),
    (Tab::Graphics, "Graphics"),
    (Tab::Overlay, "Overlay"),
    (Tab::Achievements, "Achievements"),
    (Tab::Cheats, "Cheats"),
    (Tab::Tunables, "Tunables"),
    (Tab::Dev, "Dev"),
];

/// Tabs shown: player tabs (`Display`, `Graphics`, `Overlay`, `Achievements`),
/// plus opt-in `Cheats` and Dev (`Tunables`, `Dev`) tabs.
fn shown_tabs() -> impl Iterator<Item = (Tab, &'static str)> {
    let cheats = crate::live::CHEATS.get();
    let dev = crate::live::DEV_MODE.get();
    TABS.into_iter().filter(move |(t, _)| match t {
        Tab::Achievements => crate::achieve::enabled(),
        Tab::Cheats => cheats,
        Tab::Tunables | Tab::Dev => dev,
        _ => true,
    })
}

/// Bottom contextual hint content inside the side drawer.
#[derive(Clone, Default)]
struct InspectorInfo {
    title: String,
    body: String,
    reset_entry: Option<&'static str>,
}

/// The menu's own state between frames.
pub(crate) struct MenuState {
    pub(crate) tab: Tab,
    pub(crate) note: Option<(String, f32)>,
    /// The title's levels chosen and not applied yet.
    pub(crate) title_edits: Vec<(&'static str, u32)>,
    /// Kept for compatibility with existing callers.
    pub(crate) content_height: f32,
    /// The FSR upscaler chosen for the next start: profile (`off`,
    /// `quality`, `balanced`, `performance`) and version (`3`, `4`), read
    /// from the saved settings once.
    pub(crate) fsr_next: Option<(String, String)>,
    /// Optional filter on the Dev tab's launch variables list.
    pub(crate) env_filter: String,
    /// Last hovered or clicked item key on the active tab.
    pub(crate) selected_key: String,
    /// Tracks which tab `selected_key` belongs to so switching tabs resets cleanly.
    pub(crate) selected_tab: Tab,
    /// Last rendered inspector info so the bottom hint stays populated even when
    /// the pointer moves away from rows.
    last_inspector: InspectorInfo,
    // Cheats tab state
    veh_search: String,
    veh_class: String,
    veh_selected_hash: u64,
    veh_spawn_inside: bool,
    weap_search: String,
    weap_category: String,
    weap_selected_hash: u32,
    weap_equip_in_hand: bool,
    weather_lock: bool,
    clock_hour: u8,
    clock_minute: u8,
    time_scale_slider: f32,
    fov_slider: f32,
    wardrobe_mode_items: bool,
    wardrobe_category: String,
    wardrobe_search: String,
    wardrobe_selected_outfit: u32,
    wardrobe_selected_item: u32,
    cheats_catalog_requested: bool,
    // Tunables tab state
    tunable_search: String,
    tunable_selected_group: String,
    tunable_modified_only: bool,
    tunable_named_only: bool,
    tunable_auto_requested: bool,
    tunable_renaming_hash: Option<u32>,
    tunable_rename_buf: String,
}

impl Default for MenuState {
    fn default() -> Self {
        Self {
            tab: Tab::default(),
            note: None,
            title_edits: Vec::new(),
            content_height: 0.0,
            fsr_next: None,
            env_filter: String::new(),
            selected_key: String::new(),
            selected_tab: Tab::default(),
            last_inspector: InspectorInfo::default(),
            veh_search: String::new(),
            veh_class: String::new(),
            veh_selected_hash: 0,
            veh_spawn_inside: true,
            weap_search: String::new(),
            weap_category: String::new(),
            weap_selected_hash: 0,
            weap_equip_in_hand: true,
            weather_lock: false,
            clock_hour: 12,
            clock_minute: 0,
            time_scale_slider: 1.0,
            fov_slider: 65.0,
            wardrobe_mode_items: false,
            wardrobe_category: String::new(),
            wardrobe_search: String::new(),
            wardrobe_selected_outfit: 0,
            wardrobe_selected_item: 0,
            cheats_catalog_requested: false,
            tunable_search: String::new(),
            tunable_selected_group: String::new(),
            tunable_modified_only: false,
            tunable_named_only: false,
            tunable_auto_requested: false,
            tunable_renaming_hash: None,
            tunable_rename_buf: String::new(),
        }
    }
}

/// The FSR profiles the menu offers for the next start: saved value, label.
const FSR_PROFILES: [(&str, &str); 6] = [
    ("off", "Off (Console)"),
    ("native", "Native AA · 100%"),
    ("quality", "Quality · 1440p"),
    ("balanced", "Balanced · 1270p"),
    ("performance", "Performance · 1080p"),
    ("ultra-performance", "Ultra Perf · 720p"),
];
const FSR_VERSIONS: [(&str, &str); 2] = [("3", "FSR 3.1"), ("4", "FSR 4 (auto)")];

/// What the saved settings say for the next start (`fsr_profile`,
/// `fsr_version`), with the defaults (off, 3) for anything else.
pub(crate) fn fsr_next(profile: Option<&str>, version: Option<&str>) -> (String, String) {
    let pick = |v: Option<&str>, choices: &[(&str, &str)], default: &str| {
        let v = v.map(str::trim).unwrap_or(default);
        choices.iter().find(|(k, _)| *k == v).map_or(default, |(k, _)| *k).to_owned()
    };
    (pick(profile, &FSR_PROFILES, "off"), pick(version, &FSR_VERSIONS, "3"))
}

pub(crate) fn gib(bytes: u64) -> f64 {
    bytes as f64 / (1u64 << 30) as f64
}

fn gib_or(bytes: Option<u64>) -> String {
    bytes.map_or_else(|| "N/A".to_owned(), |b| format!("{:.1}", gib(b)))
}

/// The video memory lines: the process's use against the system's budget,
/// and the card's capacity and the shared memory used.
pub(crate) fn video_memory_lines(local: Option<(u64, u64)>, dedicated: Option<u64>, shared: Option<u64>) -> [String; 2] {
    [
        format!("{} of {} GiB budget", gib_or(local.map(|s| s.0)), gib_or(local.map(|s| s.1))),
        format!("capacity {} GiB · shared {} GiB", gib_or(dedicated), gib_or(shared)),
    ]
}

/// Good, so so, bad: for frames a second.
fn fps_color(fps: f64) -> Color32 {
    if fps >= 28.0 {
        TEAL
    } else if fps >= 18.0 {
        AMBER
    } else {
        BAD
    }
}

/// For a frame time (ms).
fn frame_color(ms: f32) -> Color32 {
    if ms <= 38.0 {
        TEAL
    } else if ms <= 72.0 {
        AMBER
    } else {
        BAD
    }
}

/// For a share that is worse as it grows (percent): warn and bad from.
fn share_color(pct: f64, warn: f64, bad: f64) -> Color32 {
    if pct >= bad {
        BAD
    } else if pct >= warn {
        AMBER
    } else {
        TEXT
    }
}

fn hairline(ui: &mut egui::Ui) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
    ui.painter().rect_filled(rect, 0.0, BORDER_SUBTLE);
}

fn rose_rule(ui: &mut egui::Ui) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
    ui.painter().rect_filled(rect, 0.0, BORDER_GLASS);
}

fn section_label(ui: &mut egui::Ui, title: &str) {
    ui.add_space(7.0);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        let (bar_r, _) = ui.allocate_exact_size(vec2(2.0, 11.0), Sense::hover());
        ui.painter().rect_filled(bar_r, 0.0, ROSE);
        ui.label(RichText::new(title.to_ascii_uppercase()).size(10.0).strong().color(DIM));
    });
    ui.add_space(2.0);
}

fn pill_badge(ui: &mut egui::Ui, text: &str, bg: Color32, fg: Color32) {
    egui::Frame::new()
        .fill(bg)
        .stroke(Stroke::new(1.0f32, fg.gamma_multiply(0.35)))
        .corner_radius(2.0)
        .inner_margin(Margin::symmetric(5, 1))
        .show(ui, |ui| {
            ui.label(RichText::new(text).size(9.0).strong().monospace().color(fg));
        });
}

fn chip_button(ui: &mut egui::Ui, text: &str, active: bool, enabled: bool) -> egui::Response {
    let (fill, stroke, fg) = if !enabled {
        (GLASS_WELL, Stroke::new(1.0f32, BORDER_SUBTLE), FAINT)
    } else if active {
        (ROSE, Stroke::new(1.0f32, ROSE), INK_DARK)
    } else {
        (GLASS_PANEL, Stroke::new(1.0f32, BORDER_GLASS), TEXT)
    };
    ui.add_enabled(
        enabled,
        egui::Button::new(RichText::new(text).size(11.0).strong().color(fg))
            .fill(fill)
            .stroke(stroke)
            .corner_radius(2.0)
            .min_size(vec2(0.0, 24.0)),
    )
}

fn note(ui: &mut egui::Ui, text: &str, color: Color32) {
    let resp = egui::Frame::new()
        .fill(color.gamma_multiply(0.10))
        .stroke(Stroke::new(1.0f32, color.gamma_multiply(0.35)))
        .corner_radius(2.0)
        .inner_margin(Margin { left: 11, right: 10, top: 6, bottom: 6 })
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new(text).size(11.0).color(TEXT));
        })
        .response;
    ui.painter().rect_filled(Rect::from_min_size(resp.rect.min, vec2(2.0, resp.rect.height())), 0.0, color);
}

/// Tactical Slate rectangular `OFF | ON` segmented toggle.
fn vice_toggle(ui: &mut egui::Ui, on: &mut bool) -> egui::Response {
    let size = vec2(74.0, 22.0);
    let (rect, mut response) = ui.allocate_exact_size(size, Sense::click());
    if response.clicked() {
        *on = !*on;
        response.mark_changed();
    }
    if ui.is_rect_visible(rect) {
        let p = ui.painter();
        let border = if response.hovered() { BORDER_HOVER } else { BORDER_GLASS };
        p.rect(rect, 2.0, GLASS_WELL, Stroke::new(1.0f32, border), StrokeKind::Inside);
        let mid_x = rect.center().x;
        let off_rect = Rect::from_min_max(pos2(rect.left() + 1.0, rect.top() + 1.0), pos2(mid_x, rect.bottom() - 1.0));
        let on_rect = Rect::from_min_max(pos2(mid_x, rect.top() + 1.0), pos2(rect.right() - 1.0, rect.bottom() - 1.0));
        if *on {
            p.rect_filled(on_rect, 1.0, ROSE);
        } else {
            p.rect_filled(off_rect, 1.0, Color32::from_rgb(34, 39, 51));
        }
        p.line_segment([pos2(mid_x, rect.top() + 1.0), pos2(mid_x, rect.bottom() - 1.0)], Stroke::new(1.0f32, BORDER_SUBTLE));
        let font = FontId::monospace(10.0);
        p.text(off_rect.center(), Align2::CENTER_CENTER, "OFF", font.clone(), if *on { FAINT } else { TEXT });
        p.text(on_rect.center(), Align2::CENTER_CENTER, "ON", font, if *on { INK_DARK } else { FAINT });
    }
    response
}

/// Sharp Tactical Slate slider with amber fill and rectangular thumb.
fn vice_slider(ui: &mut egui::Ui, value: &mut f32, min: f32, max: f32) -> egui::Response {
    let (rect, mut response) = ui.allocate_exact_size(vec2(114.0, 20.0), Sense::click_and_drag());
    let span = (max - min).max(f32::EPSILON);
    if (response.dragged() || response.clicked())
        && let Some(pos) = response.interact_pointer_pos()
    {
        let t = ((pos.x - (rect.left() + 5.0)) / (rect.width() - 10.0)).clamp(0.0, 1.0);
        let next = min + t * span;
        if (next - *value).abs() > f32::EPSILON {
            *value = next;
            response.mark_changed();
        }
    }
    if ui.is_rect_visible(rect) {
        let p = ui.painter();
        let t = ((*value - min) / span).clamp(0.0, 1.0);
        let rail = Rect::from_min_max(pos2(rect.left() + 5.0, rect.center().y - 1.5), pos2(rect.right() - 5.0, rect.center().y + 1.5));
        p.rect_filled(rail, 0.0, BORDER_GLASS);
        let fill_x = rail.left() + rail.width() * t;
        if fill_x > rail.left() + 1.0 {
            p.rect_filled(Rect::from_min_max(rail.min, pos2(fill_x, rail.bottom())), 0.0, ROSE);
        }
        let thumb_w = if response.hovered() || response.dragged() { 7.0 } else { 6.0 };
        let thumb_h = if response.hovered() || response.dragged() { 14.0 } else { 12.0 };
        let thumb = Rect::from_center_size(pos2(fill_x, rect.center().y), vec2(thumb_w, thumb_h));
        p.rect(thumb, 1.0, TEXT, Stroke::new(1.0f32, ROSE), StrokeKind::Outside);
    }
    response
}

/// Compact inline stepper (`‹ Value ›`), returning `-1`, `0`, or `+1`.
fn vice_stepper(ui: &mut egui::Ui, value_text: &str, accent_value: bool, enabled: bool) -> i32 {
    let mut delta = 0;
    let fg = if !enabled {
        FAINT
    } else if accent_value {
        ROSE_TEXT
    } else {
        TEXT
    };
    let arrow = |ui: &mut egui::Ui, glyph: &str| -> bool {
        let (r, resp) = ui.allocate_exact_size(vec2(22.0, 22.0), if enabled { Sense::click() } else { Sense::hover() });
        let bg = if !enabled {
            GLASS_WELL
        } else if resp.hovered() {
            GLASS_PANEL_HOVER
        } else {
            GLASS_WELL
        };
        let stroke = if enabled && resp.hovered() { BORDER_HOVER } else { BORDER_GLASS };
        ui.painter().rect(r, 2.0, bg, Stroke::new(1.0f32, stroke), StrokeKind::Inside);
        ui.painter().text(r.center(), Align2::CENTER_CENTER, glyph, FontId::proportional(13.5), if enabled { TEXT } else { FAINT });
        resp.clicked() && enabled
    };

    // Right-to-left layout: emit `›`, `Value`, `‹`.
    if arrow(ui, "›") {
        delta = 1;
    }
    ui.allocate_ui_with_layout(vec2(96.0, 22.0), Layout::centered_and_justified(egui::Direction::LeftToRight), |ui| {
        let resp = ui.add(egui::Label::new(RichText::new(value_text).size(11.5).strong().color(fg)).sense(if enabled {
            Sense::click()
        } else {
            Sense::hover()
        }));
        if resp.clicked() && enabled {
            delta = 1;
        }
    });
    if arrow(ui, "‹") {
        delta = -1;
    }
    delta
}

/// Crisp Tactical Slate setting row inside the F1 drawer.
#[allow(clippy::too_many_arguments)]
fn glass_row(
    ui: &mut egui::Ui,
    state: &mut MenuState,
    key: &str,
    label: &str,
    subtitle: Option<(&str, Color32)>,
    badge: Option<(&str, Color32, Color32)>,
    modified: bool,
    control: impl FnOnce(&mut egui::Ui),
) -> bool {
    let selected = state.selected_key == key;
    let fill = if selected { GLASS_PANEL_HOVER } else { GLASS_PANEL };
    let border = if selected { BORDER_HOVER } else { BORDER_SUBTLE };
    let resp = egui::Frame::new()
        .fill(fill)
        .stroke(Stroke::new(1.0f32, border))
        .corner_radius(2.0)
        .inner_margin(Margin { left: 10, right: 10, top: 6, bottom: 6 })
        .show(ui, |ui| {
            ui.set_width((ui.available_width() - 2.0).max(160.0));
            egui::Sides::new().spacing(8.0).shrink_left().show(
                ui,
                |ui| {
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 1.0;
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing.x = 5.0;
                            ui.label(RichText::new(label).size(12.0).strong().color(TEXT));
                            if modified {
                                let (dot, _) = ui.allocate_exact_size(vec2(4.0, 4.0), Sense::hover());
                                ui.painter().rect_filled(dot, 0.0, ROSE);
                            }
                            if let Some((b_text, b_bg, b_fg)) = badge {
                                pill_badge(ui, b_text, b_bg, b_fg);
                            }
                        });
                        if let Some((sub, col)) = subtitle {
                            ui.add(egui::Label::new(RichText::new(sub).size(10.5).color(col)).wrap());
                        }
                    });
                },
                |ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    control(ui);
                },
            );
        })
        .response;
    if selected {
        ui.painter().rect_filled(Rect::from_min_size(resp.rect.min, vec2(2.0, resp.rect.height())), 0.0, ROSE);
    }
    let hovered = ui.rect_contains_pointer(resp.rect);
    if hovered {
        state.selected_key = key.to_owned();
    }
    hovered || selected
}

/// Width-safe key/value row: renders on a single line when both fit inside the
/// current width, and stacks + wraps cleanly otherwise so right-to-left text can
/// never push `min.x` negative and shift subsequent sections offscreen.
fn kv_sized(ui: &mut egui::Ui, key: &str, value: impl Into<String>, color: Color32, size: f32, key_mono: bool) {
    let value = value.into();
    let key_font = if key_mono { FontId::monospace(size) } else { FontId::proportional(size) };
    let val_font = FontId::monospace(size);
    let key_w = ui.painter().layout_no_wrap(key.to_owned(), key_font.clone(), DIM).size().x;
    let val_w = ui.painter().layout_no_wrap(value.clone(), val_font.clone(), color).size().x;
    let gap = 10.0;
    let avail = ui.available_width();
    let key_rt = if key_mono {
        RichText::new(key).size(size).monospace().color(DIM)
    } else {
        RichText::new(key).size(size).color(DIM)
    };
    let val_rt = RichText::new(value).size(size).monospace().color(color);

    if key_w + gap + val_w <= avail {
        ui.horizontal(|ui| {
            ui.set_width(avail);
            ui.label(key_rt);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.label(val_rt);
            });
        });
    } else {
        ui.vertical(|ui| {
            ui.set_width(avail);
            ui.spacing_mut().item_spacing.y = 1.0;
            ui.add(egui::Label::new(key_rt).wrap());
            ui.indent(egui::Id::new(("kv_wrap", key)), |ui| {
                ui.add(egui::Label::new(val_rt).wrap());
            });
        });
    }
}

fn kv(ui: &mut egui::Ui, key: &str, value: impl Into<String>, color: Color32) {
    kv_sized(ui, key, value, color, 11.0, false);
}

fn bar(ui: &mut egui::Ui, share: f64, color: Color32, height: f32) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::hover());
    let p = ui.painter();
    p.rect_filled(rect, 0.0, BORDER_SUBTLE);
    let w = rect.width() * share.clamp(0.0, 1.0) as f32;
    if w >= 1.0 {
        p.rect_filled(Rect::from_min_size(rect.min, vec2(w, rect.height())), 0.0, color);
    }
}

fn stacked_vram_bar(ui: &mut egui::Ui, parts: [u64; 4], other: u64, budget: u64) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 5.0), Sense::hover());
    let p = ui.painter();
    p.rect_filled(rect, 0.0, BORDER_SUBTLE);
    let denom = budget.max(1) as f64;
    let segments = [
        (parts[0], ROSE),
        (parts[1], TEAL),
        (parts[2], BLUE_ACCENT),
        (parts[3], VIOLET_ACCENT),
        (other, white_alpha(120)),
    ];
    let mut x = rect.left();
    for (bytes, color) in segments {
        if bytes == 0 || x >= rect.right() {
            continue;
        }
        let w = (rect.width() * (bytes as f64 / denom) as f32).min(rect.right() - x);
        if w >= 1.0 {
            p.rect_filled(Rect::from_min_size(pos2(x, rect.top()), vec2(w, rect.height())), 0.0, color);
            x += w;
        }
    }
}

/// Frame-time sparkline styled in Tactical Slate Vice Amber.
fn graph(ui: &mut egui::Ui, stats: &Stats, width: f32, height: f32, framed: bool, guides: bool) {
    let (rect, _) = ui.allocate_exact_size(vec2(width.max(48.0), height), Sense::hover());
    let painter = ui.painter_at(rect);
    if framed {
        painter.rect(rect, 2.0, GLASS_WELL, Stroke::new(1.0f32, BORDER_SUBTLE), StrokeKind::Inside);
    }
    let peak = stats.history.iter().map(|h| h.1).fold(40.0f32, f32::max).min(250.0);
    let top = [50.0f32, 100.0, 133.0, 200.0, 250.0].into_iter().find(|t| peak <= *t).unwrap_or(250.0);
    let pad = if framed { 3.0 } else { 1.5 };
    let y = |ms: f32| rect.bottom() - pad - (ms / top).clamp(0.0, 1.0) * (rect.height() - 2.0 * pad);
    for (ms, text) in [(16.7f32, "60"), (33.3, "30"), (66.7, "15")] {
        if ms < top {
            let at = y(ms);
            painter.line_segment([pos2(rect.left() + pad, at), pos2(rect.right() - pad, at)], Stroke::new(1.0f32, white_alpha(24)));
            if guides && (ms / top > 0.16) {
                painter.text(pos2(rect.right() - 4.0, at - 1.5), Align2::RIGHT_BOTTOM, text, FontId::proportional(9.0), FAINT);
            }
        }
    }
    let x = |t: f32| rect.right() - pad - (stats.now - t) / GRAPH_SECONDS * (rect.width() - 2.0 * pad);
    let points: Vec<Pos2> = stats
        .history
        .iter()
        .filter(|(t, _)| stats.now - t <= GRAPH_SECONDS)
        .map(|&(t, ms)| pos2(x(t), y(ms)))
        .collect();
    if points.len() >= 2 {
        let mut fill = Mesh::default();
        let base = rect.bottom() - 1.0;
        for p in &points {
            fill.colored_vertex(*p, ROSE.gamma_multiply(0.36));
            fill.colored_vertex(pos2(p.x, base), ROSE.gamma_multiply(0.0));
        }
        for i in 0..points.len() as u32 - 1 {
            let (a, b, c, d) = (2 * i, 2 * i + 1, 2 * i + 2, 2 * i + 3);
            fill.add_triangle(a, b, c);
            fill.add_triangle(c, b, d);
        }
        painter.add(egui::Shape::mesh(fill));
        painter.add(egui::Shape::line(points, Stroke::new(1.6f32, ROSE)));
    }
    for &(t, ms) in stats.history.iter().filter(|(t, ms)| stats.now - t <= GRAPH_SECONDS && *ms > 72.0) {
        painter.circle_filled(pos2(x(t), y(ms)), 2.2, frame_color(ms));
    }
}

// ============================================================================
// F3 Performance HUD (Default: D · Frameless Micro-Meters)
// ============================================================================

fn hud_anchor(corner: HudCorner, ticker: bool) -> (Align2, egui::Vec2) {
    if ticker {
        match corner {
            HudCorner::BottomLeft | HudCorner::BottomRight => (Align2::CENTER_BOTTOM, vec2(0.0, -14.0)),
            _ => (Align2::CENTER_TOP, vec2(0.0, 14.0)),
        }
    } else {
        match corner {
            HudCorner::TopLeft => (Align2::LEFT_TOP, vec2(16.0, 16.0)),
            HudCorner::TopRight => (Align2::RIGHT_TOP, vec2(-16.0, 16.0)),
            HudCorner::BottomLeft => (Align2::LEFT_BOTTOM, vec2(16.0, -16.0)),
            HudCorner::BottomRight => (Align2::RIGHT_BOTTOM, vec2(-16.0, -16.0)),
        }
    }
}

/// Paints crisp drop-shadow text for the Frameless HUD so numbers stay readable
/// over bright Vice City skies and dark interiors alike.
fn shadow_text(painter: &egui::Painter, pos: Pos2, text: &str, font: FontId, color: Color32, shadow_alpha: f32) -> Rect {
    let shadow = rgba_f(0, 0, 0, shadow_alpha);
    painter.text(pos + vec2(1.0, 1.2), Align2::LEFT_CENTER, text, font.clone(), shadow);
    painter.text(pos + vec2(0.0, 1.0), Align2::LEFT_CENTER, text, font.clone(), shadow);
    painter.text(pos, Align2::LEFT_CENTER, text, font, color)
}

/// Layout D (default): Frameless — zero box/border/background, sharp left
/// accent ticks, crisp shadowed monospace telemetry, and unframed amber sparkline.
fn hud_frameless(ui: &mut egui::Ui, stats: &Stats, opacity: f32, show_graph: bool, show_cpu_ram: bool, show_dev: bool) {
    let shadow_a = (0.60 + 0.36 * opacity).clamp(0.50, 0.96);
    let (fps, real) = shown_rate(stats);
    let fps_col = fps_color(fps);
    let gpu_col = share_color(stats.card_busy, 90.0, 99.0);
    let vram_pct = stats.vram_local.map_or(0.0, |(u, b)| u as f64 * 100.0 / b.max(1) as f64);
    let vram_warn = crate::vram::warn_percent() as f64;
    let vram_col = share_color(vram_pct, vram_warn, 100.0);

    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 3.0;

        // Row 1: Primary FPS + frametime + 1% low / real FPS with sharp 3px accent tick.
        let (r, _) = ui.allocate_exact_size(vec2(246.0, 26.0), Sense::hover());
        let p = ui.painter();
        p.rect_filled(Rect::from_min_size(pos2(r.left(), r.top() + 2.0), vec2(3.0, r.height() - 4.0)), 0.0, ROSE);
        let cy = r.center().y;
        let mut x = r.left() + 10.0;
        let fps_str = format!("{fps:.0}");
        let r_fps = shadow_text(p, pos2(x, cy), &fps_str, FontId::monospace(23.0), fps_col, shadow_a);
        x = r_fps.right() + 5.0;
        let r_unit = shadow_text(p, pos2(x, cy + 2.0), "FPS", FontId::monospace(10.5), ROSE_TEXT, shadow_a);
        x = r_unit.right() + 9.0;
        let ms_str = format!("{:.1} ms", stats.frame_ms);
        let r_ms = shadow_text(p, pos2(x, cy + 1.0), &ms_str, FontId::monospace(12.0), TEXT, shadow_a);
        x = r_ms.right() + 7.0;
        let sub = match real {
            Some(ref r_txt) => format!("· {r_txt}"),
            None => format!("· 1% {:.0}", stats.low1_fps),
        };
        shadow_text(p, pos2(x, cy + 1.5), &sub, FontId::monospace(10.5), SUBTEXT, shadow_a);

        // Optional inline frameless sparkline.
        if show_graph {
            ui.horizontal(|ui| {
                ui.add_space(10.0);
                graph(ui, stats, 178.0, 22.0, false, false);
            });
        }

        // Helper for compact micro-meter rows with sharp 2px colored left tick.
        let meter = |ui: &mut egui::Ui, tick: Color32, tag: &str, primary: String, primary_col: Color32, secondary: String, sec_col: Color32| {
            let (r, _) = ui.allocate_exact_size(vec2(246.0, 16.0), Sense::hover());
            let p = ui.painter();
            p.rect_filled(Rect::from_min_size(pos2(r.left(), r.top() + 2.0), vec2(2.0, r.height() - 4.0)), 0.0, tick);
            let cy = r.center().y;
            let x0 = r.left() + 10.0;
            shadow_text(p, pos2(x0, cy), tag, FontId::monospace(10.5), DIM, shadow_a);
            let r_pri = shadow_text(p, pos2(x0 + 44.0, cy), &primary, FontId::monospace(11.0), primary_col, shadow_a);
            if !secondary.is_empty() {
                shadow_text(p, pos2((r_pri.right() + 8.0).max(x0 + 98.0), cy), &secondary, FontId::monospace(10.5), sec_col, shadow_a);
            }
        };

        meter(
            ui,
            if stats.card_busy >= 90.0 { gpu_col } else { TEAL },
            "GPU",
            format!("{:.0}%", stats.card_busy),
            gpu_col,
            format!("{:.1} ms", stats.card_ms),
            SUBTEXT,
        );

        if let Some((used, budget)) = stats.vram_local {
            meter(
                ui,
                if vram_pct >= vram_warn { vram_col } else { ROSE },
                "VRAM",
                format!("{:.1} / {:.1} GB", gib(used), gib(budget)),
                vram_col,
                format!("{vram_pct:.0}%"),
                DIM,
            );
        }

        if show_cpu_ram {
            let cpu_col = share_color(f64::from(stats.cpu_pct), 80.0, 95.0);
            let ram_str = if stats.ram_total > 0 {
                format!("RAM {:.1}G", gib(stats.ram_used))
            } else {
                String::new()
            };
            meter(ui, BORDER_HOVER, "CPU", format!("{:.0}%", stats.cpu_pct), cpu_col, ram_str, SUBTEXT);
        }

        if show_dev {
            if let Some(t) = stats.translators {
                let late_col = if t.late_lists >= 1.0 { AMBER } else { SUBTEXT };
                meter(
                    ui,
                    AMBER,
                    "DEV",
                    format!("Sub {:.1}ms", stats.submit_ms),
                    if stats.submit_ms > 30.0 { AMBER } else { TEXT },
                    format!("Late {:.1} · {:.0}ms", t.late_lists, t.latest_ms),
                    late_col,
                );
            } else {
                meter(ui, AMBER, "DEV", format!("Sub {:.1}ms", stats.submit_ms), TEXT, String::new(), DIM);
            }
        }

        if stats.pipelines_making > 0 {
            meter(ui, AMBER, "PSO", format!("{} compiling", stats.pipelines_making), AMBER, String::new(), DIM);
        }
    });
}

/// Layout A: Compact Bar — sharp horizontal Tactical Slate segmented strip with 3px left amber bar.
fn hud_ticker(ui: &mut egui::Ui, stats: &Stats, opacity: f32, show_graph: bool, show_cpu_ram: bool, show_dev: bool) {
    let bg = rgba_f(11, 12, 15, opacity);
    let (fps, real) = shown_rate(stats);
    let sep = |ui: &mut egui::Ui| {
        let (r, _) = ui.allocate_exact_size(vec2(1.0, 16.0), Sense::hover());
        ui.painter().rect_filled(r, 0.0, BORDER_GLASS);
    };

    let resp = egui::Frame::new()
        .fill(bg)
        .stroke(Stroke::new(1.0f32, BORDER_GLASS))
        .corner_radius(2.0)
        .inner_margin(Margin { left: 13, right: 12, top: 6, bottom: 6 })
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 9.0;
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    ui.label(RichText::new(format!("{fps:.0}")).size(18.0).strong().monospace().color(fps_color(fps)));
                    ui.label(RichText::new("FPS").size(10.0).strong().monospace().color(ROSE_TEXT));
                    if let Some(real) = real {
                        ui.label(RichText::new(format!("({real})")).size(10.0).monospace().color(DIM));
                    }
                });
                sep(ui);
                ui.label(RichText::new(format!("{:.1} ms", stats.frame_ms)).size(11.5).strong().monospace().color(TEXT));
                ui.label(RichText::new(format!("1% {:.0}", stats.low1_fps)).size(10.5).monospace().color(DIM));
                if show_graph {
                    graph(ui, stats, 82.0, 19.0, false, false);
                }
                sep(ui);
                let gpu_col = share_color(stats.card_busy, 90.0, 99.0);
                ui.label(RichText::new("GPU").size(10.0).monospace().color(DIM));
                ui.label(RichText::new(format!("{:.0}%", stats.card_busy)).size(11.5).strong().monospace().color(gpu_col));
                if show_cpu_ram {
                    ui.label(RichText::new("CPU").size(10.0).monospace().color(DIM));
                    ui.label(RichText::new(format!("{:.0}%", stats.cpu_pct)).size(11.5).strong().monospace().color(TEXT));
                }
                if let Some((used, budget)) = stats.vram_local {
                    let pct = used as f64 * 100.0 / budget.max(1) as f64;
                    let warn = crate::vram::warn_percent() as f64;
                    ui.label(RichText::new("VRAM").size(10.0).monospace().color(DIM));
                    ui.label(
                        RichText::new(format!("{:.1}/{:.1}G", gib(used), gib(budget)))
                            .size(11.5)
                            .strong()
                            .monospace()
                            .color(share_color(pct, warn, 100.0)),
                    );
                }
                if show_dev {
                    sep(ui);
                    ui.label(RichText::new(format!("Sub {:.1}ms", stats.submit_ms)).size(10.0).monospace().color(DIM));
                    if let Some(t) = stats.translators {
                        ui.label(
                            RichText::new(format!("Late {:.1}", t.late_lists))
                                .size(10.0)
                                .monospace()
                                .color(if t.late_lists >= 1.0 { AMBER } else { DIM }),
                        );
                    }
                    for message in memory_warnings(stats) {
                        sep(ui);
                        ui.label(RichText::new(message).size(9.5).monospace().color(ROSE));
                    }
                }
                if stats.pipelines_making > 0 {
                    sep(ui);
                    ui.label(RichText::new(format!("PSO {}", stats.pipelines_making)).size(10.0).strong().monospace().color(AMBER));
                }
            });
        })
        .response;
    ui.painter().rect_filled(Rect::from_min_size(resp.rect.min, vec2(3.0, resp.rect.height())), 0.0, ROSE);
}

/// Warnings the F3 card shows in red: the card's memory over its budget
/// (some of it went to the PC's RAM), the PC's RAM almost full, and other
/// programs taking much of the processor. Ported from sixmoon's F3 panel.
fn memory_warnings(s: &Stats) -> Vec<String> {
    let mut out = Vec::new();
    if let Some((used, budget)) = s.vram_local
        && used > budget
    {
        out.push(format!("Card full: {:.1} GB went to the RAM", gib(used - budget)));
    }
    if s.ram_total > 0 {
        let free = gib(s.ram_free);
        let commit_low = s.commit_total > 0 && gib(s.commit_total.saturating_sub(s.commit_used)) < 2.0;
        if free < 1.5 || commit_low {
            out.push("RAM almost full: Windows uses the disk".to_owned());
        }
    }
    let others = s.cpu_pct - s.cpu_game_pct;
    if s.cpu_pct >= 95.0 && others >= 15.0 {
        out.push(format!("Other programs: {others:.0}% of the processor"));
    }
    out
}

#[cfg(test)]
mod warning_tests {
    use super::{Stats, memory_warnings};

    #[test]
    fn the_card_over_its_budget_is_named() {
        let s = Stats { vram_local: Some((10 << 30, 9 << 30)), ..Stats::default() };
        assert_eq!(memory_warnings(&s), ["Card full: 1.0 GB went to the RAM"]);
        let s = Stats { vram_local: Some((8 << 30, 9 << 30)), ..Stats::default() };
        assert!(memory_warnings(&s).is_empty());
    }

    #[test]
    fn low_free_ram_or_commit_is_named_once() {
        let s = Stats { ram_total: 32 << 30, ram_free: 1 << 30, ..Stats::default() };
        assert_eq!(memory_warnings(&s), ["RAM almost full: Windows uses the disk"]);
        let s = Stats {
            ram_total: 32 << 30,
            ram_free: 8 << 30,
            commit_used: 31 << 30,
            commit_total: 32 << 30,
            ..Stats::default()
        };
        assert_eq!(memory_warnings(&s), ["RAM almost full: Windows uses the disk"]);
        let s = Stats { ram_total: 32 << 30, ram_free: 8 << 30, commit_total: 32 << 30, ..Stats::default() };
        assert!(memory_warnings(&s).is_empty());
    }

    #[test]
    fn other_programs_taking_the_processor_are_named() {
        let s = Stats { cpu_pct: 99.0, cpu_game_pct: 50.0, ..Stats::default() };
        assert_eq!(memory_warnings(&s), ["Other programs: 49% of the processor"]);
        // A game using the processor itself is no warning.
        let s = Stats { cpu_pct: 99.0, cpu_game_pct: 95.0, ..Stats::default() };
        assert!(memory_warnings(&s).is_empty());
    }
}
/// Layout B: Telemetry Card — sharp Tactical Slate vertical card with 3px left amber stripe.
fn hud_card(ui: &mut egui::Ui, stats: &Stats, opacity: f32, show_graph: bool, show_cpu_ram: bool, show_dev: bool) {
    let bg = rgba_f(11, 12, 15, opacity);
    let resp = egui::Frame::new()
        .fill(bg)
        .stroke(Stroke::new(1.0f32, BORDER_GLASS))
        .corner_radius(2.0)
        .inner_margin(Margin { left: 13, right: 11, top: 9, bottom: 9 })
        .show(ui, |ui| {
            ui.set_width(226.0);
            ui.spacing_mut().item_spacing.y = 4.0;
            ui.horizontal(|ui| {
                let (fps, real) = shown_rate(stats);
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 1.0;
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 5.0;
                        ui.label(RichText::new(format!("{fps:.0}")).size(26.0).strong().monospace().color(fps_color(fps)));
                        ui.label(RichText::new("FPS").size(10.0).strong().monospace().color(ROSE_TEXT));
                    });
                    let sub = real.unwrap_or_else(|| format!("1% {:.0} · {}p", stats.low1_fps, stats.size.1));
                    ui.label(RichText::new(sub).size(10.0).monospace().color(DIM));
                });
                ui.with_layout(Layout::right_to_left(Align::Min), |ui| {
                    ui.vertical(|ui| {
                        ui.with_layout(Layout::top_down(Align::Max), |ui| {
                            ui.label(RichText::new(format!("{:.1} ms", stats.frame_ms)).size(12.5).strong().monospace().color(TEXT));
                            ui.label(RichText::new(format!("p90 {:.0} · max {:.0}", stats.p90_ms, stats.max_ms)).size(9.5).monospace().color(DIM));
                        });
                    });
                });
            });
            if show_graph {
                graph(ui, stats, ui.available_width(), 32.0, true, false);
            }
            let gpu_col = share_color(stats.card_busy, 90.0, 99.0);
            kv(ui, "GPU", format!("{:.0}% · {:.1} ms", stats.card_busy, stats.card_ms), gpu_col);
            bar(ui, stats.card_busy / 100.0, if stats.card_busy >= 90.0 { gpu_col } else { TEAL }, 2.5);
            if let Some((used, budget)) = stats.vram_local {
                let pct = used as f64 * 100.0 / budget.max(1) as f64;
                let warn = crate::vram::warn_percent() as f64;
                let col = share_color(pct, warn, 100.0);
                kv(ui, "VRAM", format!("{:.1} / {:.1} GB · {pct:.0}%", gib(used), gib(budget)), col);
                bar(ui, pct / 100.0, if pct >= warn { col } else { ROSE }, 2.5);
            }
            if show_cpu_ram {
                hairline(ui);
                ui.horizontal(|ui| {
                    ui.label(RichText::new("CPU").size(10.5).color(DIM));
                    ui.label(RichText::new(format!("{:.0}%", stats.cpu_pct)).size(10.5).strong().monospace().color(TEXT));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if stats.ram_total > 0 {
                            ui.label(RichText::new(format!("{:.1}G", gib(stats.ram_used))).size(10.5).strong().monospace().color(TEXT));
                            ui.label(RichText::new("RAM").size(10.5).color(DIM));
                        }
                    });
                });
            }
            if show_dev {
                hairline(ui);
                kv(ui, "Submit", format!("{:.1} ms", stats.submit_ms), if stats.submit_ms > 30.0 { AMBER } else { SUBTEXT });
                if let Some(t) = stats.translators {
                    kv(ui, "Late lists", format!("{:.1} · {:.0} ms", t.late_lists, t.latest_ms), if t.late_lists >= 1.0 { AMBER } else { SUBTEXT });
                }
                for message in memory_warnings(stats) {
                    ui.label(RichText::new(message).size(9.5).monospace().color(ROSE));
                }
            }
            if stats.pipelines_making > 0 {
                kv(ui, "Pipelines", format!("{} compiling", stats.pipelines_making), AMBER);
            }
        })
        .response;
    ui.painter().rect_filled(Rect::from_min_size(resp.rect.min, vec2(3.0, resp.rect.height())), 0.0, ROSE);
}

/// Layout C: Compact Badge — sharp single-line tactical FPS & VRAM readout.
fn hud_pill(ui: &mut egui::Ui, stats: &Stats, opacity: f32, show_graph: bool) {
    let bg = rgba_f(11, 12, 15, opacity);
    let (fps, _) = shown_rate(stats);
    let resp = egui::Frame::new()
        .fill(bg)
        .stroke(Stroke::new(1.0f32, BORDER_GLASS))
        .corner_radius(2.0)
        .inner_margin(Margin { left: 11, right: 10, top: 5, bottom: 5 })
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 3.0;
                    ui.label(RichText::new(format!("{fps:.0}")).size(15.5).strong().monospace().color(fps_color(fps)));
                    ui.label(RichText::new("FPS").size(9.5).strong().monospace().color(ROSE_TEXT));
                });
                if show_graph {
                    graph(ui, stats, 60.0, 15.0, false, false);
                }
                ui.label(RichText::new(format!("{:.1}ms", stats.frame_ms)).size(10.5).monospace().color(SUBTEXT));
                if let Some((used, budget)) = stats.vram_local {
                    let pct = used as f64 * 100.0 / budget.max(1) as f64;
                    pill_badge(ui, &format!("VRAM {pct:.0}%"), ROSE_SOFT, ROSE_TEXT);
                }
            });
        })
        .response;
    ui.painter().rect_filled(Rect::from_min_size(resp.rect.min, vec2(2.0, resp.rect.height())), 0.0, ROSE);
}

/// Renders the F3 Performance HUD using the persisted style, corner, and metrics.
pub(crate) fn hud(ctx: &egui::Context, stats: &Stats) {
    let style = crate::live::hud_style();
    let corner = crate::live::hud_corner();
    let opacity = crate::live::HUD_OPACITY.get();
    let show_graph = crate::live::HUD_SHOW_GRAPH.get();
    let show_cpu_ram = crate::live::HUD_SHOW_CPU_RAM.get();
    let show_dev = crate::live::HUD_SHOW_DEV.get();
    let (anchor, offset) = hud_anchor(corner, style == HudStyle::Ticker);

    egui::Area::new(egui::Id::new("victory hud"))
        .anchor(anchor, offset)
        .interactable(false)
        .order(egui::Order::Background)
        .show(ctx, |ui| match style {
            HudStyle::Frameless => hud_frameless(ui, stats, opacity, show_graph, show_cpu_ram, show_dev),
            HudStyle::Ticker => hud_ticker(ui, stats, opacity, show_graph, show_cpu_ram, show_dev),
            HudStyle::Card => hud_card(ui, stats, opacity, show_graph, show_cpu_ram, show_dev),
            HudStyle::Pill => hud_pill(ui, stats, opacity, show_graph),
        });
}

/// Draws crisp text with a dark outline and subtle drop shadow matching the
/// in-game HUD typography (e.g. cash readout and map clock).
fn draw_outlined_text(
    painter: &egui::Painter,
    pos: Pos2,
    align: Align2,
    text: &str,
    font: FontId,
    color: Color32,
    outline: Color32,
    offset: f32,
) {
    for (dx, dy) in [
        (-offset, 0.0),
        (offset, 0.0),
        (0.0, -offset),
        (0.0, offset),
        (-offset * 0.72, -offset * 0.72),
        (offset * 0.72, -offset * 0.72),
        (-offset * 0.72, offset * 0.72),
        (offset * 0.72, offset * 0.72),
        (0.0, offset * 1.45),
    ] {
        painter.text(pos + vec2(dx, dy), align, text, font.clone(), outline);
    }
    painter.text(pos, align, text, font, color);
}

/// Appends a filled circular arc band (`r_inner..r_outer`) from `a0` to `a1`
/// radians (screen coords: `0` = right, `+PI/2` = down, clockwise).
fn paint_arc_band(
    painter: &egui::Painter,
    center: Pos2,
    r_inner: f32,
    r_outer: f32,
    a0: f32,
    a1: f32,
    steps: usize,
    color: Color32,
) {
    if steps == 0 || (a1 - a0).abs() < 1e-4 {
        return;
    }
    let mut mesh = Mesh::default();
    for i in 0..=steps {
        let f = i as f32 / steps as f32;
        let a = a0 + (a1 - a0) * f;
        let (sin, cos) = a.sin_cos();
        let p_in = pos2(center.x + cos * r_inner, center.y + sin * r_inner);
        let p_out = pos2(center.x + cos * r_outer, center.y + sin * r_outer);
        let base = mesh.vertices.len() as u32;
        mesh.colored_vertex(p_in, color);
        mesh.colored_vertex(p_out, color);
        if i > 0 {
            mesh.add_triangle(base - 2, base - 1, base);
            mesh.add_triangle(base - 1, base + 1, base);
        }
    }
    painter.add(egui::Shape::mesh(mesh));
}

/// Draws a smooth circular arc stroke from `a0` to `a1` radians.
fn paint_arc_stroke(
    painter: &egui::Painter,
    center: Pos2,
    radius: f32,
    a0: f32,
    a1: f32,
    steps: usize,
    stroke: Stroke,
) {
    if steps == 0 || (a1 - a0).abs() < 1e-4 {
        return;
    }
    let pts: Vec<Pos2> = (0..=steps)
        .map(|i| {
            let f = i as f32 / steps as f32;
            let a = a0 + (a1 - a0) * f;
            let (sin, cos) = a.sin_cos();
            pos2(center.x + cos * radius, center.y + sin * radius)
        })
        .collect();
    painter.add(egui::Shape::line(pts, stroke));
}

/// Renders the bottom-right frameless circular open-arc Vehicle Speedometer HUD
/// (Forza-style open-arc tachometer + game HUD palette: dark charcoal medallions,
/// Vice Mint `#68F0D4`, Vice Pastel Pink `#F5A2C2`, Vice Hot Pink `#F04480`, and
/// bold black-outlined white speed numerals). Only invoked when the F1 toggle is
/// enabled AND the player is currently seated inside a vehicle.
pub(crate) fn vehicle_speedo(ctx: &egui::Context, t: &super::feed::VehicleTelemetry, metric: bool) {
    let opacity = crate::live::HUD_OPACITY.get().clamp(0.30, 1.0);
    let alpha = |a: f32| (a * opacity).clamp(0.0, 1.0);

    // Game HUD color tokens (matched to status bars, medallions & map icons)
    let hud_outline = rgba_f(16, 18, 24, alpha(0.95));
    let hud_medallion = rgba_f(34, 36, 44, alpha(0.92));
    let hud_mint = rgba_f(104, 240, 212, alpha(1.0));
    let hud_mint_soft = rgba_f(104, 240, 212, alpha(0.32));
    let hud_pastel_pink = rgba_f(245, 162, 194, alpha(1.0));
    let hud_hot_pink = rgba_f(240, 68, 128, alpha(1.0));
    let hud_white = rgba_f(250, 251, 253, alpha(1.0));
    let hud_white_dim = rgba_f(220, 224, 234, alpha(0.34));
    let hud_muted = rgba_f(198, 204, 216, alpha(0.76));

    let speed = if metric { t.speed_mps * 3.6 } else { t.speed_mps * 2.236_936_3 };
    let speed_disp = speed.round().clamp(0.0, 999.0) as u32;
    let unit = if metric { "KM/H" } else { "MPH" };

    // Determine dynamic RPM scale (e.g. 0..9 for an 8.5k car, 0..7 for a 6.5k car).
    let max_k = if t.has_rpm && t.redline_rpm > 1000.0 {
        ((t.redline_rpm / 1000.0).ceil() as u32).clamp(4, 12)
    } else {
        8
    };
    let scale_max_rpm = max_k as f32 * 1000.0;
    let redline_start_frac = if t.has_rpm && scale_max_rpm > 0.0 {
        ((t.redline_rpm * 0.86) / scale_max_rpm).clamp(0.72, 0.90)
    } else {
        0.84
    };
    let dial_frac = if t.has_rpm && scale_max_rpm > 0.0 {
        (t.rpm / scale_max_rpm).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let redlining = t.has_rpm && t.rpm_frac >= 0.88;
    let shift_warn = t.has_rpm && t.rpm_frac >= 0.82;
    let reversing = t.gear == -1 || t.forward_speed_mps < -0.5;

    // Arc geometry in screen coordinates (0 rad = 3 o'clock, +PI/2 = 6 o'clock).
    // Sweep 226° clockwise from 130° (bottom-left) over the top to 356° (right),
    // leaving the bottom-right quadrant cleanly open for the big digital speed.
    let a_start = 130.0_f32.to_radians();
    let a_end = 356.0_f32.to_radians();
    let a_span = a_end - a_start;
    let angle_for = |frac: f32| a_start + a_span * frac.clamp(0.0, 1.0);

    egui::Area::new(egui::Id::new("victory vehicle speedo"))
        .anchor(Align2::RIGHT_BOTTOM, vec2(-28.0, -24.0))
        .interactable(false)
        .order(egui::Order::Background)
        .show(ctx, |ui| {
            let canvas_size = vec2(226.0, 206.0);
            let (rect, _) = ui.allocate_exact_size(canvas_size, Sense::hover());
            let p = ui.painter();

            // Dial center sits slightly upper-left inside the canvas so the
            // bottom-right speed readout fits naturally inside the open arc cutout.
            let center = pos2(rect.min.x + 102.0, rect.min.y + 102.0);
            let r_outer = 84.0;
            let r_band_in = 73.0;
            let r_ticks_in = 69.0;
            let r_nums = 57.5;
            let r_hub = 23.0;

            // 1. Soft frameless radial dark scrim behind the dial for universal
            //    day/night readability (zero box borders).
            p.circle_filled(center, r_outer + 8.0, rgba_f(14, 16, 22, alpha(0.28)));
            p.circle_filled(center, r_outer - 2.0, rgba_f(14, 16, 22, alpha(0.38)));

            // 2. Tachometer arc track + redline zone + live sweeping fill.
            let a_red = angle_for(redline_start_frac);
            let a_cur = angle_for(dial_frac);

            // Base track (midnight charcoal matching HUD bars)
            paint_arc_band(p, center, r_band_in, r_outer, a_start, a_red, 44, rgba_f(32, 34, 42, alpha(0.76)));
            // Redline zone track (Vice Hot Pink)
            paint_arc_band(
                p,
                center,
                r_band_in,
                r_outer,
                a_red,
                a_end,
                16,
                if redlining { hud_hot_pink } else { rgba_f(240, 68, 128, alpha(0.58)) },
            );

            // Live RPM sweep fill along the arc band
            if t.has_rpm && dial_frac > 0.005 {
                let sweep_normal_end = a_cur.min(a_red);
                if sweep_normal_end > a_start {
                    // Two-tone sweep: clean luminous white-mint climbing into Vice Mint
                    let a_mid = a_start + (a_red - a_start) * 0.65;
                    let seg1 = sweep_normal_end.min(a_mid);
                    paint_arc_band(p, center, r_band_in + 1.0, r_outer - 1.0, a_start, seg1, 28, rgba_f(232, 238, 244, alpha(0.88)));
                    if sweep_normal_end > a_mid {
                        paint_arc_band(p, center, r_band_in + 1.0, r_outer - 1.0, a_mid, sweep_normal_end, 18, hud_mint);
                    }
                }
                if a_cur > a_red {
                    paint_arc_band(p, center, r_band_in + 0.5, r_outer - 0.5, a_red, a_cur, 14, hud_hot_pink);
                }
            }

            // Crisp dark outer perimeter border + subtle inner rim hairline
            paint_arc_stroke(p, center, r_outer + 0.8, a_start, a_end, 64, Stroke::new(2.0_f32, hud_outline));
            paint_arc_stroke(p, center, r_band_in, a_start, a_end, 56, Stroke::new(1.0_f32, rgba_f(16, 18, 24, alpha(0.80))));

            // 3. Major & minor tick marks + radial RPM numerals (`0..=max_k`)
            let total_half_steps = max_k * 2;
            for step in 0..=total_half_steps {
                let f = step as f32 / total_half_steps as f32;
                let a = angle_for(f);
                let (sin, cos) = a.sin_cos();
                let is_major = step % 2 == 0;
                let in_red = f >= redline_start_frac - 0.005;
                let lit = t.has_rpm && f <= dial_frac + 0.01;

                let tick_inner = if is_major { r_ticks_in } else { r_band_in + 2.0 };
                let tick_outer = r_outer - 0.5;
                let tick_w = if is_major { 1.8_f32 } else { 1.1_f32 };
                let tick_col = if in_red {
                    if lit || redlining { hud_white } else { hud_hot_pink }
                } else if lit {
                    hud_outline
                } else if is_major {
                    rgba_f(235, 239, 246, alpha(0.82))
                } else {
                    rgba_f(180, 188, 202, alpha(0.45))
                };
                p.line_segment(
                    [
                        pos2(center.x + cos * tick_inner, center.y + sin * tick_inner),
                        pos2(center.x + cos * tick_outer, center.y + sin * tick_outer),
                    ],
                    Stroke::new(tick_w, tick_col),
                );

                if is_major {
                    let k = step / 2;
                    let num_pos = pos2(center.x + cos * r_nums, center.y + sin * r_nums);
                    let num_col = if in_red {
                        hud_hot_pink
                    } else if lit {
                        hud_white
                    } else {
                        hud_muted
                    };
                    draw_outlined_text(
                        p,
                        num_pos,
                        Align2::CENTER_CENTER,
                        &k.to_string(),
                        FontId::proportional(11.0),
                        num_col,
                        rgba_f(12, 14, 18, alpha(0.85)),
                        0.9,
                    );
                }
            }

            // 4. Tapered glowing RPM needle (from center hub rim to outer arc)
            if t.has_rpm {
                let (sin, cos) = a_cur.sin_cos();
                let (nx, ny) = (-sin, cos); // perpendicular normal
                let r_base = r_hub + 2.0;
                let r_tip = r_outer + 2.5;
                let w_base = 2.4;
                let w_tip = 0.7;

                let needle_quad = |dx: f32, dy: f32, inflate: f32| {
                    let wb = w_base + inflate;
                    let wt = w_tip + inflate * 0.5;
                    vec![
                        pos2(center.x + cos * r_base + nx * wb + dx, center.y + sin * r_base + ny * wb + dy),
                        pos2(center.x + cos * r_tip + nx * wt + dx, center.y + sin * r_tip + ny * wt + dy),
                        pos2(center.x + cos * r_tip - nx * wt + dx, center.y + sin * r_tip - ny * wt + dy),
                        pos2(center.x + cos * r_base - nx * wb + dx, center.y + sin * r_base - ny * wb + dy),
                    ]
                };
                // Dark drop shadow / outline
                p.add(egui::Shape::convex_polygon(needle_quad(0.0, 1.5, 0.9), rgba_f(10, 12, 16, alpha(0.85)), Stroke::NONE));
                // Needle body (bright white, tinted Vice Hot Pink glow on redline)
                let needle_col = if redlining { hud_pastel_pink } else { hud_white };
                p.add(egui::Shape::convex_polygon(needle_quad(0.0, 0.0, 0.0), needle_col, Stroke::NONE));
            }

            // 5. Curved Throttle (right, Vice Mint) & Brake (left, Vice Hot Pink)
            //    micro-arcs hugging the center gear medallion (like the game's
            //    circular wallet progress ring in the top-right HUD!).
            let r_pedal_arc = r_hub + 5.5;
            // Right arc: bottom-right (62°) up to top-right (-62°) for Throttle
            let thr_a0 = 58.0_f32.to_radians();
            let thr_a1 = -58.0_f32.to_radians();
            paint_arc_stroke(p, center, r_pedal_arc, thr_a1, thr_a0, 18, Stroke::new(2.5_f32, rgba_f(34, 36, 44, alpha(0.55))));
            if t.throttle > 0.01 {
                let a_fill = thr_a0 + (thr_a1 - thr_a0) * t.throttle.clamp(0.0, 1.0);
                paint_arc_stroke(p, center, r_pedal_arc, a_fill, thr_a0, 18, Stroke::new(2.8_f32, hud_mint));
            }
            // Left arc: bottom-left (122°) up to top-left (238°) for Brake
            let brk_a0 = 122.0_f32.to_radians();
            let brk_a1 = 238.0_f32.to_radians();
            paint_arc_stroke(p, center, r_pedal_arc, brk_a0, brk_a1, 18, Stroke::new(2.5_f32, rgba_f(34, 36, 44, alpha(0.55))));
            if t.brake > 0.01 {
                let a_fill = brk_a0 + (brk_a1 - brk_a0) * t.brake.clamp(0.0, 1.0);
                paint_arc_stroke(p, center, r_pedal_arc, brk_a0, a_fill, 18, Stroke::new(2.8_f32, hud_hot_pink));
            }

            // 6. Center Circular Gear Medallion (matched directly to the game's
            //    circular HUD medallions + Forza glowing center gear ring).
            let gear_ring_col = if reversing || redlining {
                hud_hot_pink
            } else if shift_warn {
                hud_pastel_pink
            } else {
                hud_mint
            };
            // Subtle outer halo glow
            p.circle_filled(center, r_hub + 2.5, rgba_f(14, 16, 22, alpha(0.85)));
            // Medallion charcoal disc with dark border
            p.circle_filled(center, r_hub, hud_medallion);
            p.circle_stroke(center, r_hub, Stroke::new(2.0_f32, hud_outline));
            // Inner glowing colored ring
            p.circle_stroke(center, r_hub - 4.0, Stroke::new(2.0_f32, gear_ring_col));

            let gear_text = if t.has_gear {
                match t.gear {
                    -1 => "R".to_owned(),
                    0 => "N".to_owned(),
                    g => g.to_string(),
                }
            } else if reversing {
                "R".to_owned()
            } else {
                "D".to_owned()
            };
            let gear_text_col = if t.has_gear && t.gear == 0 { hud_muted } else { gear_ring_col };
            draw_outlined_text(
                p,
                center + vec2(0.0, 0.5),
                Align2::CENTER_CENTER,
                &gear_text,
                FontId::proportional(21.0),
                gear_text_col,
                hud_outline,
                1.2,
            );

            // 7. Compact status badges tucked cleanly inside the left side of the
            //    dial (inspired by Forza's ABS/TCR indicators: HB & BRK).
            let draw_badge = |pos: Pos2, label: &str, active: bool, active_col: Color32| {
                let b_rect = Rect::from_center_size(pos, vec2(24.0, 12.5));
                let fill = if active {
                    active_col.gamma_multiply(0.28)
                } else {
                    rgba_f(22, 24, 30, alpha(0.52))
                };
                let stroke_col = if active { active_col } else { rgba_f(160, 168, 182, alpha(0.32)) };
                let text_col = if active { active_col } else { rgba_f(168, 176, 190, alpha(0.42)) };
                p.rect_filled(b_rect, 3.0, fill);
                p.rect_stroke(b_rect, 3.0, Stroke::new(1.0_f32, stroke_col), StrokeKind::Inside);
                p.text(b_rect.center(), Align2::CENTER_CENTER, label, FontId::monospace(8.0), text_col);
            };
            draw_badge(center + vec2(-42.5, -7.5), "HB", t.handbrake, hud_hot_pink);
            draw_badge(center + vec2(-42.5, 8.5), "BRK", t.brake > 0.05, hud_pastel_pink);

            // 8. Big Bold Digital Speed Readout in the open bottom-right cutout
            //    (Forza 3-digit layout with muted leading zeroes + GTA VI bold
            //    black-outlined white numerals).
            let unit_pos = pos2(rect.max.x - 10.0, center.y + 12.0);
            let unit_label = if reversing { format!("REV · {unit}") } else { unit.to_owned() };
            draw_outlined_text(
                p,
                unit_pos,
                Align2::RIGHT_CENTER,
                &unit_label,
                FontId::proportional(11.5),
                if reversing { hud_hot_pink } else { hud_muted },
                hud_outline,
                1.0,
            );

            // Render 3 fixed-width monospace slots right-aligned so digits never jump
            let d0 = (speed_disp / 100) % 10;
            let d1 = (speed_disp / 10) % 10;
            let d2 = speed_disp % 10;
            let digits = [
                (d0, speed_disp >= 100),
                (d1, speed_disp >= 10),
                (d2, true),
            ];
            let digit_font = FontId::monospace(44.0);
            let digit_step = 28.0;
            let base_x = rect.max.x - 22.0;
            let speed_y = center.y + 49.0;
            for (i, (val, active)) in digits.into_iter().enumerate() {
                let x = base_x - (2 - i) as f32 * digit_step;
                let col = if active { hud_white } else { hud_white_dim };
                let out = if active { hud_outline } else { rgba_f(14, 16, 22, alpha(0.42)) };
                draw_outlined_text(
                    p,
                    pos2(x, speed_y),
                    Align2::CENTER_CENTER,
                    &val.to_string(),
                    digit_font.clone(),
                    col,
                    out,
                    1.8,
                );
            }

            // 9. Game-HUD-style bordered Vehicle Health bar tucked cleanly below
            //    the bottom-left of the dial (exact pastel-pink + white pip +
            //    dark border style matching the top-left player health bar!).
            let hp_rect = Rect::from_min_size(pos2(rect.min.x + 16.0, rect.max.y - 16.0), vec2(74.0, 7.5));
            let hp_frac = t.health_frac.clamp(0.0, 1.0);
            let hp_fill_col = if hp_frac >= 0.35 { hud_pastel_pink } else { hud_hot_pink };
            // Background track
            p.rect_filled(hp_rect, 1.0, rgba_f(92, 72, 84, alpha(0.72)));
            let fill_w = hp_rect.width() * hp_frac;
            if fill_w > 1.0 {
                p.rect_filled(Rect::from_min_size(hp_rect.min, vec2(fill_w, hp_rect.height())), 1.0, hp_fill_col);
                // Crisp vertical white edge pip matching the in-game health bar
                if hp_frac < 0.995 {
                    let pip_x = hp_rect.min.x + fill_w;
                    p.line_segment(
                        [pos2(pip_x, hp_rect.min.y), pos2(pip_x, hp_rect.max.y)],
                        Stroke::new(1.5_f32, hud_white),
                    );
                }
            }
            p.rect_stroke(hp_rect, 1.0, Stroke::new(1.6_f32, hud_outline), StrokeKind::Outside);

            // Subtle RPM digital micro-readout right above the health bar when engine has RPM
            if t.has_rpm {
                let rpm_label = format!("{} RPM", t.rpm.round() as u32);
                let rpm_col = if redlining { hud_hot_pink } else { hud_muted };
                draw_outlined_text(
                    p,
                    pos2(hp_rect.min.x, hp_rect.min.y - 4.0),
                    Align2::LEFT_BOTTOM,
                    &rpm_label,
                    FontId::monospace(9.5),
                    rpm_col,
                    hud_outline,
                    0.9,
                );
            }

            // Subtle mint accent pip at top of center ring when engine is off
            if t.has_rpm && !t.engine_on {
                draw_outlined_text(
                    p,
                    center + vec2(0.0, -r_hub - 12.0),
                    Align2::CENTER_CENTER,
                    "ENGINE OFF",
                    FontId::monospace(8.5),
                    hud_mint_soft,
                    hud_outline,
                    0.8,
                );
            }
        });
}

/// The frame recording's mark in the upper right corner (diagnostics builds).
pub(crate) fn rec_mark(ctx: &egui::Context, text: &str) {
    egui::Area::new(egui::Id::new("victory recording"))
        .anchor(Align2::RIGHT_TOP, vec2(-16.0, 16.0))
        .interactable(false)
        .show(ctx, |ui| {
            let resp = egui::Frame::new()
                .fill(HUD_SCRIM_DARK)
                .stroke(Stroke::new(1.0f32, BAD.gamma_multiply(0.55)))
                .corner_radius(2.0)
                .inner_margin(Margin { left: 13, right: 12, top: 6, bottom: 6 })
                .show(ui, |ui| {
                    ui.label(RichText::new(text).size(14.0).strong().monospace().color(BAD));
                })
                .response;
            ui.painter().rect_filled(Rect::from_min_size(resp.rect.min, vec2(3.0, resp.rect.height())), 0.0, BAD);
        });
}

/// An achievement just reached (`crate::achieve`): a card at the top right of
/// the picture for a few seconds, its chime already played.
pub(crate) fn achievement_toast(ctx: &egui::Context) {
    let Some(toast) = crate::achieve::toast() else { return };
    let entry = &toast.entry;
    let width = if entry.platinum { 430.0 } else { 370.0 };
    egui::Area::new(egui::Id::new("victory achievement"))
        .anchor(Align2::RIGHT_TOP, vec2(-18.0, 18.0))
        .order(egui::Order::Foreground)
        .interactable(false)
        .show(ctx, |ui| {
            let resp = egui::Frame::new()
                .fill(GLASS_PANEL)
                .stroke(Stroke::new(1.0f32, ROSE_BORDER))
                .corner_radius(2.0)
                .inner_margin(Margin { left: 13, right: 12, top: 9, bottom: 9 })
                .show(ui, |ui| {
                    ui.set_width(width);
                    ui.spacing_mut().item_spacing = vec2(6.0, 3.0);
                    ui.horizontal(|ui| {
                        let (mark, _) = ui.allocate_exact_size(vec2(3.0, 12.0), Sense::hover());
                        ui.painter().rect_filled(mark, 0.0, ROSE);
                        let heading = if entry.platinum { "PLATINUM · EVERY ACHIEVEMENT" } else { "ACHIEVEMENT UNLOCKED" };
                        ui.label(RichText::new(heading).size(9.5).strong().monospace().color(ROSE_TEXT));
                        if !entry.platinum && entry.points > 0 {
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                ui.label(RichText::new(format!("{} PTS", entry.points)).size(9.5).strong().monospace().color(ROSE_TEXT));
                            });
                        }
                    });
                    ui.label(RichText::new(&entry.name).size(14.0).strong().color(TEXT));
                    if !entry.about.is_empty() {
                        ui.add(egui::Label::new(RichText::new(&entry.about).size(10.5).color(DIM)).wrap());
                    }
                })
                .response;
            ui.painter().rect_filled(Rect::from_min_size(resp.rect.min, vec2(2.0, resp.rect.height())), 0.0, ROSE);
        });
}

// ============================================================================
// Live Entry Row Helper
// ============================================================================

fn entry_row(
    ui: &mut egui::Ui,
    state: &mut MenuState,
    e: &Entry,
    subtitle: Option<(&str, Color32)>,
    inspector: &mut InspectorInfo,
) {
    let mut changed = false;
    let key = e.name();
    let active = glass_row(ui, state, key, e.label, subtitle, None, e.changed(), |ui| match e.kind {
        Kind::Bool(b) => {
            let mut on = b.get();
            if vice_toggle(ui, &mut on).changed() {
                b.set(on);
                changed = true;
            }
        }
        Kind::Number { value, min, max, decimals, unit } => {
            let mut v = value.get();
            let formatted = if matches!(e.name(), "VICTORY_HUD_OPACITY" | "VICTORY_MENU_OPACITY") {
                format!("{:.0}%", v * 100.0)
            } else if unit.is_empty() {
                format!("{v:.decimals$}")
            } else {
                format!("{v:.decimals$} {unit}")
            };
            ui.allocate_ui_with_layout(vec2(54.0, 20.0), Layout::right_to_left(Align::Center), |ui| {
                ui.label(RichText::new(formatted).size(11.5).strong().color(TEXT));
            });
            let resp = vice_slider(ui, &mut v, min, max);
            if resp.changed() {
                value.store(v);
                changed = true;
            }
            if resp.drag_stopped() || (resp.changed() && !resp.dragged()) {
                tracing::info!("menu: {} = {}", value.name, value.get());
            }
        }
    });
    if changed && let Some(apply) = e.apply {
        apply();
    }
    if active {
        *inspector = InspectorInfo {
            title: e.label.to_owned(),
            body: e.description.to_owned(),
            reset_entry: Some(e.name()),
        };
    }
}

fn entry_row_by_name(ui: &mut egui::Ui, state: &mut MenuState, name: &str, subtitle: Option<(&str, Color32)>, inspector: &mut InspectorInfo) {
    if let Some(e) = crate::live::entries().iter().find(|e| e.name() == name) {
        entry_row(ui, state, e, subtitle, inspector);
    }
}

// ============================================================================
// Tab 1: Display (Framerate Cap Dropdown, Upscaler, Frame Gen, Live PostFX)
// ============================================================================

fn display_tab(ui: &mut egui::Ui, stats: &Stats, state: &mut MenuState, inspector: &mut InspectorInfo) {
    let dlss_active = crate::dlss::dlss_ready();
    let active_upscaler = super::upscaler().unwrap_or_else(|| {
        if dlss_active {
            format!("NVIDIA DLSS {}", crate::dlss::dlss_version_label())
        } else {
            "Game Native".to_owned()
        }
    });
    let (fg_line, fg_live) = crate::framegen::status_line();

    let (profile, version) = state
        .fsr_next
        .get_or_insert_with(|| fsr_next(super::saved("fsr_profile").as_deref(), super::saved("fsr_version").as_deref()))
        .clone();
    let mut picked = (profile.clone(), version.clone());

    section_label(ui, "Performance & Frame Pacing");

    // 1. Unified Framerate Cap dropdown (replaces bool + ms slider + quick chips).
    let capped = crate::live::FRAME_INTERVAL_SET.get();
    let cur_ms = crate::live::FRAME_INTERVAL_MS.get();
    let cap_text = current_fps_cap_label(capped, cur_ms);
    let cap_modified = crate::live::FRAME_INTERVAL_SET.get() != crate::live::FRAME_INTERVAL_SET.start()
        || (cur_ms - crate::live::FRAME_INTERVAL_MS.start()).abs() > 0.05;

    let cap_active = glass_row(
        ui,
        state,
        "display.fps_cap",
        "Framerate cap",
        Some(("Applies immediately & saves across runs", DIM)),
        Some(("LIVE", TEAL_SOFT, TEAL)),
        cap_modified,
        |ui| {
            egui::ComboBox::from_id_salt("victory fps cap")
                .selected_text(RichText::new(&cap_text).size(11.5).strong().color(TEXT))
                .width(154.0)
                .show_ui(ui, |ui| {
                    for &(label, target_ms) in &FPS_CAP_PRESETS {
                        let is_selected = capped && ((target_ms <= 0.05 && cur_ms <= 0.05) || (target_ms > 0.05 && (cur_ms - target_ms).abs() < 0.2));
                        if ui.selectable_label(is_selected, label).clicked() {
                            crate::live::FRAME_INTERVAL_SET.set(true);
                            crate::live::FRAME_INTERVAL_MS.set(target_ms);
                            crate::frame::interval_changed();
                        }
                    }
                });
        },
    );
    if cap_active {
        *inspector = InspectorInfo {
            title: "Framerate Cap".to_owned(),
            body: "Locks both ReVIctory's frame clock and the game's internal limiter to a single target rate — or Uncapped for maximum FPS. Remembered across launches.".to_owned(),
            reset_entry: None,
        };
    }

    // 2. Frame Generation toggle.
    if let Some(e) = crate::live::entries().iter().find(|e| e.group == "Frame generation") {
        let fg_sub = if fg_live { (fg_line.as_str(), TEAL) } else { (fg_line.as_str(), DIM) };
        entry_row(ui, state, e, Some(fg_sub), inspector);
    }

    // 3. Upscaler Quality dropdown (shows active DLSS/FSR cleanly).
    let prof_idx = FSR_PROFILES.iter().position(|(k, _)| *k == picked.0).unwrap_or(0);
    let upscaler_sub = format!("Active: {active_upscaler}");
    let prof_active = glass_row(
        ui,
        state,
        "display.upscaler",
        "Upscaler quality",
        Some((&upscaler_sub, if dlss_active { TEAL } else { DIM })),
        Some(("NEXT RUN", ROSE_SOFT, ROSE_TEXT)),
        picked.0 != "off",
        |ui| {
            egui::ComboBox::from_id_salt("victory upscaler quality")
                .selected_text(RichText::new(FSR_PROFILES[prof_idx].1).size(11.5).color(TEXT))
                .width(154.0)
                .show_ui(ui, |ui| {
                    for &(k, label) in &FSR_PROFILES {
                        if ui.selectable_label(picked.0 == k, label).clicked() {
                            picked.0 = k.to_owned();
                        }
                    }
                });
        },
    );
    if prof_active {
        *inspector = InspectorInfo {
            title: "Upscaler Quality Preset".to_owned(),
            body: "Selects the PC upscaling render preset (Quality / Balanced / Performance) used by NVIDIA DLSS or AMD FSR on the next launch.".to_owned(),
            reset_entry: None,
        };
    }

    // 4. FSR Version dropdown (AMD FSR only; hidden while NVIDIA DLSS is active).
    if !dlss_active {
        let ver_idx = FSR_VERSIONS.iter().position(|(k, _)| *k == picked.1).unwrap_or(0);
        let ver_active = glass_row(
            ui,
            state,
            "display.fsr_ver",
            "FSR version",
            Some(("Live when PC FSR is active", DIM)),
            None,
            false,
            |ui| {
                egui::ComboBox::from_id_salt("victory fsr version")
                    .selected_text(RichText::new(FSR_VERSIONS[ver_idx].1).size(11.5).color(TEXT))
                    .width(154.0)
                    .show_ui(ui, |ui| {
                        for &(k, label) in &FSR_VERSIONS {
                            if ui.selectable_label(picked.1 == k, label).clicked() {
                                picked.1 = k.to_owned();
                            }
                        }
                    });
            },
        );
        if ver_active {
            *inspector = InspectorInfo {
                title: "AMD FSR Version".to_owned(),
                body: "Switches between FSR 3.1 and FSR 4 (where supported by the GPU). Applies immediately when running with the PC FSR upscaler.".to_owned(),
                reset_entry: None,
            };
        }
    }

    if picked != (profile, version.clone()) {
        super::save("fsr_profile", &picked.0);
        super::save("fsr_version", &picked.1);
        if picked.1 != version {
            super::choose_fsr_version(&picked.1);
        }
        tracing::info!("menu: FSR for the next start = {} (version {})", picked.0, picked.1);
        state.fsr_next = Some(picked);
    }

    section_label(ui, "Post-Processing");
    for e in crate::live::entries().iter().filter(|e| e.group == "Post-processing") {
        entry_row(ui, state, e, Some(("Switches live on next frame", DIM)), inspector);
    }

    // Compact live session summary card.
    section_label(ui, "Session Summary");
    egui::Frame::new()
        .fill(GLASS_PANEL)
        .stroke(Stroke::new(1.0f32, BORDER_SUBTLE))
        .corner_radius(2.0)
        .inner_margin(Margin::symmetric(10, 8))
        .show(ui, |ui| {
            ui.set_width((ui.available_width() - 2.0).max(160.0));
            ui.spacing_mut().item_spacing.y = 3.0;
            kv(ui, "Output", format!("{}×{}  ·  {} draws", stats.size.0, stats.size.1, stats.draws), TEXT);
            kv(ui, "Upscaler", active_upscaler, if dlss_active { TEAL } else { TEXT });
            if let Some(g) = stats.generation {
                let presented = if g.measured { format!("{:.0}", g.presented_fps) } else { format!("~{:.0}", g.presented_fps) };
                kv(ui, "Frame gen", format!("{presented} fps ({:.0} real)", g.real_fps), TEAL);
            }
            if !stats.gpu_name.is_empty() {
                kv(ui, "Adapter", stats.gpu_name.clone(), DIM);
            }
        });
}

// ============================================================================
// Tab 2: Graphics (Quality Presets + Grouped Human-Readable Game Knobs)
// ============================================================================

fn knob_label(name: &str) -> &'static str {
    match name {
        "ambientLightingQuality" => "Ambient lighting",
        "directionalShadowQuality" => "Sun shadows",
        "globalIlluminationQuality" => "Global illumination",
        "hairQuality" => "Hair",
        "lightingQuality" => "Lighting",
        "localShadowQuality" => "Local light shadows",
        "mirrorQuality" => "Mirrors",
        "particleQuality" => "Particles",
        "reflectionQuality" => "Reflections",
        "taa" => "Anti-aliasing",
        "tessellation" => "Tessellation",
        "textureQuality" => "Textures",
        "volumetricsQuality" => "Volumetrics",
        "waterQuality" => "Water",
        "decalQuality" => "Decals",
        "particleLightingQuality" => "Particle lighting",
        "scatteringVolumeQuality" => "Light scattering",
        "terrainQuality" => "Terrain",
        "terrainShadowQuality" => "Terrain shadows",
        "treeQuality" => "Trees",
        "imposterQuality" => "Far trees",
        "volumetricsLightingQuality" => "Volumetric lighting",
        "waterLightingQuality" => "Water lighting",
        "waterReflectionQuality" => "Water reflections",
        "waterRefractionQuality" => "Water refraction",
        "waterSimulationQuality" => "Water simulation",
        "waterTessellationQuality" => "Water tessellation",
        _ => "",
    }
}

fn knob_category(name: &str) -> &'static str {
    match name {
        "directionalShadowQuality" | "localShadowQuality" | "terrainShadowQuality" => "Shadows",
        "globalIlluminationQuality"
        | "ambientLightingQuality"
        | "lightingQuality"
        | "reflectionQuality"
        | "mirrorQuality"
        | "volumetricsQuality"
        | "volumetricsLightingQuality"
        | "scatteringVolumeQuality" => "Lighting & Reflections",
        "textureQuality" | "taa" | "tessellation" | "terrainQuality" | "treeQuality" | "imposterQuality" | "hairQuality" | "decalQuality" => {
            "World & Detail"
        }
        "waterQuality"
        | "waterLightingQuality"
        | "waterReflectionQuality"
        | "waterRefractionQuality"
        | "waterSimulationQuality"
        | "waterTessellationQuality"
        | "particleQuality"
        | "particleLightingQuality" => "Water & Particles",
        _ => "Other",
    }
}

fn knob_description(name: &str) -> &'static str {
    match name {
        "directionalShadowQuality" => "Sunlight shadow cascade resolution (0: 1536 px, 1: 1280 px, 2: 2048 px, 3: 4096 px). Lowering saves significant GPU shadow time.",
        "localShadowQuality" => "Shadow map tile resolution for headlights, streetlamps, and indoor lights (0: 384 px, 1–2: 512 px, 3: 1024 px).",
        "globalIlluminationQuality" => "Bounce-lighting fidelity across interiors and streets. High GPU cost in dense urban scenes.",
        "ambientLightingQuality" => "Ambient sky and bounce fill quality across world geometry.",
        "reflectionQuality" => "Reflection resolution and update fidelity on glass, water, and vehicles.",
        "taa" => "Built-in Temporal Anti-Aliasing and subpixel jitter. When DLSS or FSR is active, the upscaler handles temporal anti-aliasing.",
        "textureQuality" => "Streaming mip bias and surface detail resolution. Directly impacts VRAM usage.",
        "volumetricsQuality" => "Volumetric fog, clouds, and atmospheric light shafts.",
        "treeQuality" => "Near-field foliage density, branches, and leaf geometry detail.",
        "imposterQuality" => "Distant tree and foliage billboard quality.",
        "waterQuality" => "Ocean and water surface shading detail.",
        _ => "Adjusts this in-game graphics tier. Stage changes, then click Apply in the footer to rebuild live.",
    }
}

/// The text of value `v` of a level (used by tooltips and tests).
pub(crate) fn knob_value(name: &str, v: u32) -> String {
    match (name, v) {
        ("directionalShadowQuality", 0) => "1536 px cascades".to_owned(),
        ("directionalShadowQuality", 1) => "1280 px cascades".to_owned(),
        ("directionalShadowQuality", 2) => "2048 px cascades".to_owned(),
        ("directionalShadowQuality", 3) => "4096 px cascades".to_owned(),
        ("localShadowQuality", 0) => "384 px tiles".to_owned(),
        ("localShadowQuality", 1 | 2) => format!("512 px tiles ({v})"),
        ("localShadowQuality", 3) => "1024 px tiles".to_owned(),
        ("taa", 0) => "Off (no TAA, no jitter)".to_owned(),
        ("taa", 1) => "TAA (Standard)".to_owned(),
        ("taa", 2) => "TAA High (with pre-pass)".to_owned(),
        _ => format!("Level {v}"),
    }
}

/// Human-readable short value for the inline stepper.
fn knob_short_value(name: &str, v: u32) -> String {
    match (name, v) {
        ("directionalShadowQuality", 0) => "Med · 1536".to_owned(),
        ("directionalShadowQuality", 1) => "Low · 1280".to_owned(),
        ("directionalShadowQuality", 2) => "High · 2048".to_owned(),
        ("directionalShadowQuality", 3) => "Ultra · 4096".to_owned(),
        ("localShadowQuality", 0) => "Low · 384".to_owned(),
        ("localShadowQuality", 1) => "Med · 512".to_owned(),
        ("localShadowQuality", 2) => "High · 512+".to_owned(),
        ("localShadowQuality", 3) => "Ultra · 1024".to_owned(),
        ("taa", 0) => "Off".to_owned(),
        ("taa", 1) => "TAA".to_owned(),
        ("taa", 2) => "TAA High".to_owned(),
        (_, 0) => "Low".to_owned(),
        (_, 1) => "Medium".to_owned(),
        (_, 2) => "High".to_owned(),
        (_, 3) => "Ultra".to_owned(),
        _ => format!("Tier {v}"),
    }
}

fn knob_choices(k: &TitleKnob) -> std::ops::RangeInclusive<u32> {
    0..=k.max.min(3).max(k.value).max(k.start)
}

/// Stages a one-click quality preset across available title knobs.
fn stage_quality_preset(state: &mut MenuState, knobs: &[TitleKnob], tier: u32) {
    state.title_edits.clear();
    for k in knobs {
        if k.name == "taa" {
            continue;
        }
        let max_v = *knob_choices(k).end();
        let target = if k.name == "directionalShadowQuality" {
            match tier {
                0 => 1, // 1280 px
                1 => 0, // 1536 px
                2 => 2, // 2048 px
                _ => 3, // 4096 px
            }
            .min(max_v)
        } else {
            tier.min(max_v)
        };
        if target != k.value {
            state.title_edits.push((k.name, target));
        }
    }
}

fn graphics_tab(ui: &mut egui::Ui, state: &mut MenuState, inspector: &mut InspectorInfo) {
    let settings = super::feed::title_settings();
    let Some(settings) = settings.as_ref() else {
        ui.add_space(6.0);
        note(ui, "Waiting for the game to publish its graphics quality settings...", DIM);
        return;
    };
    let editable = settings.edit.is_ok();
    if let Err(why) = &settings.edit {
        note(ui, why, AMBER);
        ui.add_space(4.0);
    }

    // Outcome toast (Applied / Waiting / Refused) if recent.
    if let Some((outcome, what, at)) = &settings.done {
        use super::feed::Outcome;
        let age = at.elapsed().as_secs_f32();
        match outcome {
            Outcome::Waiting => {
                note(ui, &format!("{what} ({age:.0}s)"), AMBER);
                ui.add_space(4.0);
            }
            Outcome::Refused => {
                note(ui, what, BAD);
                ui.add_space(4.0);
            }
            Outcome::Applied if age < 15.0 => {
                note(ui, what, TEAL);
                ui.add_space(4.0);
            }
            Outcome::Applied => {}
        }
    }

    section_label(ui, "Quick Quality Preset");
    let sync_status = match settings.update {
        (0, _) | (_, None) => format!("{} knobs · {:.0}s ago", settings.knobs.len(), settings.at.elapsed().as_secs_f32()),
        (n, Some(ago)) if ago < 2.0 => format!("{} knobs · sync active ({n})", settings.knobs.len()),
        (_, Some(ago)) => format!("{} knobs · last sync {ago:.0}s ago", settings.knobs.len()),
    };
    ui.label(RichText::new(sync_status).size(10.0).color(FAINT));
    egui::Frame::new()
        .fill(GLASS_PANEL)
        .stroke(Stroke::new(1.0f32, BORDER_SUBTLE))
        .corner_radius(2.0)
        .inner_margin(Margin::symmetric(8, 7))
        .show(ui, |ui| {
            ui.set_width((ui.available_width() - 2.0).max(160.0));
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = vec2(6.0, 4.0);
                for (label, tier) in [("Performance", 0), ("Balanced", 1), ("High", 2), ("Ultra", 3)] {
                    if chip_button(ui, label, false, editable).clicked() {
                        stage_quality_preset(state, &settings.knobs, tier);
                    }
                }
            });
        });

    let categories = ["Shadows", "Lighting & Reflections", "World & Detail", "Water & Particles", "Other"];
    for (cat_idx, cat) in categories.iter().enumerate() {
        let group: Vec<&TitleKnob> = settings.knobs.iter().filter(|k| knob_category(k.name) == *cat).collect();
        if group.is_empty() {
            continue;
        }
        ui.add_space(4.0);
        egui::CollapsingHeader::new(RichText::new(cat.to_ascii_uppercase()).size(10.5).strong().color(ROSE_TEXT))
            .id_salt(("gfx cat", *cat))
            .default_open(cat_idx < 3)
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 4.0;
                for k in group {
                    let chosen = state.title_edits.iter().find(|(n, _)| *n == k.name).map_or(k.value, |e| e.1);
                    let edited = chosen != k.value;
                    let nice = knob_label(k.name);
                    let display = if nice.is_empty() { k.name } else { nice };
                    let choices: Vec<u32> = knob_choices(k).collect();
                    let pos = choices.iter().position(|&v| v == chosen).unwrap_or(0);
                    let short = knob_short_value(k.name, chosen);
                    let mut next_pick = chosen;

                    let active = glass_row(
                        ui,
                        state,
                        k.name,
                        display,
                        None,
                        if edited { Some(("PENDING", ROSE_SOFT, ROSE_TEXT)) } else { None },
                        edited || k.value != k.start,
                        |ui| {
                            let delta = vice_stepper(ui, &short, edited, editable);
                            if delta != 0 && !choices.is_empty() {
                                let next_idx = (pos as i32 + delta).rem_euclid(choices.len() as i32) as usize;
                                next_pick = choices[next_idx];
                            }
                        },
                    );
                    if next_pick != chosen {
                        state.title_edits.retain(|(n, _)| *n != k.name);
                        if next_pick != k.value {
                            state.title_edits.push((k.name, next_pick));
                        }
                    }
                    if active {
                        let extra = if edited {
                            format!(" Pending: {} (live: {}).", knob_value(k.name, chosen), knob_value(k.name, k.value))
                        } else {
                            format!(" Current: {}.", knob_value(k.name, k.value))
                        };
                        *inspector = InspectorInfo {
                            title: display.to_owned(),
                            body: format!("{}{}", knob_description(k.name), extra),
                            reset_entry: None,
                        };
                    }
                }
            });
    }
}

// ============================================================================
// Tab 3: Overlay (F3 HUD Style, Position, Opacity, Scale, Metrics & Tabs)
// ============================================================================

fn overlay_tab(ui: &mut egui::Ui, state: &mut MenuState, inspector: &mut InspectorInfo) {
    section_label(ui, "F3 Performance HUD");

    let mut hud_on = super::hud_shown();
    let shown_active = glass_row(
        ui,
        state,
        "overlay.hud_shown",
        "Show F3 HUD",
        Some(("Hotkey: F3 · Remembers state across restarts", DIM)),
        Some(("LIVE", TEAL_SOFT, TEAL)),
        hud_on,
        |ui| {
            if vice_toggle(ui, &mut hud_on).changed() {
                super::set_hud(hud_on);
            }
        },
    );
    if shown_active {
        *inspector = InspectorInfo {
            title: "Show F3 Performance HUD".to_owned(),
            body: "Toggles the in-game F3 telemetry overlay. Your open or closed choice is saved in overlay.txt and restored on the next launch.".to_owned(),
            reset_entry: None,
        };
    }

    let cur_style = crate::live::hud_style();
    let style_active = glass_row(
        ui,
        state,
        "overlay.hud_style",
        "HUD layout",
        Some(("Frameless, Compact Bar, Telemetry Card, or Compact Badge", DIM)),
        Some(("LIVE", TEAL_SOFT, TEAL)),
        false,
        |ui| {
            egui::ComboBox::from_id_salt("victory hud style")
                .selected_text(RichText::new(cur_style.label()).size(11.5).strong().color(TEXT))
                .width(154.0)
                .show_ui(ui, |ui| {
                    for s in HudStyle::ALL {
                        if ui.selectable_label(cur_style == s, s.label()).clicked() {
                            crate::live::set_hud_style(s);
                        }
                    }
                });
        },
    );
    if style_active {
        *inspector = InspectorInfo {
            title: "F3 HUD Layout".to_owned(),
            body: "Choose how the F3 performance overlay is drawn: Frameless (shadowed telemetry with no box), Compact Bar, Telemetry Card, or Compact Badge.".to_owned(),
            reset_entry: None,
        };
    }

    let cur_corner = crate::live::hud_corner();
    let corner_active = glass_row(
        ui,
        state,
        "overlay.hud_corner",
        "HUD position",
        None,
        None,
        false,
        |ui| {
            egui::ComboBox::from_id_salt("victory hud corner")
                .selected_text(RichText::new(cur_corner.label()).size(11.5).color(TEXT))
                .width(154.0)
                .show_ui(ui, |ui| {
                    for c in HudCorner::ALL {
                        if ui.selectable_label(cur_corner == c, c.label()).clicked() {
                            crate::live::set_hud_corner(c);
                        }
                    }
                });
        },
    );
    if corner_active {
        *inspector = InspectorInfo {
            title: "F3 HUD Position".to_owned(),
            body: "Anchors the F3 overlay to any corner of the screen (Horizontal Ticker switches between top-center and bottom-center).".to_owned(),
            reset_entry: None,
        };
    }

    entry_row_by_name(ui, state, "VICTORY_HUD_OPACITY", None, inspector);
    entry_row_by_name(ui, state, "VICTORY_OVERLAY_SCALE", None, inspector);

    section_label(ui, "F3 HUD Metrics");
    entry_row_by_name(ui, state, "VICTORY_HUD_GRAPH", None, inspector);
    entry_row_by_name(ui, state, "VICTORY_HUD_CPU_RAM", None, inspector);
    entry_row_by_name(ui, state, "VICTORY_HUD_DEV", Some(("Submit ms & Late command lists", DIM)), inspector);

    section_label(ui, "Vehicle Speedometer");

    let mut speedo_on = super::speedo_enabled();
    let speedo_active = glass_row(
        ui,
        state,
        "overlay.vehicle_speedo",
        "Show Vehicle Speedometer",
        Some(("Bottom-right RPM, speed, gear & pedals · Only shown in vehicles", DIM)),
        Some(("LIVE", TEAL_SOFT, TEAL)),
        speedo_on,
        |ui| {
            if vice_toggle(ui, &mut speedo_on).changed() {
                super::set_speedo(speedo_on);
            }
        },
    );
    if speedo_active {
        *inspector = InspectorInfo {
            title: "Vehicle Speedometer HUD".to_owned(),
            body: "Displays a live automotive telemetry cluster in the bottom-right corner with speed, real RPM tachometer, gear indicator, throttle/brake/steering bars, handbrake status, vehicle health, and model name. Off by default and automatically hidden whenever you are on foot.".to_owned(),
            reset_entry: None,
        };
    }

    let speedo_metric = super::speedo_metric();
    let unit_active = glass_row(
        ui,
        state,
        "overlay.vehicle_speedo_unit",
        "Speedometer units",
        Some(("Switch between miles per hour and kilometers per hour", DIM)),
        Some(("LIVE", TEAL_SOFT, TEAL)),
        speedo_metric,
        |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                if ui.selectable_label(!speedo_metric, RichText::new("MPH").size(11.0).strong()).clicked() {
                    super::set_speedo_metric(false);
                }
                if ui.selectable_label(speedo_metric, RichText::new("KM/H").size(11.0).strong()).clicked() {
                    super::set_speedo_metric(true);
                }
            });
        },
    );
    if unit_active {
        *inspector = InspectorInfo {
            title: "Speedometer Units".to_owned(),
            body: "Choose whether the bottom-right vehicle speedometer displays speed in MPH or KM/H. Saved in overlay.txt.".to_owned(),
            reset_entry: None,
        };
    }

    section_label(ui, "F1 Menu Layout");

    let cur_layout = crate::live::menu_layout();
    let layout_active = glass_row(
        ui,
        state,
        "overlay.menu_layout",
        "Menu position",
        Some(("Left drawer, Right drawer, or movable Floating window", DIM)),
        Some(("LIVE", TEAL_SOFT, TEAL)),
        cur_layout != MenuLayout::Left,
        |ui| {
            egui::ComboBox::from_id_salt("victory menu layout")
                .selected_text(RichText::new(cur_layout.label()).size(11.5).strong().color(TEXT))
                .width(154.0)
                .show_ui(ui, |ui| {
                    for mode in MenuLayout::ALL {
                        if ui.selectable_label(cur_layout == mode, mode.label()).clicked() {
                            crate::live::set_menu_layout(mode);
                        }
                    }
                });
        },
    );
    if layout_active {
        *inspector = InspectorInfo {
            title: "F1 Menu Position".to_owned(),
            body: "Dock the F1 menu on the Left or Right side (drag the inner edge to resize), or switch to Floating Window to drag it anywhere by its header bar and resize from any edge or bottom-right corner.".to_owned(),
            reset_entry: None,
        };
    }

    entry_row_by_name(ui, state, "VICTORY_MENU_WIDTH", Some(("Or drag the menu edge directly", DIM)), inspector);
    if cur_layout == MenuLayout::Floating {
        entry_row_by_name(ui, state, "VICTORY_MENU_HEIGHT", Some(("Or drag the bottom edge or corner", DIM)), inspector);
    }
    entry_row_by_name(ui, state, "VICTORY_MENU_OPACITY", None, inspector);

    let reset_active = glass_row(
        ui,
        state,
        "overlay.menu_reset",
        "Window placement",
        Some((
            if cur_layout == MenuLayout::Floating {
                "Drag header to move · Drag edges or corner to resize"
            } else {
                "Switch to Floating Window to drag anywhere on screen"
            },
            DIM,
        )),
        None,
        false,
        |ui| {
            if chip_button(ui, "Reset Size", false, true).clicked() {
                crate::live::reset_menu_window();
            }
            if cur_layout == MenuLayout::Floating && chip_button(ui, "Center", false, true).clicked() {
                crate::live::save_menu_pos(0.5, 0.5);
            }
        },
    );
    if reset_active {
        *inspector = InspectorInfo {
            title: "F1 Window Placement".to_owned(),
            body: "Re-centers the floating F1 window on screen or resets its width, height, and opacity back to defaults.".to_owned(),
            reset_entry: None,
        };
    }

    section_label(ui, "Interface & Extra Tabs");
    entry_row_by_name(ui, state, "VICTORY_MENU_PASSTHROUGH", Some(("Keep controlling the game while F1 menu is open", DIM)), inspector);
    entry_row_by_name(ui, state, "VICTORY_CHEATS", Some(("Adds Cheats tab to F1 menu", DIM)), inspector);
    entry_row_by_name(ui, state, "VICTORY_DEV_MODE", Some(("Adds Dev & Tunables tabs (telemetry, tools & live tunables)", DIM)), inspector);
}

// ============================================================================
// Tab 4: Achievements (kept on this PC from the title's own updates)
// ============================================================================

/// The achievements the title sent, kept on this PC (`crate::achieve`): what
/// was unlocked when, and what is left. The names, the points and the
/// descriptions are the service's, so they come from the player's own
/// `achievements-list.txt` when there is one; none ships here.
fn achievements_tab(ui: &mut egui::Ui, state: &mut MenuState, inspector: &mut InspectorInfo) {
    let list = crate::achieve::all();
    let (got, total, points, most) = crate::achieve::totals();
    section_label(ui, "Achievements Kept on This PC");
    egui::Frame::new()
        .fill(GLASS_PANEL)
        .stroke(Stroke::new(1.0f32, BORDER_SUBTLE))
        .corner_radius(2.0)
        .inner_margin(Margin::symmetric(10, 8))
        .show(ui, |ui| {
            ui.set_width((ui.available_width() - 2.0).max(160.0));
            ui.spacing_mut().item_spacing.y = 3.0;
            let colour = if total > 0 && got == total { ROSE } else { TEXT };
            kv(ui, "Unlocked", format!("{got} of {total}"), colour);
            kv(ui, "Points", format!("{points} of {most}"), TEXT);
            ui.label(
                RichText::new(
                    "Kept in %LOCALAPPDATA%\\revictory\\achievements.txt. Names and points come from \
                     achievements-list.txt beside it (none ships with ReVIctory).",
                )
                .size(10.0)
                .color(FAINT),
            );
        });
    if list.is_empty() {
        ui.add_space(4.0);
        note(
            ui,
            "No achievements yet: each one the game unlocks appears here, with a card and a chime \
             at the moment it is reached.",
            DIM,
        );
        return;
    }
    section_label(ui, "The List");
    for (entry, at) in &list {
        let key = format!("achievements.{}", entry.id);
        let label = format!("{}  {}", if at.is_some() { "★" } else { "☆" }, entry.name);
        let subtitle = if entry.about.is_empty() { "No description on this PC".to_owned() } else { entry.about.clone() };
        let points = (entry.points > 0).then(|| format!("{} PTS", entry.points));
        let date = at.map(crate::achieve::format_date).unwrap_or_else(|| "—".to_owned());
        let earned = at.is_some();
        let active = glass_row(
            ui,
            state,
            &key,
            &label,
            Some((subtitle.as_str(), if earned { DIM } else { FAINT })),
            points.as_deref().map(|p| (p, ROSE_SOFT, ROSE)),
            false,
            |ui| {
                ui.label(RichText::new(&date).size(10.0).monospace().color(if earned { ROSE_TEXT } else { FAINT }));
            },
        );
        if active {
            let when = if earned { format!("Unlocked on {date}.") } else { "Not unlocked yet.".to_owned() };
            *inspector = InspectorInfo { title: entry.name.clone(), body: format!("{subtitle} {when}"), reset_entry: None };
        }
    }
}

// ============================================================================
// Tab 5: Cheats (Revamped Story Mode Trainer)
// ============================================================================

fn cheat_description(cheat: super::feed::Cheat) -> &'static str {
    use super::feed::Cheat;
    match cheat {
        Cheat::Heal => "Refills the player's health to full immediately.",
        Cheat::ClearWanted => "Clears all active wanted stars immediately.",
        Cheat::WantedUp => "Raises the current wanted level by one star.",
        Cheat::WantedDown => "Lowers the current wanted level by one star.",
        Cheat::NeverWanted(_) => "Continuously clears wanted level while enabled so police never pursue you.",
        Cheat::RepairVehicle => "Restores the current vehicle's body, panels, and engine health.",
        Cheat::VehicleGodMode(_) => "Continuously repairs your current vehicle on every tick while driving.",
        Cheat::FlipVehicle => "Levels an overturned vehicle upright and clears any frozen state.",
        Cheat::DeleteVehicle => "Removes your current vehicle (or the last vehicle you spawned).",
        Cheat::WarpIntoLastVehicle => "Warps the player directly into the driver seat of the last spawned vehicle.",
        Cheat::NextWeather => "Cycles the world to the next weather type.",
        Cheat::SetWeather { .. } => "Switches the world immediately to the chosen weather type (with optional lock).",
        Cheat::SetHour(_) | Cheat::SetTime { .. } => "Sets the in-game clock to the chosen time of day.",
        Cheat::FreezeTime(_) => "Pauses or resumes the in-game time-of-day clock.",
        Cheat::SpawnVehicle { .. } => "Spawns any vehicle from the game's live catalog on the ground with active physics, optionally seating you inside.",
        Cheat::GiveWeapon { .. } => "Grants any weapon from the game's live weapon catalog with full ammo (when applicable), optionally equipping it straight into your hand.",
        Cheat::AddCash => "Grants ~$100,000 through the game's reward transaction.",
        Cheat::GodMode(_) => "Continuously refills player health while enabled.",
        Cheat::InfiniteAmmo(_) => "Continuously refills the active clip and reserve ammo for equipped firearms, throwables, and mounted vehicle weapons.",
        Cheat::InfiniteStamina(_) => "Continuously pins player sprint and motion stamina so it never drains.",
        Cheat::TeleportWaypoint => "Teleports your active vehicle (or player ped) directly to your GPS map waypoint with ground-height lookup.",
        Cheat::SetTimeScale(_) => "Changes global simulation speed from 0.1x slow-motion up to 3.0x fast-forward.",
        Cheat::SetGravity(_) => "Changes global world Z-gravity across physics, vehicles, peds, jump arcs, and cloth (default -9.8 m/s²).",
        Cheat::RevealMap(_) => "Instantly reveals the entire pause map and minimap by disabling Fog-of-War compositing live.",
        Cheat::FreeCam(_) => "Detaches the camera via the per-frame camera hook. Close F1 for direct mouse aim + WASD (or hold RMB to aim with Move: ON). E/Space up, Q/Ctrl down, Shift 4×, Alt 0.2×.",
        Cheat::TeleportToFreeCam => "Warps your current vehicle (or player ped) straight to the current Free-Cam world position.",
        Cheat::RefreshTunables => "Scans all Live Tunable Manager groups and their RAGE parStructure fields from memory.",
        Cheat::ApplyTunableEdit => "Applies queued live tunable edits directly into the game's registered tuning objects.",
        Cheat::EquipClothing { .. } => "Streams (if needed) and equips an outfit or individual clothing item live on your active character.",
        Cheat::RemoveClothing { .. } => "Removes the selected outfit or clothing item from your active character.",
        Cheat::RefreshCatalogs => "Re-scans the game's live vehicle, weapon, weather, and active character wardrobe catalogs.",
    }
}

const CHEAT_HOURS: [(u8, &str); 4] = [(6, "06:00"), (12, "12:00"), (18, "18:00"), (0, "00:00")];
const CHEAT_TIME_SCALES: [(f32, &str); 4] = [(0.25, "0.25×"), (0.5, "0.5×"), (1.0, "1.0×"), (2.0, "2.0×")];
const CHEAT_FOV_PRESETS: [(f32, &str); 4] = [(55.0, "55°"), (70.0, "70°"), (85.0, "85°"), (100.0, "100°")];
const CHEAT_GRAVITY_PRESETS: [(f32, &str); 6] = [
    (-9.8, "Normal"),
    (-1.62, "Moon"),
    (-3.5, "Low"),
    (0.0, "Zero-G"),
    (-20.0, "Heavy"),
    (9.8, "Reverse"),
];

fn cheats_tab(ui: &mut egui::Ui, state: &mut MenuState, inspector: &mut InspectorInfo) {
    use super::feed::{Cheat, Outcome};
    let cheats = super::feed::cheats();
    let Some(each) = cheats.each.as_ref() else {
        note(ui, "Verifying game functions once loaded...", AMBER);
        return;
    };
    let allowed_of = |c: Cheat| each.iter().find(|e| e.0 == c.kind()).map_or(Err("Not checked.".to_owned()), |e| e.1.clone());

    let vehicles = super::feed::vehicles();
    let weapons = super::feed::weapons();
    let weather_cat = super::feed::weathers();
    let clothing_cat = super::feed::clothing();

    // Auto-request live catalogs the first time the tab is opened while empty.
    if !state.cheats_catalog_requested
        && (vehicles.is_empty()
            || weapons.is_empty()
            || weather_cat.entries.is_empty()
            || (clothing_cat.outfits.is_empty() && clothing_cat.items.is_empty()))
        && allowed_of(Cheat::RefreshCatalogs).is_ok()
    {
        state.cheats_catalog_requested = true;
        super::feed::request_cheat(Cheat::RefreshCatalogs);
    }

    // Recent status banner at the top of the tab for immediate feedback.
    if let Some((_, outcome, what, at)) = cheats.done.last()
        && at.elapsed().as_secs_f32() < 18.0
    {
        let col = match outcome {
            Outcome::Waiting => AMBER,
            Outcome::Refused => BAD,
            Outcome::Applied => TEAL,
        };
        note(ui, what, col);
        ui.add_space(2.0);
    }

    // ------------------------------------------------------------------------
    // 1. Player & Wanted
    // ------------------------------------------------------------------------
    section_label(ui, "Player & Wanted");

    let god_ok = allowed_of(Cheat::GodMode(false)).is_ok();
    let mut god = super::feed::god_mode();
    let god_active = glass_row(ui, state, "cheat.god", "God mode", Some(("Continuously refills player health", DIM)), None, god, |ui| {
        ui.add_enabled_ui(god_ok, |ui| {
            if vice_toggle(ui, &mut god).changed() {
                super::feed::request_cheat(Cheat::GodMode(god));
            }
        });
    });
    if god_active {
        *inspector = InspectorInfo {
            title: "God Mode".to_owned(),
            body: cheat_description(Cheat::GodMode(false)).to_owned(),
            reset_entry: None,
        };
    }

    let nw_ok = allowed_of(Cheat::NeverWanted(false)).is_ok();
    let mut never_wanted = super::feed::never_wanted();
    let nw_active = glass_row(
        ui,
        state,
        "cheat.never_wanted",
        "Never wanted",
        Some(("Keeps police wanted level at 0", DIM)),
        None,
        never_wanted,
        |ui| {
            ui.add_enabled_ui(nw_ok, |ui| {
                if vice_toggle(ui, &mut never_wanted).changed() {
                    super::feed::request_cheat(Cheat::NeverWanted(never_wanted));
                }
            });
        },
    );
    if nw_active {
        *inspector = InspectorInfo {
            title: "Never Wanted".to_owned(),
            body: cheat_description(Cheat::NeverWanted(false)).to_owned(),
            reset_entry: None,
        };
    }

    let ammo_ok = allowed_of(Cheat::InfiniteAmmo(false)).is_ok();
    let mut inf_ammo = super::feed::infinite_ammo();
    let ammo_active = glass_row(
        ui,
        state,
        "cheat.inf_ammo",
        "Infinite ammo",
        Some(("Bottomless clip & reserve (on-foot + vehicle)", DIM)),
        None,
        inf_ammo,
        |ui| {
            ui.add_enabled_ui(ammo_ok, |ui| {
                if vice_toggle(ui, &mut inf_ammo).changed() {
                    super::feed::request_cheat(Cheat::InfiniteAmmo(inf_ammo));
                }
            });
        },
    );
    if ammo_active {
        *inspector = InspectorInfo {
            title: "Infinite Ammo".to_owned(),
            body: cheat_description(Cheat::InfiniteAmmo(false)).to_owned(),
            reset_entry: None,
        };
    }

    let stam_ok = allowed_of(Cheat::InfiniteStamina(false)).is_ok();
    let mut inf_stamina = super::feed::infinite_stamina();
    let stam_active = glass_row(
        ui,
        state,
        "cheat.inf_stamina",
        "Infinite stamina",
        Some(("Pins player sprint & motion stamina", DIM)),
        None,
        inf_stamina,
        |ui| {
            ui.add_enabled_ui(stam_ok, |ui| {
                if vice_toggle(ui, &mut inf_stamina).changed() {
                    super::feed::request_cheat(Cheat::InfiniteStamina(inf_stamina));
                }
            });
        },
    );
    if stam_active {
        *inspector = InspectorInfo {
            title: "Infinite Stamina".to_owned(),
            body: cheat_description(Cheat::InfiniteStamina(false)).to_owned(),
            reset_entry: None,
        };
    }

    let wp_ok = allowed_of(Cheat::TeleportWaypoint).is_ok();
    let wp_active = glass_row(
        ui,
        state,
        "cheat.tp_waypoint",
        "Map waypoint",
        Some(("Teleports vehicle or ped to GPS marker", DIM)),
        None,
        false,
        |ui| {
            if chip_button(ui, "Teleport", wp_ok, wp_ok).clicked() {
                super::feed::request_cheat(Cheat::TeleportWaypoint);
            }
        },
    );
    if wp_active {
        *inspector = InspectorInfo {
            title: "Teleport to Map Waypoint".to_owned(),
            body: cheat_description(Cheat::TeleportWaypoint).to_owned(),
            reset_entry: None,
        };
    }

    let heal_ok = allowed_of(Cheat::Heal).is_ok();
    let cash_ok = allowed_of(Cheat::AddCash).is_ok();
    let clear_ok = allowed_of(Cheat::ClearWanted).is_ok();
    let up_ok = allowed_of(Cheat::WantedUp).is_ok();
    let down_ok = allowed_of(Cheat::WantedDown).is_ok();
    let quick_active = glass_row(ui, state, "cheat.quick_player", "Quick actions", None, None, false, |ui| {
        if chip_button(ui, "+1 ★", false, up_ok).clicked() {
            super::feed::request_cheat(Cheat::WantedUp);
        }
        if chip_button(ui, "-1 ★", false, down_ok).clicked() {
            super::feed::request_cheat(Cheat::WantedDown);
        }
        if chip_button(ui, "Clear ★", false, clear_ok).clicked() {
            super::feed::request_cheat(Cheat::ClearWanted);
        }
        if chip_button(ui, "+$100K", false, cash_ok).clicked() {
            super::feed::request_cheat(Cheat::AddCash);
        }
        if chip_button(ui, "Heal", false, heal_ok).clicked() {
            super::feed::request_cheat(Cheat::Heal);
        }
    });
    if quick_active {
        *inspector = InspectorInfo {
            title: "Quick Player Actions".to_owned(),
            body: "Instantly refill health, add $100,000, or adjust your wanted level.".to_owned(),
            reset_entry: None,
        };
    }

    // ------------------------------------------------------------------------
    // 2. Vehicle Spawner (Live Catalog + Search + Class Filter + Spawn Inside)
    // ------------------------------------------------------------------------
    section_label(ui, &format!("Vehicle Spawner ({})", vehicles.len()));

    let spawn_ok = allowed_of(Cheat::SpawnVehicle { hash: 0, warp_in: false }).is_ok();
    let mut veh_classes: Vec<String> = Vec::new();
    for v in &vehicles {
        if !v.class_name.is_empty() && !veh_classes.contains(&v.class_name) {
            veh_classes.push(v.class_name.clone());
        }
    }
    veh_classes.sort();

    let needle = state.veh_search.trim().to_ascii_lowercase();
    let filtered_vehicles: Vec<&super::feed::VehicleEntry> = vehicles
        .iter()
        .filter(|v| {
            let class_ok = state.veh_class.is_empty() || v.class_name == state.veh_class;
            let text_ok = needle.is_empty()
                || v.display_label().to_ascii_lowercase().contains(&needle)
                || v.class_name.to_ascii_lowercase().contains(&needle);
            class_ok && text_ok
        })
        .collect();

    if (state.veh_selected_hash == 0 || !filtered_vehicles.iter().any(|v| v.hash == state.veh_selected_hash))
        && let Some(first) = filtered_vehicles.first()
    {
        state.veh_selected_hash = first.hash;
    }
    let selected_veh_label = filtered_vehicles
        .iter()
        .find(|v| v.hash == state.veh_selected_hash)
        .map(|v| format!("{}  [{}]", v.display_label(), v.class_name))
        .unwrap_or_else(|| {
            if vehicles.is_empty() {
                "Waiting for game catalog...".to_owned()
            } else {
                "No matching vehicles".to_owned()
            }
        });

    egui::Frame::new()
        .fill(GLASS_PANEL)
        .stroke(Stroke::new(1.0f32, BORDER_SUBTLE))
        .corner_radius(2.0)
        .inner_margin(Margin::symmetric(10, 8))
        .show(ui, |ui| {
            ui.set_width((ui.available_width() - 2.0).max(160.0));
            ui.spacing_mut().item_spacing = vec2(6.0, 6.0);

            // Row 1: Search box + Class dropdown
            ui.horizontal(|ui| {
                let search_w = (ui.available_width() - 146.0).max(110.0);
                ui.add(
                    egui::TextEdit::singleline(&mut state.veh_search)
                        .hint_text("Search vehicle...")
                        .desired_width(search_w),
                );
                let cls_text = if state.veh_class.is_empty() { "All classes" } else { state.veh_class.as_str() };
                egui::ComboBox::from_id_salt("cheat veh class")
                    .selected_text(RichText::new(cls_text).size(11.0).color(TEXT))
                    .width(134.0)
                    .show_ui(ui, |ui| {
                        if ui.selectable_label(state.veh_class.is_empty(), "All classes").clicked() {
                            state.veh_class.clear();
                        }
                        for cls in &veh_classes {
                            if ui.selectable_label(state.veh_class == *cls, cls).clicked() {
                                state.veh_class = cls.clone();
                            }
                        }
                    });
            });

            // Row 2: Vehicle dropdown (real localized vehicle names!)
            let combo_w = (ui.available_width() - 4.0).max(160.0);
            egui::ComboBox::from_id_salt("cheat veh select")
                .selected_text(RichText::new(&selected_veh_label).size(11.5).strong().color(TEXT))
                .width(combo_w)
                .height(260.0)
                .show_ui(ui, |ui| {
                    for v in &filtered_vehicles {
                        let label = format!("{}  ·  {}", v.display_label(), v.class_name);
                        if ui.selectable_label(state.veh_selected_hash == v.hash, label).clicked() {
                            state.veh_selected_hash = v.hash;
                        }
                    }
                });

            // Row 3: Spawn in Vehicle toggle + Spawn button
            ui.horizontal(|ui| {
                vice_toggle(ui, &mut state.veh_spawn_inside);
                ui.label(RichText::new("Spawn in vehicle").size(11.5).color(if state.veh_spawn_inside { TEXT } else { DIM }));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let can_spawn = spawn_ok && state.veh_selected_hash != 0;
                    if chip_button(ui, "Spawn Vehicle", can_spawn, can_spawn).clicked() {
                        super::feed::request_cheat(Cheat::SpawnVehicle {
                            hash: state.veh_selected_hash,
                            warp_in: state.veh_spawn_inside,
                        });
                    }
                    if chip_button(ui, "↻", false, allowed_of(Cheat::RefreshCatalogs).is_ok()).on_hover_text("Refresh live catalogs").clicked() {
                        super::feed::request_cheat(Cheat::RefreshCatalogs);
                    }
                });
            });
        });

    // Vehicle controls row + Vehicle God Mode
    let vgod_ok = allowed_of(Cheat::VehicleGodMode(false)).is_ok();
    let mut vgod = super::feed::vehicle_god_mode();
    let vgod_active = glass_row(
        ui,
        state,
        "cheat.veh_god",
        "Vehicle god mode",
        Some(("Continuously repairs your active vehicle", DIM)),
        None,
        vgod,
        |ui| {
            ui.add_enabled_ui(vgod_ok, |ui| {
                if vice_toggle(ui, &mut vgod).changed() {
                    super::feed::request_cheat(Cheat::VehicleGodMode(vgod));
                }
            });
        },
    );
    if vgod_active {
        *inspector = InspectorInfo {
            title: "Vehicle God Mode".to_owned(),
            body: cheat_description(Cheat::VehicleGodMode(false)).to_owned(),
            reset_entry: None,
        };
    }

    let rep_ok = allowed_of(Cheat::RepairVehicle).is_ok();
    let flip_ok = allowed_of(Cheat::FlipVehicle).is_ok();
    let warp_ok = allowed_of(Cheat::WarpIntoLastVehicle).is_ok();
    let del_ok = allowed_of(Cheat::DeleteVehicle).is_ok();
    let vutil_active = glass_row(ui, state, "cheat.veh_utils", "Vehicle actions", None, None, false, |ui| {
        if chip_button(ui, "Delete", false, del_ok).clicked() {
            super::feed::request_cheat(Cheat::DeleteVehicle);
        }
        if chip_button(ui, "Enter Last", false, warp_ok).clicked() {
            super::feed::request_cheat(Cheat::WarpIntoLastVehicle);
        }
        if chip_button(ui, "Flip", false, flip_ok).clicked() {
            super::feed::request_cheat(Cheat::FlipVehicle);
        }
        if chip_button(ui, "Repair", false, rep_ok).clicked() {
            super::feed::request_cheat(Cheat::RepairVehicle);
        }
    });
    if vutil_active {
        *inspector = InspectorInfo {
            title: "Vehicle Actions".to_owned(),
            body: "Repair damage, flip an overturned car upright, jump back into your last spawned car, or delete it.".to_owned(),
            reset_entry: None,
        };
    }

    // ------------------------------------------------------------------------
    // 2b. Give Weapons (Live Catalog + Categories + Search + Equip in Hand)
    // ------------------------------------------------------------------------
    section_label(ui, &format!("Give Weapons ({})", weapons.len()));

    let give_weap_ok = allowed_of(Cheat::GiveWeapon { hash: 0, equip: false }).is_ok();
    let mut weap_cats: Vec<String> = Vec::new();
    for w in &weapons {
        if !w.category.is_empty() && !weap_cats.contains(&w.category) {
            weap_cats.push(w.category.clone());
        }
    }
    weap_cats.sort();
    if !state.weap_category.is_empty() && !weap_cats.iter().any(|c| c == &state.weap_category) {
        state.weap_category.clear();
    }

    let weap_needle = state.weap_search.trim().to_ascii_lowercase();
    let filtered_weapons: Vec<&super::feed::WeaponEntry> = weapons
        .iter()
        .filter(|w| {
            let cat_ok = state.weap_category.is_empty() || w.category == state.weap_category;
            let text_ok = weap_needle.is_empty()
                || w.name.to_ascii_lowercase().contains(&weap_needle)
                || w.category.to_ascii_lowercase().contains(&weap_needle);
            cat_ok && text_ok
        })
        .collect();

    if (state.weap_selected_hash == 0 || !filtered_weapons.iter().any(|w| w.hash == state.weap_selected_hash))
        && let Some(first) = filtered_weapons.first()
    {
        state.weap_selected_hash = first.hash;
    }
    let selected_weap_label = filtered_weapons
        .iter()
        .find(|w| w.hash == state.weap_selected_hash)
        .map(|w| format!("{}  [{}]", w.name, w.category))
        .unwrap_or_else(|| {
            if weapons.is_empty() {
                "Waiting for game weapon catalog...".to_owned()
            } else {
                "No matching weapons".to_owned()
            }
        });

    let weap_frame = egui::Frame::new()
        .fill(GLASS_PANEL)
        .stroke(Stroke::new(1.0f32, BORDER_SUBTLE))
        .corner_radius(2.0)
        .inner_margin(Margin::symmetric(10, 8))
        .show(ui, |ui| {
            ui.set_width((ui.available_width() - 2.0).max(160.0));
            ui.spacing_mut().item_spacing = vec2(6.0, 6.0);

            // Row 1: Search box + Category dropdown
            ui.horizontal(|ui| {
                let search_w = (ui.available_width() - 146.0).max(110.0);
                ui.add(
                    egui::TextEdit::singleline(&mut state.weap_search)
                        .hint_text("Search weapon...")
                        .desired_width(search_w),
                );
                let cat_text = if state.weap_category.is_empty() {
                    "All categories"
                } else {
                    state.weap_category.as_str()
                };
                egui::ComboBox::from_id_salt("cheat weap cat")
                    .selected_text(RichText::new(cat_text).size(11.0).color(TEXT))
                    .width(134.0)
                    .show_ui(ui, |ui| {
                        if ui.selectable_label(state.weap_category.is_empty(), "All categories").clicked() {
                            state.weap_category.clear();
                        }
                        for cat in &weap_cats {
                            if ui.selectable_label(state.weap_category == *cat, cat).clicked() {
                                state.weap_category = cat.clone();
                            }
                        }
                    });
            });

            // Row 2: Weapon dropdown (localized display names + categories)
            let combo_w = (ui.available_width() - 4.0).max(160.0);
            egui::ComboBox::from_id_salt("cheat weap select")
                .selected_text(RichText::new(&selected_weap_label).size(11.5).strong().color(TEXT))
                .width(combo_w)
                .height(260.0)
                .show_ui(ui, |ui| {
                    for w in &filtered_weapons {
                        let label = format!("{}  ·  {}", w.name, w.category);
                        if ui.selectable_label(state.weap_selected_hash == w.hash, label).clicked() {
                            state.weap_selected_hash = w.hash;
                        }
                    }
                });

            // Row 4: Equip in hand toggle + Refresh + Give Weapon button
            ui.horizontal(|ui| {
                vice_toggle(ui, &mut state.weap_equip_in_hand);
                ui.label(
                    RichText::new("Equip in hand")
                        .size(11.5)
                        .color(if state.weap_equip_in_hand { TEXT } else { DIM }),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let can_give = give_weap_ok && state.weap_selected_hash != 0;
                    if chip_button(ui, "Give Weapon", can_give, can_give).clicked() {
                        super::feed::request_cheat(Cheat::GiveWeapon {
                            hash: state.weap_selected_hash,
                            equip: state.weap_equip_in_hand,
                        });
                    }
                    if chip_button(ui, "↻", false, allowed_of(Cheat::RefreshCatalogs).is_ok())
                        .on_hover_text("Refresh live catalogs")
                        .clicked()
                    {
                        super::feed::request_cheat(Cheat::RefreshCatalogs);
                    }
                });
            });
        });
    if weap_frame.response.hovered() {
        *inspector = InspectorInfo {
            title: "Give Weapons".to_owned(),
            body: cheat_description(Cheat::GiveWeapon { hash: 0, equip: false }).to_owned(),
            reset_entry: None,
        };
    }

    // ------------------------------------------------------------------------
    // 3. Wardrobe — Live Clothing & Outfit Changer
    // ------------------------------------------------------------------------
    let wardrobe_title = if clothing_cat.character_label.is_empty() {
        "Wardrobe · Live Clothing".to_owned()
    } else {
        format!("Wardrobe · {} ({} outfits · {} items)", clothing_cat.character_label, clothing_cat.outfits.len(), clothing_cat.items.len())
    };
    section_label(ui, &wardrobe_title);

    let equip_ok = allowed_of(Cheat::EquipClothing { hash: 0, is_outfit: false }).is_ok();
    let remove_ok = allowed_of(Cheat::RemoveClothing { hash: 0, is_outfit: false }).is_ok();

    egui::Frame::new()
        .fill(GLASS_PANEL)
        .stroke(Stroke::new(1.0f32, BORDER_SUBTLE))
        .corner_radius(2.0)
        .inner_margin(Margin::symmetric(10, 8))
        .show(ui, |ui| {
            ui.set_width((ui.available_width() - 2.0).max(160.0));
            ui.spacing_mut().item_spacing = vec2(6.0, 6.0);

            // Mode toggle: Outfits vs Individual Clothing Items
            ui.horizontal(|ui| {
                if chip_button(ui, &format!("Outfits ({})", clothing_cat.outfits.len()), !state.wardrobe_mode_items, true).clicked() {
                    state.wardrobe_mode_items = false;
                }
                if chip_button(ui, &format!("Items ({})", clothing_cat.items.len()), state.wardrobe_mode_items, true).clicked() {
                    state.wardrobe_mode_items = true;
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if chip_button(ui, "Refresh", false, allowed_of(Cheat::RefreshCatalogs).is_ok()).clicked() {
                        super::feed::request_cheat(Cheat::RefreshCatalogs);
                    }
                });
            });

            // Filter row: Search + (Category dropdown when in Items mode)
            ui.horizontal(|ui| {
                let search_w = if state.wardrobe_mode_items {
                    (ui.available_width() - 142.0).max(100.0)
                } else {
                    (ui.available_width() - 4.0).max(140.0)
                };
                ui.add(
                    egui::TextEdit::singleline(&mut state.wardrobe_search)
                        .hint_text(if state.wardrobe_mode_items { "Search clothing..." } else { "Search outfits..." })
                        .desired_width(search_w),
                );
                if state.wardrobe_mode_items {
                    if !state.wardrobe_category.is_empty() && !clothing_cat.categories.iter().any(|c| c == &state.wardrobe_category) {
                        state.wardrobe_category.clear();
                    }
                    let cat_text = if state.wardrobe_category.is_empty() {
                        "All categories"
                    } else {
                        state.wardrobe_category.as_str()
                    };
                    egui::ComboBox::from_id_salt("cheat wardrobe cat")
                        .selected_text(RichText::new(cat_text).size(11.0).color(TEXT))
                        .width(136.0)
                        .show_ui(ui, |ui| {
                            if ui.selectable_label(state.wardrobe_category.is_empty(), "All categories").clicked() {
                                state.wardrobe_category.clear();
                            }
                            for cat in &clothing_cat.categories {
                                if ui.selectable_label(state.wardrobe_category == *cat, cat).clicked() {
                                    state.wardrobe_category = cat.clone();
                                }
                            }
                        });
                }
            });

            let w_needle = state.wardrobe_search.trim().to_ascii_lowercase();
            let list: Vec<&super::feed::ClothingEntry> = if !state.wardrobe_mode_items {
                clothing_cat
                    .outfits
                    .iter()
                    .filter(|e| w_needle.is_empty() || e.name.to_ascii_lowercase().contains(&w_needle))
                    .collect()
            } else {
                clothing_cat
                    .items
                    .iter()
                    .filter(|e| {
                        let cat_ok = state.wardrobe_category.is_empty() || e.category == state.wardrobe_category;
                        let text_ok = w_needle.is_empty()
                            || e.name.to_ascii_lowercase().contains(&w_needle)
                            || e.category.to_ascii_lowercase().contains(&w_needle);
                        cat_ok && text_ok
                    })
                    .collect()
            };

            let selected_hash = if !state.wardrobe_mode_items {
                &mut state.wardrobe_selected_outfit
            } else {
                &mut state.wardrobe_selected_item
            };
            if (*selected_hash == 0 || !list.iter().any(|e| e.hash == *selected_hash))
                && let Some(first) = list.first()
            {
                *selected_hash = first.hash;
            }
            let cur_pos = list.iter().position(|e| e.hash == *selected_hash);
            let sel_label = cur_pos
                .and_then(|i| list.get(i))
                .map(|e| {
                    if state.wardrobe_mode_items {
                        format!("{}  [{}]", e.name, e.category)
                    } else {
                        e.name.clone()
                    }
                })
                .unwrap_or_else(|| "Load into world & press Refresh".to_owned());

            // Live Dropdown (auto-equips when picked!)
            let combo_w = (ui.available_width() - 4.0).max(160.0);
            let is_outfit = !state.wardrobe_mode_items;
            egui::ComboBox::from_id_salt(("cheat wardrobe select", is_outfit))
                .selected_text(RichText::new(&sel_label).size(11.5).strong().color(TEXT))
                .width(combo_w)
                .height(240.0)
                .show_ui(ui, |ui| {
                    for e in list.iter().take(400) {
                        let label = if is_outfit {
                            e.name.clone()
                        } else {
                            format!("{}  ·  {}", e.name, e.category)
                        };
                        if ui.selectable_label(*selected_hash == e.hash, label).clicked() {
                            *selected_hash = e.hash;
                            if equip_ok {
                                super::feed::request_cheat(Cheat::EquipClothing { hash: e.hash, is_outfit });
                            }
                        }
                    }
                });

            // Live Prev / Next / Equip / Remove row
            ui.horizontal(|ui| {
                let has_items = !list.is_empty();
                if chip_button(ui, "‹ Prev", false, equip_ok && has_items).clicked()
                    && let Some(pos) = cur_pos
                {
                    let next_idx = if pos == 0 { list.len() - 1 } else { pos - 1 };
                    let h = list[next_idx].hash;
                    *selected_hash = h;
                    super::feed::request_cheat(Cheat::EquipClothing { hash: h, is_outfit });
                }
                if chip_button(ui, "Next ›", false, equip_ok && has_items).clicked()
                    && let Some(pos) = cur_pos
                {
                    let next_idx = (pos + 1) % list.len();
                    let h = list[next_idx].hash;
                    *selected_hash = h;
                    super::feed::request_cheat(Cheat::EquipClothing { hash: h, is_outfit });
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let h = *selected_hash;
                    if chip_button(ui, "Equip", h != 0 && equip_ok, h != 0 && equip_ok).clicked() {
                        super::feed::request_cheat(Cheat::EquipClothing { hash: h, is_outfit });
                    }
                    if chip_button(ui, "Remove", false, h != 0 && remove_ok).clicked() {
                        super::feed::request_cheat(Cheat::RemoveClothing { hash: h, is_outfit });
                    }
                });
            });
        });

    // ------------------------------------------------------------------------
    // 4. World, Weather Dropdown, Time & Physics
    // ------------------------------------------------------------------------
    section_label(ui, "World · Weather, Time & Physics");

    let set_weather_ok = allowed_of(Cheat::SetWeather { index: 0, lock: false }).is_ok();
    let next_weather_ok = allowed_of(Cheat::NextWeather).is_ok();
    let active_weather_name = weather_cat
        .entries
        .iter()
        .find(|w| w.index == weather_cat.current_to)
        .or_else(|| weather_cat.entries.iter().find(|w| w.index == weather_cat.current_from))
        .map(|w| w.name.clone())
        .unwrap_or_else(|| {
            if weather_cat.entries.is_empty() {
                "Waiting for weather table...".to_owned()
            } else {
                format!("Weather #{}", weather_cat.current_to)
            }
        });

    let mut weather_lock = state.weather_lock;
    let weather_active = glass_row(
        ui,
        state,
        "cheat.weather_dd",
        "Weather",
        Some((if weather_cat.locked { "Locked" } else { "Instant change" }, if weather_cat.locked { ROSE_TEXT } else { DIM })),
        None,
        weather_cat.locked,
        |ui| {
            if chip_button(ui, "Next", false, next_weather_ok).clicked() {
                super::feed::request_cheat(Cheat::NextWeather);
            }
            egui::ComboBox::from_id_salt("cheat weather select")
                .selected_text(RichText::new(&active_weather_name).size(11.5).strong().color(TEXT))
                .width(156.0)
                .height(240.0)
                .show_ui(ui, |ui| {
                    for w in &weather_cat.entries {
                        let sel = w.index == weather_cat.current_to;
                        if ui.selectable_label(sel, &w.name).clicked() && set_weather_ok {
                            super::feed::request_cheat(Cheat::SetWeather {
                                index: w.index,
                                lock: weather_lock,
                            });
                        }
                    }
                });
        },
    );
    if weather_active {
        *inspector = InspectorInfo {
            title: "Weather Control".to_owned(),
            body: cheat_description(Cheat::SetWeather { index: 0, lock: false }).to_owned(),
            reset_entry: None,
        };
    }

    let lock_active = glass_row(
        ui,
        state,
        "cheat.weather_lock",
        "Lock weather",
        Some(("Prevents dynamic weather transitions", DIM)),
        None,
        weather_lock,
        |ui| {
            ui.add_enabled_ui(set_weather_ok, |ui| {
                if vice_toggle(ui, &mut weather_lock).changed() && !weather_cat.entries.is_empty() {
                    super::feed::request_cheat(Cheat::SetWeather {
                        index: weather_cat.current_to,
                        lock: weather_lock,
                    });
                }
            });
        },
    );
    state.weather_lock = weather_lock;
    if lock_active {
        *inspector = InspectorInfo {
            title: "Lock Weather".to_owned(),
            body: "Locks the active weather so the game does not cycle away from your chosen preset.".to_owned(),
            reset_entry: None,
        };
    }

    let freeze_ok = allowed_of(Cheat::FreezeTime(false)).is_ok();
    let mut frozen = super::feed::freeze_time();
    let freeze_active = glass_row(
        ui,
        state,
        "cheat.freeze_time",
        "Freeze time",
        Some(("Pauses the in-game clock", DIM)),
        None,
        frozen,
        |ui| {
            ui.add_enabled_ui(freeze_ok, |ui| {
                if vice_toggle(ui, &mut frozen).changed() {
                    super::feed::request_cheat(Cheat::FreezeTime(frozen));
                }
            });
        },
    );
    if freeze_active {
        *inspector = InspectorInfo {
            title: "Freeze Time".to_owned(),
            body: cheat_description(Cheat::FreezeTime(false)).to_owned(),
            reset_entry: None,
        };
    }

    let time_ok = allowed_of(Cheat::SetHour(0)).is_ok();
    let mut clock_hour = state.clock_hour;
    let mut clock_minute = state.clock_minute;
    let time_active = glass_row(ui, state, "cheat.time", "Time presets", None, None, false, |ui| {
        for (hour, text) in CHEAT_HOURS.into_iter().rev() {
            if chip_button(ui, text, false, time_ok).clicked() {
                clock_hour = hour;
                clock_minute = 0;
                super::feed::request_cheat(Cheat::SetHour(hour));
            }
        }
    });
    if time_active {
        *inspector = InspectorInfo {
            title: "Time of Day".to_owned(),
            body: cheat_description(Cheat::SetHour(0)).to_owned(),
            reset_entry: None,
        };
    }

    let exact_time_label = format!("Custom clock  {:02}:{:02}", clock_hour, clock_minute);
    let exact_time_active = glass_row(
        ui,
        state,
        "cheat.exact_time",
        &exact_time_label,
        None,
        None,
        false,
        |ui| {
            if chip_button(ui, "Set", false, time_ok).clicked() {
                super::feed::request_cheat(Cheat::SetTime {
                    hour: clock_hour,
                    minute: clock_minute,
                });
            }
            let mut h_f = f32::from(clock_hour);
            if vice_slider(ui, &mut h_f, 0.0, 23.0).changed() {
                clock_hour = h_f.round() as u8;
            }
        },
    );
    state.clock_hour = clock_hour;
    state.clock_minute = clock_minute;
    if exact_time_active {
        *inspector = InspectorInfo {
            title: "Custom Clock".to_owned(),
            body: "Drag to choose any hour (00:00–23:00) and press Set to jump immediately.".to_owned(),
            reset_entry: None,
        };
    }

    // Time scale (Slow-Mo & Fast-Forward)
    let ts_ok = allowed_of(Cheat::SetTimeScale(0)).is_ok();
    let live_scale = super::feed::time_scale();
    let ts_sub = format!("Active: {live_scale:.2}×");
    let ts_non_default = (live_scale - 1.0).abs() > 0.02;
    let mut ts_slider = state.time_scale_slider;
    let ts_active = glass_row(
        ui,
        state,
        "cheat.time_scale",
        "Time scale",
        Some((&ts_sub, if ts_non_default { ROSE_TEXT } else { DIM })),
        None,
        ts_non_default,
        |ui| {
            for (scale, text) in CHEAT_TIME_SCALES.into_iter().rev() {
                let is_cur = (live_scale - scale).abs() < 0.03;
                if chip_button(ui, text, is_cur, ts_ok).clicked() {
                    ts_slider = scale;
                    super::feed::request_cheat(Cheat::SetTimeScale(scale.to_bits()));
                }
            }
        },
    );
    if ts_active {
        *inspector = InspectorInfo {
            title: "Time Scale".to_owned(),
            body: cheat_description(Cheat::SetTimeScale(0)).to_owned(),
            reset_entry: None,
        };
    }

    let ts_custom_label = format!("Custom speed  {ts_slider:.2}×");
    let ts_custom_active = glass_row(
        ui,
        state,
        "cheat.time_scale_custom",
        &ts_custom_label,
        None,
        None,
        false,
        |ui| {
            if chip_button(ui, "Set", false, ts_ok).clicked() {
                super::feed::request_cheat(Cheat::SetTimeScale(ts_slider.to_bits()));
            }
            if vice_slider(ui, &mut ts_slider, 0.1, 3.0).changed() {
                ts_slider = (ts_slider * 20.0).round() / 20.0;
            }
        },
    );
    state.time_scale_slider = ts_slider;
    if ts_custom_active {
        *inspector = InspectorInfo {
            title: "Custom Simulation Speed".to_owned(),
            body: "Drag between 0.10× (slow-motion) and 3.00× (fast-forward) and press Set.".to_owned(),
            reset_entry: None,
        };
    }

    // Global World Gravity (6 presets in a compact 2-row card so chips never clip)
    let grav_ok = allowed_of(Cheat::SetGravity(0)).is_ok();
    let live_grav = super::feed::gravity();
    let grav_non_default = (live_grav - (-9.8)).abs() > 0.05;
    let grav_frame = egui::Frame::new()
        .fill(GLASS_PANEL)
        .stroke(Stroke::new(1.0f32, if grav_non_default { ROSE_BORDER } else { BORDER_SUBTLE }))
        .corner_radius(2.0)
        .inner_margin(Margin::symmetric(10, 8))
        .show(ui, |ui| {
            ui.set_width((ui.available_width() - 2.0).max(160.0));
            ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
            ui.horizontal(|ui| {
                ui.label(RichText::new("World gravity").size(12.0).strong().color(TEXT));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.label(
                        RichText::new(format!("{live_grav:+.2} m/s²"))
                            .size(11.0)
                            .color(if grav_non_default { ROSE_TEXT } else { DIM }),
                    );
                });
            });
            ui.horizontal_wrapped(|ui| {
                for (gz, label) in CHEAT_GRAVITY_PRESETS {
                    let is_cur = (live_grav - gz).abs() < 0.05;
                    if chip_button(ui, label, is_cur, grav_ok).clicked() {
                        super::feed::request_cheat(Cheat::SetGravity(gz.to_bits()));
                    }
                }
            });
        });
    if grav_frame.response.hovered() {
        *inspector = InspectorInfo {
            title: "World Gravity".to_owned(),
            body: cheat_description(Cheat::SetGravity(0)).to_owned(),
            reset_entry: None,
        };
    }

    // Instant Full-Map Fog-of-War Reveal
    let fog_ok = allowed_of(Cheat::RevealMap(false)).is_ok();
    let mut reveal_map = super::feed::reveal_map();
    let fog_active = glass_row(
        ui,
        state,
        "cheat.reveal_map",
        "Reveal full map",
        Some(("Disables Fog-of-War on pause map & minimap", DIM)),
        None,
        reveal_map,
        |ui| {
            ui.add_enabled_ui(fog_ok, |ui| {
                if vice_toggle(ui, &mut reveal_map).changed() {
                    super::feed::request_cheat(Cheat::RevealMap(reveal_map));
                }
            });
        },
    );
    if fog_active {
        *inspector = InspectorInfo {
            title: "Instant Full-Map Fog-of-War Reveal".to_owned(),
            body: cheat_description(Cheat::RevealMap(false)).to_owned(),
            reset_entry: None,
        };
    }

    // ------------------------------------------------------------------------
    // 5. Camera · Live FOV Slider & Free-Cam Hook
    // ------------------------------------------------------------------------
    section_label(ui, "Camera · Live FOV & Free-Cam");

    let cam_hooked = super::feed::camera_hooked();
    let native_fov = super::feed::camera_native_fov();
    let cur_fov_override = super::feed::camera_fov_override();
    let fov_active_override = cur_fov_override > 0.0;
    let fov_sub = if !cam_hooked {
        "Camera hook inactive on this build".to_owned()
    } else if fov_active_override {
        format!("Override: {cur_fov_override:.0}° (native {native_fov:.0}°)")
    } else if native_fov > 0.0 {
        format!("Auto · game native {native_fov:.0}°")
    } else {
        "Auto · waiting for active camera".to_owned()
    };

    let mut fov_slider = if fov_active_override { cur_fov_override } else { state.fov_slider };
    let fov_row_active = glass_row(
        ui,
        state,
        "cheat.cam_fov",
        "Camera FOV",
        Some((&fov_sub, if fov_active_override { ROSE_TEXT } else { DIM })),
        None,
        fov_active_override,
        |ui| {
            if chip_button(ui, "Auto", !fov_active_override, cam_hooked).clicked() {
                super::feed::set_camera_fov_override(0.0);
            }
            for (deg, text) in CHEAT_FOV_PRESETS.into_iter().rev() {
                let is_cur = fov_active_override && (cur_fov_override - deg).abs() < 1.0;
                if chip_button(ui, text, is_cur, cam_hooked).clicked() {
                    fov_slider = deg;
                    super::feed::set_camera_fov_override(deg);
                }
            }
        },
    );
    if fov_row_active {
        *inspector = InspectorInfo {
            title: "Live Camera FOV".to_owned(),
            body: "Overrides vertical field of view live every frame (25°–120°). Click Auto to return control to the game.".to_owned(),
            reset_entry: None,
        };
    }

    let fov_slider_label = format!("FOV slider  {fov_slider:.0}°");
    let fov_slider_active = glass_row(
        ui,
        state,
        "cheat.cam_fov_slider",
        &fov_slider_label,
        None,
        None,
        false,
        |ui| {
            ui.add_enabled_ui(cam_hooked, |ui| {
                if vice_slider(ui, &mut fov_slider, 25.0, 120.0).changed() {
                    fov_slider = fov_slider.round();
                    super::feed::set_camera_fov_override(fov_slider);
                }
            });
        },
    );
    state.fov_slider = fov_slider;
    if fov_slider_active {
        *inspector = InspectorInfo {
            title: "Live FOV Slider".to_owned(),
            body: "Drag continuously between 25° (telephoto) and 120° (ultra-wide). Updates the camera projection live every frame.".to_owned(),
            reset_entry: None,
        };
    }

    let fc_ok = cam_hooked && allowed_of(Cheat::FreeCam(false)).is_ok();
    let mut freecam = super::feed::freecam_enabled();
    let fc_pos = super::feed::freecam_pos();
    let fc_sub = if freecam {
        if super::feed::menu_passthrough() {
            format!("Pos ({:.0}, {:.0}, {:.0}) · RMB drag aim · WASD/E/Q active", fc_pos[0], fc_pos[1], fc_pos[2])
        } else {
            format!("Pos ({:.0}, {:.0}, {:.0}) · Close F1 for mouse aim + WASD", fc_pos[0], fc_pos[1], fc_pos[2])
        }
    } else {
        "Mouse aim · WASD move · E/Q up/down · Shift 4× · Alt slow".to_owned()
    };
    let fc_active = glass_row(
        ui,
        state,
        "cheat.freecam",
        "Free-Cam",
        Some((&fc_sub, if freecam { ROSE_TEXT } else { DIM })),
        None,
        freecam,
        |ui| {
            ui.add_enabled_ui(fc_ok, |ui| {
                if vice_toggle(ui, &mut freecam).changed() {
                    super::feed::request_cheat(Cheat::FreeCam(freecam));
                }
            });
            if freecam && chip_button(ui, "TP Player Here", true, allowed_of(Cheat::TeleportToFreeCam).is_ok()).clicked() {
                super::feed::request_cheat(Cheat::TeleportToFreeCam);
            }
        },
    );
    if fc_active {
        *inspector = InspectorInfo {
            title: "Free-Cam Hook".to_owned(),
            body: cheat_description(Cheat::FreeCam(false)).to_owned(),
            reset_entry: None,
        };
    }

    let mut fc_speed = super::feed::freecam_speed();
    let mut fc_freeze = super::feed::freecam_freeze_player();
    let fc_opts_label = format!("Fly speed  {fc_speed:.0} m/s");
    let fc_opts_active = glass_row(
        ui,
        state,
        "cheat.freecam_opts",
        &fc_opts_label,
        Some(("Freeze player while flying", DIM)),
        None,
        false,
        |ui| {
            if vice_toggle(ui, &mut fc_freeze).changed() {
                super::feed::set_freecam_freeze_player(fc_freeze);
            }
            if vice_slider(ui, &mut fc_speed, 2.0, 150.0).changed() {
                fc_speed = fc_speed.round();
                super::feed::set_freecam_speed(fc_speed);
            }
        },
    );
    if fc_opts_active {
        *inspector = InspectorInfo {
            title: "Free-Cam Speed & Freeze".to_owned(),
            body: "Adjust base camera flight speed (Shift = 4× boost, Alt = 0.2× crawl) and choose whether to freeze your ped while flying.".to_owned(),
            reset_entry: None,
        };
    }
}

// ============================================================================
// Tab 6: Tunables (Live Tunable Manager Explorer & Real-Time Editor)
// ============================================================================

fn tunable_type_color(val: &super::feed::TunableValue) -> Color32 {
    use super::feed::TunableValue;
    match val {
        TunableValue::Bool(_) => TEAL,
        TunableValue::F32(_) | TunableValue::F64(_) => ROSE_TEXT,
        TunableValue::Vec2(_) | TunableValue::Vec3(_) | TunableValue::Vec4(_) => AMBER,
        _ => SUBTEXT,
    }
}

fn tunables_tab(ui: &mut egui::Ui, state: &mut MenuState, inspector: &mut InspectorInfo) {
    use super::feed::{Cheat, Outcome, TunableEdit, TunableValue};

    let cheats = super::feed::cheats();
    let Some(each) = cheats.each.as_ref() else {
        note(ui, "Verifying Live Tunable Manager once loaded...", AMBER);
        return;
    };
    let allowed_of = |c: Cheat| each.iter().find(|e| e.0 == c.kind()).map_or(Err("Not checked.".to_owned()), |e| e.1.clone());
    let refresh_ok = allowed_of(Cheat::RefreshTunables).is_ok();
    let edit_ok = allowed_of(Cheat::ApplyTunableEdit).is_ok();

    if let Err(why) = allowed_of(Cheat::RefreshTunables) {
        note(ui, &why, BAD);
        return;
    }

    let groups = super::feed::tunables();
    if !state.tunable_auto_requested && groups.is_empty() && refresh_ok {
        state.tunable_auto_requested = true;
        super::feed::request_cheat(Cheat::RefreshTunables);
    }

    // Recent tunable action status banner.
    if let Some((c, outcome, what, at)) = cheats.done.last()
        && matches!(c.kind(), Cheat::RefreshTunables | Cheat::ApplyTunableEdit)
        && at.elapsed().as_secs_f32() < 14.0
    {
        let col = match outcome {
            Outcome::Waiting => AMBER,
            Outcome::Refused => BAD,
            Outcome::Applied => TEAL,
        };
        note(ui, what, col);
        ui.add_space(2.0);
    }

    let total_fields: usize = groups.iter().map(|g| g.fields.len()).sum();
    let named_fields: usize = groups.iter().flat_map(|g| g.fields.iter()).filter(|f| !f.name.is_empty()).count();
    let modified_fields: usize = groups.iter().flat_map(|g| g.fields.iter()).filter(|f| f.is_modified()).count();

    section_label(
        ui,
        &format!("Live Tunable Manager · {} groups · {} fields ({} named)", groups.len(), total_fields, named_fields),
    );

    // Search, Named/Edited filters, Refresh & Group Selector card.
    let needle = state.tunable_search.trim().to_ascii_lowercase();
    let filtered_groups: Vec<&super::feed::TunableGroup> = groups
        .iter()
        .filter(|g| {
            let has_mod = !state.tunable_modified_only || g.fields.iter().any(|f| f.is_modified());
            let has_named = !state.tunable_named_only || g.fields.iter().any(|f| !f.name.is_empty());
            if !has_mod || !has_named {
                return false;
            }
            if needle.is_empty() {
                return true;
            }
            g.name.to_ascii_lowercase().contains(&needle)
                || g.fields.iter().any(|f| {
                    f.name.to_ascii_lowercase().contains(&needle)
                        || f.obj_name.to_ascii_lowercase().contains(&needle)
                        || format!("{:#010x}", f.name_hash).contains(&needle)
                        || format!("{:#010x}", f.obj_hash).contains(&needle)
                        || f.value.type_tag().to_ascii_lowercase().contains(&needle)
                })
        })
        .collect();

    if (state.tunable_selected_group.is_empty()
        || !filtered_groups.iter().any(|g| g.name == state.tunable_selected_group))
        && let Some(first) = filtered_groups.first()
    {
        state.tunable_selected_group = first.name.clone();
    }

    let cur_pos = filtered_groups.iter().position(|g| g.name == state.tunable_selected_group);
    let selected_group = cur_pos.and_then(|i| filtered_groups.get(i).copied());

    egui::Frame::new()
        .fill(GLASS_PANEL)
        .stroke(Stroke::new(1.0f32, BORDER_SUBTLE))
        .corner_radius(2.0)
        .inner_margin(Margin::symmetric(10, 8))
        .show(ui, |ui| {
            ui.set_width((ui.available_width() - 2.0).max(160.0));
            ui.spacing_mut().item_spacing = vec2(6.0, 6.0);

            // Row 1: Search input + Named/Edited filters + Refresh button
            ui.horizontal(|ui| {
                let search_w = (ui.available_width() - 252.0).max(120.0);
                ui.add(
                    egui::TextEdit::singleline(&mut state.tunable_search)
                        .hint_text("Search name, group, 0xhash, or type...")
                        .desired_width(search_w),
                );
                if chip_button(ui, "Named", state.tunable_named_only, true)
                    .on_hover_text("Show only fields with resolved or custom names")
                    .clicked()
                {
                    state.tunable_named_only = !state.tunable_named_only;
                }
                let mod_label = if modified_fields > 0 {
                    format!("Edited ({modified_fields})")
                } else {
                    "Edited".to_owned()
                };
                if chip_button(ui, &mod_label, state.tunable_modified_only, true).clicked() {
                    state.tunable_modified_only = !state.tunable_modified_only;
                }
                if chip_button(ui, "↻ Scan", false, refresh_ok).on_hover_text("Re-scan live tunable groups & reload tunable_names.txt").clicked() {
                    super::feed::request_cheat(Cheat::RefreshTunables);
                }
            });

            // Row 2: Group dropdown + Prev/Next + Reset Group
            let combo_label = selected_group
                .map(|g| format!("{}  ({} fields · {} obj)", g.name, g.fields.len(), g.object_count))
                .unwrap_or_else(|| {
                    if groups.is_empty() {
                        "Click ↻ Scan once in world...".to_owned()
                    } else {
                        "No matching tunable groups".to_owned()
                    }
                });
            let combo_w = (ui.available_width() - 4.0).max(160.0);
            egui::ComboBox::from_id_salt("tunable group select")
                .selected_text(RichText::new(&combo_label).size(11.5).strong().color(TEXT))
                .width(combo_w)
                .height(300.0)
                .show_ui(ui, |ui| {
                    for g in &filtered_groups {
                        let g_mod = g.fields.iter().filter(|f| f.is_modified()).count();
                        let label = if g_mod > 0 {
                            format!("{}  ·  {} fields  [{} edited]", g.name, g.fields.len(), g_mod)
                        } else {
                            format!("{}  ·  {} fields", g.name, g.fields.len())
                        };
                        if ui.selectable_label(state.tunable_selected_group == g.name, label).clicked() {
                            state.tunable_selected_group = g.name.clone();
                        }
                    }
                });

            ui.horizontal(|ui| {
                let has_groups = !filtered_groups.is_empty();
                if chip_button(ui, "‹ Prev", false, has_groups).clicked()
                    && let Some(pos) = cur_pos
                {
                    let next_idx = if pos == 0 { filtered_groups.len() - 1 } else { pos - 1 };
                    state.tunable_selected_group = filtered_groups[next_idx].name.clone();
                }
                if chip_button(ui, "Next ›", false, has_groups).clicked()
                    && let Some(pos) = cur_pos
                {
                    let next_idx = (pos + 1) % filtered_groups.len();
                    state.tunable_selected_group = filtered_groups[next_idx].name.clone();
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let group_has_mods = selected_group.is_some_and(|g| g.fields.iter().any(|f| f.is_modified()));
                    if chip_button(ui, "Reset Group", group_has_mods, group_has_mods && edit_ok).clicked()
                        && let Some(g) = selected_group
                    {
                        super::feed::request_tunable_edit(TunableEdit::ResetGroup { group_name: g.name.clone() });
                    }
                });
            });
        });

    let Some(group) = selected_group else {
        if groups.is_empty() {
            ui.add_space(6.0);
            note(ui, "Waiting for the game to register Live Tunable Manager groups, or press ↻ Scan.", DIM);
        }
        return;
    };

    // Filter fields inside the selected group.
    let group_name_matches = !needle.is_empty() && group.name.to_ascii_lowercase().contains(&needle);
    let visible_fields: Vec<&super::feed::TunableField> = group
        .fields
        .iter()
        .filter(|f| {
            if state.tunable_modified_only && !f.is_modified() {
                return false;
            }
            if state.tunable_named_only && f.name.is_empty() {
                return false;
            }
            if needle.is_empty() || group_name_matches {
                return true;
            }
            f.name.to_ascii_lowercase().contains(&needle)
                || f.obj_name.to_ascii_lowercase().contains(&needle)
                || format!("{:#010x}", f.name_hash).contains(&needle)
                || format!("{:#010x}", f.obj_hash).contains(&needle)
                || format!("+{:#x}", f.offset).contains(&needle)
                || f.value.type_tag().to_ascii_lowercase().contains(&needle)
        })
        .collect();

    section_label(ui, &format!("{} ({} fields)", group.name, visible_fields.len()));

    if visible_fields.is_empty() {
        note(ui, "No matching scalar/vector parStructure fields in this group.", DIM);
        return;
    }

    let multi_obj = group.object_count > 1;
    let mut last_obj_idx: Option<u16> = None;

    for f in visible_fields.iter().take(250) {
        if multi_obj && last_obj_idx != Some(f.obj_index) {
            last_obj_idx = Some(f.obj_index);
            ui.add_space(3.0);
            let obj_hdr = if f.obj_name.is_empty() {
                format!("Object #{}  ·  hash {:#010x}  ·  struct {:#010x}", f.obj_index + 1, f.obj_hash, f.struct_hash)
            } else {
                format!("Object #{}  ·  {}  ({:#010x})", f.obj_index + 1, f.obj_name, f.obj_hash)
            };
            ui.label(RichText::new(obj_hdr).size(10.5).monospace().color(AMBER));
        }

        let modified = f.is_modified();
        let is_renaming = state.tunable_renaming_hash == Some(f.name_hash) && f.name_hash != 0;
        let row_resp = egui::Frame::new()
            .fill(if modified { rgba(24, 22, 24, 235) } else { GLASS_PANEL })
            .stroke(Stroke::new(1.0f32, if modified { ROSE_BORDER } else { BORDER_SUBTLE }))
            .corner_radius(2.0)
            .inner_margin(Margin::symmetric(8, 5))
            .show(ui, |ui| {
                ui.set_width((ui.available_width() - 2.0).max(160.0));
                ui.horizontal(|ui| {
                    // Left: Type pill + Resolved Name (or Offset/Hash) + Inline Rename editor
                    pill_badge(ui, f.value.type_tag(), GLASS_WELL, tunable_type_color(&f.value));
                    if is_renaming {
                        let resp = ui.add(
                            egui::TextEdit::singleline(&mut state.tunable_rename_buf)
                                .hint_text("Enter field name...")
                                .desired_width(180.0),
                        );
                        let commit = (resp.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)))
                            || chip_button(ui, "Save", true, true).clicked();
                        let cancel = ui.input(|i| i.key_pressed(Key::Escape))
                            || chip_button(ui, "Cancel", false, true).clicked();
                        if commit {
                            super::feed::set_custom_tunable_name(f.name_hash, state.tunable_rename_buf.clone());
                            state.tunable_renaming_hash = None;
                        } else if cancel {
                            state.tunable_renaming_hash = None;
                        }
                    } else if !f.name.is_empty() {
                        ui.label(RichText::new(&f.name).size(11.5).strong().color(TEXT));
                        ui.label(RichText::new(format!("+{:#04x}", f.offset)).size(10.0).monospace().color(FAINT));
                    } else {
                        ui.label(RichText::new(format!("+{:#04x}", f.offset)).size(11.0).monospace().color(TEXT));
                        ui.label(RichText::new(format!("{:#010x}", f.name_hash)).size(10.5).monospace().color(DIM));
                    }

                    // Right: Rename button + Reset button (if modified) + Live inline value editor
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if !is_renaming
                            && f.name_hash != 0
                            && chip_button(ui, "Rename", false, true)
                                .on_hover_text("Name this field (saved to tunable_names.txt)")
                                .clicked()
                        {
                            state.tunable_renaming_hash = Some(f.name_hash);
                            state.tunable_rename_buf = f.name.clone();
                        }
                        if modified
                            && chip_button(ui, "Reset", false, edit_ok)
                                .on_hover_text(format!("Reset to {}", f.original.format_short()))
                                .clicked()
                        {
                            super::feed::request_tunable_edit(TunableEdit::SetField {
                                obj_ptr: f.obj_ptr,
                                offset: f.offset,
                                value: f.original.clone(),
                            });
                        }

                        ui.add_enabled_ui(edit_ok, |ui| {
                            let mut next_val: Option<TunableValue> = None;
                            match &f.value {
                                TunableValue::Bool(v) => {
                                    let mut cur = *v;
                                    if vice_toggle(ui, &mut cur).changed() {
                                        next_val = Some(TunableValue::Bool(cur));
                                    }
                                }
                                TunableValue::F32(v) => {
                                    let mut cur = *v;
                                    let speed = (cur.abs() * 0.01).clamp(0.01, 5.0);
                                    if ui.add(egui::DragValue::new(&mut cur).speed(speed).max_decimals(3)).changed() {
                                        next_val = Some(TunableValue::F32(cur));
                                    }
                                }
                                TunableValue::F64(v) => {
                                    let mut cur = *v;
                                    let speed = (cur.abs() * 0.01).clamp(0.01, 5.0);
                                    if ui.add(egui::DragValue::new(&mut cur).speed(speed).max_decimals(3)).changed() {
                                        next_val = Some(TunableValue::F64(cur));
                                    }
                                }
                                TunableValue::I8(v) => {
                                    let mut cur = *v;
                                    if ui.add(egui::DragValue::new(&mut cur).speed(0.5)).changed() {
                                        next_val = Some(TunableValue::I8(cur));
                                    }
                                }
                                TunableValue::U8(v) => {
                                    let mut cur = *v;
                                    if ui.add(egui::DragValue::new(&mut cur).speed(0.5)).changed() {
                                        next_val = Some(TunableValue::U8(cur));
                                    }
                                }
                                TunableValue::I16(v) => {
                                    let mut cur = *v;
                                    if ui.add(egui::DragValue::new(&mut cur).speed(1.0)).changed() {
                                        next_val = Some(TunableValue::I16(cur));
                                    }
                                }
                                TunableValue::U16(v) => {
                                    let mut cur = *v;
                                    if ui.add(egui::DragValue::new(&mut cur).speed(1.0)).changed() {
                                        next_val = Some(TunableValue::U16(cur));
                                    }
                                }
                                TunableValue::I32(v) => {
                                    let mut cur = *v;
                                    if ui.add(egui::DragValue::new(&mut cur).speed(1.0)).changed() {
                                        next_val = Some(TunableValue::I32(cur));
                                    }
                                }
                                TunableValue::U32(v) => {
                                    let mut cur = *v;
                                    if ui.add(egui::DragValue::new(&mut cur).speed(1.0)).changed() {
                                        next_val = Some(TunableValue::U32(cur));
                                    }
                                }
                                TunableValue::I64(v) => {
                                    let mut cur = *v;
                                    if ui.add(egui::DragValue::new(&mut cur).speed(1.0)).changed() {
                                        next_val = Some(TunableValue::I64(cur));
                                    }
                                }
                                TunableValue::U64(v) => {
                                    let mut cur = *v;
                                    if ui.add(egui::DragValue::new(&mut cur).speed(1.0)).changed() {
                                        next_val = Some(TunableValue::U64(cur));
                                    }
                                }
                                TunableValue::Vec2(v) => {
                                    let mut cur = *v;
                                    let mut changed = false;
                                    changed |= ui.add(egui::DragValue::new(&mut cur[1]).prefix("y:").speed(0.05).max_decimals(2)).changed();
                                    changed |= ui.add(egui::DragValue::new(&mut cur[0]).prefix("x:").speed(0.05).max_decimals(2)).changed();
                                    if changed {
                                        next_val = Some(TunableValue::Vec2(cur));
                                    }
                                }
                                TunableValue::Vec3(v) => {
                                    let mut cur = *v;
                                    let mut changed = false;
                                    changed |= ui.add(egui::DragValue::new(&mut cur[2]).prefix("z:").speed(0.05).max_decimals(2)).changed();
                                    changed |= ui.add(egui::DragValue::new(&mut cur[1]).prefix("y:").speed(0.05).max_decimals(2)).changed();
                                    changed |= ui.add(egui::DragValue::new(&mut cur[0]).prefix("x:").speed(0.05).max_decimals(2)).changed();
                                    if changed {
                                        next_val = Some(TunableValue::Vec3(cur));
                                    }
                                }
                                TunableValue::Vec4(v) => {
                                    let mut cur = *v;
                                    let mut changed = false;
                                    changed |= ui.add(egui::DragValue::new(&mut cur[3]).prefix("w:").speed(0.05).max_decimals(2)).changed();
                                    changed |= ui.add(egui::DragValue::new(&mut cur[2]).prefix("z:").speed(0.05).max_decimals(2)).changed();
                                    changed |= ui.add(egui::DragValue::new(&mut cur[1]).prefix("y:").speed(0.05).max_decimals(2)).changed();
                                    changed |= ui.add(egui::DragValue::new(&mut cur[0]).prefix("x:").speed(0.05).max_decimals(2)).changed();
                                    if changed {
                                        next_val = Some(TunableValue::Vec4(cur));
                                    }
                                }
                            }
                            if let Some(value) = next_val {
                                super::feed::request_tunable_edit(TunableEdit::SetField {
                                    obj_ptr: f.obj_ptr,
                                    offset: f.offset,
                                    value,
                                });
                            }
                        });
                    });
                });
            });

        if row_resp.response.hovered() {
            let title = if f.name.is_empty() {
                format!("{} · +{:#x} ({:#010x})", group.name, f.offset, f.name_hash)
            } else {
                format!("{} · {} (+{:#x}, {:#010x})", group.name, f.name, f.offset, f.name_hash)
            };
            *inspector = InspectorInfo {
                title,
                body: format!(
                    "Type {} · Default {} · Click Rename to name this hash (persisted to %LOCALAPPDATA%\\revictory\\tunable_names.txt; also supports wordlists).",
                    f.value.type_tag(),
                    f.original.format_short()
                ),
                reset_entry: None,
            };
        }
    }

    if visible_fields.len() > 250 {
        ui.add_space(4.0);
        note(
            ui,
            &format!("Showing first 250 of {} fields — use the search box to narrow down.", visible_fields.len()),
            DIM,
        );
    }
}

// ============================================================================
// Tab 6: Dev (Opt-in Deep Telemetry, Tools, Streaming, 17 Lighting Internals)
// ============================================================================

fn dev_tab(
    ui: &mut egui::Ui,
    stats: &Stats,
    actions: &mut Vec<Action>,
    state: &mut MenuState,
    ambient_on: bool,
    inspector: &mut InspectorInfo,
) {
    // 1. Live Telemetry
    egui::CollapsingHeader::new(RichText::new("LIVE TELEMETRY & MEMORY").size(10.5).strong().color(ROSE_TEXT))
        .default_open(true)
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 6.0;
            // Compact 4-KPI strip (account for 16px horizontal padding + 2px stroke per tile).
            let gap = 6.0;
            let tile_w = ((ui.available_width() - 3.0 * gap) / 4.0).max(40.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = gap;
                let mini = |ui: &mut egui::Ui, val: String, lbl: &str, col: Color32| {
                    egui::Frame::new()
                        .fill(GLASS_PANEL)
                        .stroke(Stroke::new(1.0f32, BORDER_SUBTLE))
                        .corner_radius(2.0)
                        .inner_margin(Margin::symmetric(8, 5))
                        .show(ui, |ui| {
                            ui.set_width((tile_w - 18.0).max(22.0));
                            ui.label(RichText::new(val).size(14.0).strong().color(col));
                            ui.label(RichText::new(lbl).size(9.5).color(DIM));
                        });
                };
                let (fps, _) = shown_rate(stats);
                mini(ui, format!("{fps:.0}"), "FPS", fps_color(fps));
                mini(ui, format!("{:.1}ms", stats.frame_ms), "FRAME", frame_color(stats.frame_ms as f32));
                mini(ui, format!("{:.0}ms", stats.p90_ms), "P90", frame_color(stats.p90_ms as f32));
                mini(ui, format!("{:.0}", stats.low1_fps), "1% LOW", fps_color(stats.low1_fps));
            });

            graph(ui, stats, ui.available_width(), 54.0, true, true);

            // VRAM & RAM breakdown
            egui::Frame::new()
                .fill(GLASS_PANEL)
                .stroke(Stroke::new(1.0f32, BORDER_SUBTLE))
                .corner_radius(2.0)
                .inner_margin(Margin::symmetric(10, 7))
                .show(ui, |ui| {
                    ui.set_width((ui.available_width() - 2.0).max(160.0));
                    let [local, capacity] = video_memory_lines(stats.vram_local, stats.vram_dedicated, stats.vram_shared);
                    let vram_pct = stats.vram_local.map_or(0.0, |(u, b)| u as f64 * 100.0 / b.max(1) as f64);
                    kv(ui, "VRAM", local, share_color(vram_pct, crate::vram::warn_percent() as f64, 100.0));
                    if let Some((_, budget)) = stats.vram_local {
                        stacked_vram_bar(ui, stats.vram_parts, stats.vram_other.unwrap_or(0), budget);
                    }
                    let [rt, tex, buf, bvh] = stats.vram_parts;
                    ui.add(
                        egui::Label::new(
                            RichText::new(format!(
                                "RT {:.1}G · Tex {:.1}G · Buf {:.1}G · BVH {:.1}G · Other {}G",
                                gib(rt),
                                gib(tex),
                                gib(buf),
                                gib(bvh),
                                gib_or(stats.vram_other)
                            ))
                            .size(10.0)
                            .color(DIM),
                        )
                        .wrap(),
                    );
                    ui.add(egui::Label::new(RichText::new(capacity).size(10.0).color(FAINT)).wrap());
                    hairline(ui);
                    kv(ui, "RAM", format!("{:.1} / {:.1} GiB", gib(stats.ram_used), gib(stats.ram_total)), TEXT);
                    kv(ui, "Commit", format!("{:.1} GiB (sys {:.1}/{:.1})", gib(stats.commit), gib(stats.commit_used), gib(stats.commit_total)), DIM);
                });

            // Pipeline, Translators & CPU cores
            egui::Frame::new()
                .fill(GLASS_PANEL)
                .stroke(Stroke::new(1.0f32, BORDER_SUBTLE))
                .corner_radius(2.0)
                .inner_margin(Margin::symmetric(10, 7))
                .show(ui, |ui| {
                    ui.set_width((ui.available_width() - 2.0).max(160.0));
                    kv(ui, "GPU / Submit", format!("{:.1} / {:.1} ms", stats.card_ms, stats.submit_ms), TEXT);
                    kv(ui, "Copies / Textures", format!("{:.1} / {:.1} ms", stats.copies_ms, stats.textures_ms), DIM);
                    if let Some(t) = stats.translators {
                        kv(ui, "Translators", format!("{:.0} calls ({:.1} ms)", t.calls, t.ms), TEXT);
                        kv(ui, "Command lists", format!("{:.1} · {:.2} abandoned", t.lists, t.abandoned), DIM);
                        kv(
                            ui,
                            "Late lists",
                            format!("{:.1} ({:.1} ms · max {:.1} ms)", t.late_lists, t.late_ms, t.latest_ms),
                            if t.late_lists >= 1.0 { AMBER } else { DIM },
                        );
                    }
                    let [made, loaded, early] = stats.pipelines;
                    kv(ui, "Pipelines", format!("{loaded} cached · {made} new · {early} early"), TEXT);
                    kv(ui, "Shader cache", format!("{} hits · {} misses", stats.shader_cache.0, stats.shader_cache.1), DIM);
                    let q = stats.texture_queue;
                    kv(ui, "Tex queue", format!("{} due · {} wait · {} partial", q[1], q[2], q[3]), if q[2] > 0 { AMBER } else { DIM });
                    if !stats.cores_pct.is_empty() {
                        ui.add_space(2.0);
                        kv(ui, "CPU load", format!("{:.0}%", stats.cpu_pct), share_color(f64::from(stats.cpu_pct), 80.0, 95.0));
                        let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 18.0), Sense::hover());
                        let painter = ui.painter_at(rect);
                        let n = stats.cores_pct.len().max(1);
                        let w = rect.width() / n as f32;
                        for (i, pct) in stats.cores_pct.iter().enumerate() {
                            let x = rect.left() + i as f32 * w;
                            let col_r = Rect::from_min_max(pos2(x + 1.0, rect.top()), pos2(x + w - 1.0, rect.bottom()));
                            painter.rect_filled(col_r, 1.0, white_alpha(16));
                            let h = col_r.height() * (*pct / 100.0).clamp(0.0, 1.0);
                            if h >= 1.0 {
                                painter.rect_filled(
                                    Rect::from_min_max(pos2(col_r.left(), col_r.bottom() - h), col_r.max),
                                    1.0,
                                    if *pct >= 85.0 { ORANGE } else { ROSE },
                                );
                            }
                        }
                    }
                });

            for (name, age, rows) in super::feed::sections() {
                egui::Frame::new()
                    .fill(GLASS_PANEL)
                    .stroke(Stroke::new(1.0f32, BORDER_SUBTLE))
                    .corner_radius(2.0)
                    .inner_margin(Margin::symmetric(10, 6))
                    .show(ui, |ui| {
                        ui.set_width((ui.available_width() - 2.0).max(160.0));
                        kv(ui, name, format!("{age:.0}s ago"), FAINT);
                        for (k, v) in &rows {
                            kv(ui, k, v.clone(), SUBTEXT);
                        }
                    });
            }
        });

    // 2. Diagnostic Tools
    ui.add_space(4.0);
    egui::CollapsingHeader::new(RichText::new("DIAGNOSTIC TOOLS").size(10.5).strong().color(ROSE_TEXT))
        .default_open(true)
        .show(ui, |ui| {
            let record_enabled = std::env::var_os("VICTORY_RECORD").is_some_and(|v| !v.is_empty());
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = vec2(6.0, 5.0);
                for (label, act, enabled) in [
                    ("Dump Counters", Action::DumpCounters, true),
                    ("Log VRAM", Action::LogVideoMemory, true),
                    ("Save Pipelines", Action::SavePipelines, true),
                ] {
                    if chip_button(ui, label, false, enabled).clicked() {
                        actions.push(act);
                        state.note = Some((format!("{label} — written to log."), stats.now));
                    }
                }
                if cfg!(feature = "diagnostics") && chip_button(ui, "Record Frame", false, record_enabled).clicked() {
                    actions.push(Action::Record);
                    state.note = Some(("Frame capture queued.".to_owned(), stats.now));
                }
            });
            if let Some((text, at)) = &state.note
                && stats.now - at < 4.5
            {
                ui.add_space(4.0);
                note(ui, text, TEAL);
            }
        });

    // 3. Runtime Plumbing (moved out of player UI)
    ui.add_space(4.0);
    egui::CollapsingHeader::new(RichText::new("STREAMING & PIPELINE PLUMBING").size(10.5).strong().color(ROSE_TEXT))
        .default_open(false)
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 4.0;
            for e in crate::live::entries().iter().filter(|e| matches!(e.group, "Textures" | "Pipelines")) {
                entry_row(ui, state, e, None, inspector);
            }
        });

    // 4. Lighting Stand-in Tunables (only shown when stand-in is active)
    if ambient_on {
        ui.add_space(4.0);
        egui::CollapsingHeader::new(RichText::new("LIGHTING STAND-IN TUNABLES (21)").size(10.5).strong().color(ROSE_TEXT))
            .default_open(false)
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 4.0;
                entry_row_by_name(ui, state, "VICTORY_AMBIENT", Some(("Hotkeys: F6 / F7", DIM)), inspector);
                entry_row_by_name(ui, state, "VICTORY_AMBIENT_SHADE on", Some(("Depth contact AO · Hotkey: F8", DIM)), inspector);
                if crate::live::AMBIENT_SHADED.get() {
                    entry_row_by_name(ui, state, "VICTORY_AMBIENT_SHADE strength", None, inspector);
                }
                entry_row_by_name(
                    ui,
                    state,
                    "VICTORY_REFLECT_STANDIN",
                    Some(("Prevents sky bleed on indoor floors when RT is off", DIM)),
                    inspector,
                );
                ui.horizontal(|ui| {
                    if chip_button(ui, "Restore Launch Lighting (F9)", false, true).clicked() {
                        crate::ambient::reset();
                        tracing::info!("menu: lighting back to what the run started with");
                    }
                });
                ui.add_space(4.0);
                for name in [
                    "VICTORY_AMBIENT_CAMERA",
                    "VICTORY_AMBIENT_SHADE radius",
                    "VICTORY_AMBIENT_LIGHTS",
                    "VICTORY_AMBIENT_SECONDARY",
                    "VICTORY_AMBIENT_ALPHA",
                    "VICTORY_AMBIENT_AIR",
                    "VICTORY_AMBIENT_SETTLE ms",
                    "VICTORY_AMBIENT_SETTLE jump",
                    "VICTORY_REFLECT_GLASS",
                    "VICTORY_REFLECT_WATER",
                    "VICTORY_REFLECT_RAYMISS",
                    "VICTORY_REFLECT_STANDIN_MOST",
                    "VICTORY_REFLECT_STANDIN_LEAST",
                    "VICTORY_REFLECT_SKYLIT",
                    "VICTORY_AMBIENT_LOCAL_GATE",
                    "VICTORY_LASER_DEPTH",
                    "VICTORY_PARTICLE_DEPTH",
                ] {
                    entry_row_by_name(ui, state, name, None, inspector);
                }
            });
    }

    // 5. Launch Environment
    let env = crate::live::environment();
    ui.add_space(4.0);
    egui::CollapsingHeader::new(
        RichText::new(format!("LAUNCH ENVIRONMENT ({})", env.len())).size(10.5).strong().color(ROSE_TEXT),
    )
    .default_open(false)
    .show(ui, |ui| {
        if env.is_empty() {
            ui.label(RichText::new("No VICTORY_* launch variables set.").size(11.0).color(FAINT));
            return;
        }
        ui.horizontal(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut state.env_filter)
                    .hint_text("Filter VICTORY_* ...")
                    .desired_width(220.0),
            );
            if !state.env_filter.is_empty() && chip_button(ui, "Clear", false, true).clicked() {
                state.env_filter.clear();
            }
        });
        ui.add_space(4.0);
        let needle = state.env_filter.trim().to_ascii_lowercase();
        for (name, value) in env {
            if !needle.is_empty() && !name.to_ascii_lowercase().contains(&needle) && !value.to_ascii_lowercase().contains(&needle) {
                continue;
            }
            kv_sized(ui, name, value, TEXT, 10.0, true);
        }
    });
}

// ============================================================================
// F1 Customizable Menu (Left / Right Side Drawer & Movable Floating Window)
// ============================================================================

const MENU_MARGIN: f32 = 14.0;
const MENU_MIN_W: f32 = 440.0;
const MENU_MAX_W: f32 = 920.0;
const MENU_MIN_H: f32 = 380.0;
const MENU_MAX_H: f32 = 1000.0;

/// Computes the current F1 menu rectangle inside `screen` for `layout`.
fn compute_menu_rect(screen: Rect, layout: MenuLayout) -> Rect {
    let max_w = (screen.width() - 2.0 * MENU_MARGIN).max(320.0);
    let max_h = (screen.height() - 2.0 * MENU_MARGIN).max(300.0);
    let w = crate::live::MENU_WIDTH.get().clamp(MENU_MIN_W, MENU_MAX_W).min(max_w);
    match layout {
        MenuLayout::Left => Rect::from_min_size(pos2(screen.left() + MENU_MARGIN, screen.top() + MENU_MARGIN), vec2(w, max_h)),
        MenuLayout::Right => Rect::from_min_size(pos2(screen.right() - MENU_MARGIN - w, screen.top() + MENU_MARGIN), vec2(w, max_h)),
        MenuLayout::Floating => {
            let h = crate::live::MENU_HEIGHT.get().clamp(MENU_MIN_H, MENU_MAX_H).min(max_h);
            let travel_x = (max_w - w).max(0.0);
            let travel_y = (max_h - h).max(0.0);
            let nx = crate::live::MENU_POS_X.get().clamp(0.0, 1.0);
            let ny = crate::live::MENU_POS_Y.get().clamp(0.0, 1.0);
            let pos = pos2(screen.left() + MENU_MARGIN + travel_x * nx, screen.top() + MENU_MARGIN + travel_y * ny);
            Rect::from_min_size(pos, vec2(w, h))
        }
    }
}

/// Converts a top-left logical position `(x, y)` for a floating window of size `(w, h)`
/// back into normalized `(0..=1, 0..=1)` travel fractions inside `screen`.
fn floating_pos_to_norm(screen: Rect, x: f32, y: f32, w: f32, h: f32) -> (f32, f32) {
    let max_w = (screen.width() - 2.0 * MENU_MARGIN).max(320.0);
    let max_h = (screen.height() - 2.0 * MENU_MARGIN).max(300.0);
    let travel_x = (max_w - w).max(0.0);
    let travel_y = (max_h - h).max(0.0);
    let nx = if travel_x > 0.5 {
        ((x - (screen.left() + MENU_MARGIN)) / travel_x).clamp(0.0, 1.0)
    } else {
        0.5
    };
    let ny = if travel_y > 0.5 {
        ((y - (screen.top() + MENU_MARGIN)) / travel_y).clamp(0.0, 1.0)
    } else {
        0.5
    };
    (nx, ny)
}

/// Paints a crisp 6-dot vector drag handle (avoids font glyph fallbacks).
fn paint_drag_grip(ui: &mut egui::Ui, hovered: bool) {
    let (rect, _) = ui.allocate_exact_size(vec2(10.0, 14.0), Sense::hover());
    let col = if hovered { ROSE_TEXT } else { FAINT };
    let p = ui.painter();
    for row in 0..3 {
        for col_i in 0..2 {
            let dot = Rect::from_min_size(
                pos2(rect.left() + 1.5 + col_i as f32 * 4.0, rect.top() + 2.0 + row as f32 * 4.0),
                vec2(2.0, 2.0),
            );
            p.rect_filled(dot, 0.0, col);
        }
    }
}

/// Customizable Tactical Slate F1 menu: supports Left/Right docked side drawers
/// (with draggable inner edge resize) and a freely movable/resizable Floating Window.
/// Returns false once closed by its Close button.
pub(crate) fn menu(ctx: &egui::Context, stats: &Stats, state: &mut MenuState, ambient_on: bool, actions: &mut Vec<Action>) -> bool {
    let mut open = true;
    let screen = ctx.content_rect();
    let layout = crate::live::menu_layout();
    let drawer_rect = compute_menu_rect(screen, layout);
    let menu_opacity = crate::live::MENU_OPACITY.get().clamp(0.50, 1.0);
    let drawer_bg = rgba_f(11, 12, 15, menu_opacity);

    let shown: Vec<_> = shown_tabs().collect();
    if !shown.iter().any(|(t, _)| *t == state.tab) {
        state.tab = Tab::Display;
    }

    super::feed::set_menu_open(super::overlay_active());

    // Q / E keyboard tab cycling when no text field has focus and pass-through is off.
    if !wants_keyboard() && !crate::live::MENU_PASSTHROUGH.get() {
        let prev = ui_key(ctx, Key::Q);
        let next = ui_key(ctx, Key::E);
        if (prev || next) && let Some(pos) = shown.iter().position(|(t, _)| *t == state.tab) {
            let delta = if next { 1i32 } else { -1 };
            let idx = (pos as i32 + delta).rem_euclid(shown.len() as i32) as usize;
            state.tab = shown[idx].0;
        }
    }
    if state.selected_tab != state.tab {
        state.selected_tab = state.tab;
        state.selected_key.clear();
        state.last_inspector = InspectorInfo::default();
    }

    let enter_pressed = !wants_keyboard() && ui_key(ctx, Key::Enter);

    egui::Area::new(egui::Id::new("victory menu"))
        .fixed_pos(drawer_rect.min)
        .order(egui::Order::Foreground)
        .show(ctx, |ui| {
            ui.set_min_size(drawer_rect.size());
            ui.set_max_size(drawer_rect.size());

            // Tactical Slate matte obsidian surface + 2px top amber rule.
            let p = ui.painter();
            p.rect(drawer_rect, 2.0, drawer_bg, Stroke::new(1.0f32, BORDER_GLASS), StrokeKind::Inside);
            p.rect_filled(Rect::from_min_size(drawer_rect.left_top(), vec2(drawer_rect.width(), 2.0)), 0.0, ROSE);

            // Floating window: sense header-bar drag underneath header controls so clicking
            // Move / Dock buttons still works cleanly while dragging anywhere else on the header moves it.
            let mut header_drag_hovered = false;
            if layout == MenuLayout::Floating {
                let drag_rect = Rect::from_min_size(drawer_rect.min, vec2(drawer_rect.width(), 38.0));
                let drag_resp = ui.interact(drag_rect, egui::Id::new("victory menu drag"), Sense::drag());
                header_drag_hovered = drag_resp.hovered() || drag_resp.dragged();
                if drag_resp.dragged() {
                    ctx.set_cursor_icon(egui::CursorIcon::Grabbing);
                    let delta = drag_resp.drag_delta();
                    if delta != egui::Vec2::ZERO {
                        let (nx, ny) = floating_pos_to_norm(
                            screen,
                            drawer_rect.left() + delta.x,
                            drawer_rect.top() + delta.y,
                            drawer_rect.width(),
                            drawer_rect.height(),
                        );
                        crate::live::MENU_POS_X.store(nx);
                        crate::live::MENU_POS_Y.store(ny);
                    }
                } else if drag_resp.hovered() {
                    ctx.set_cursor_icon(egui::CursorIcon::Grab);
                }
                if drag_resp.drag_stopped() {
                    crate::live::save_menu_pos(crate::live::MENU_POS_X.get(), crate::live::MENU_POS_Y.get());
                }
            }

            let inner = drawer_rect.shrink2(vec2(14.0, 12.0));
            let mut body_ui = ui.new_child(egui::UiBuilder::new().max_rect(inner).layout(Layout::top_down(Align::Min)));
            body_ui.set_clip_rect(drawer_rect.intersect(ui.clip_rect()));
            body_ui.spacing_mut().item_spacing = vec2(6.0, 8.0);

            // 1. Compact Header: optional drag grip + 3px amber mark + ReVIctory brand + Move & Layout toggles + FPS/VRAM.
            body_ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                if layout == MenuLayout::Floating {
                    paint_drag_grip(ui, header_drag_hovered);
                    ui.add_space(4.0);
                }
                let (mark, _) = ui.allocate_exact_size(vec2(3.0, 14.0), Sense::hover());
                ui.painter().rect_filled(mark, 0.0, ROSE);
                ui.add_space(7.0);
                ui.label(RichText::new("RE").size(14.0).strong().color(TEXT));
                ui.label(RichText::new("VI").size(14.0).strong().color(ROSE));
                ui.label(RichText::new("CTORY").size(14.0).strong().color(TEXT));
                ui.add_space(7.0);
                pill_badge(ui, "F1", GLASS_WELL, DIM);
                ui.add_space(6.0);
                let pt = crate::live::MENU_PASSTHROUGH.get();
                let pt_label = if pt { "Move: ON" } else { "Move: OFF" };
                if chip_button(ui, pt_label, pt, true)
                    .on_hover_text("Toggle in-game movement while this menu is open")
                    .clicked()
                {
                    crate::live::MENU_PASSTHROUGH.store(!pt);
                    crate::live::menu_passthrough_changed();
                    super::feed::set_menu_open(super::overlay_active());
                }
                ui.add_space(4.0);
                if chip_button(ui, layout.short_label(), layout == MenuLayout::Floating, true)
                    .on_hover_text("Cycle menu layout: Left Side Drawer → Right Side Drawer → Floating Window")
                    .clicked()
                {
                    crate::live::set_menu_layout(layout.next());
                }

                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    if inner.width() >= 530.0
                        && let Some((used, budget)) = stats.vram_local
                    {
                        let pct = used as f64 * 100.0 / budget.max(1) as f64;
                        let col = share_color(pct, crate::vram::warn_percent() as f64, 100.0);
                        ui.label(RichText::new(format!("{:.1}G VRAM", gib(used))).size(10.5).monospace().color(col));
                    }
                    if inner.width() >= 460.0 {
                        ui.label(RichText::new(format!("{:.1} ms", stats.frame_ms)).size(10.5).monospace().color(DIM));
                    }
                    let (fps, _) = shown_rate(stats);
                    ui.label(RichText::new(format!("{fps:.0} FPS")).size(11.5).strong().monospace().color(fps_color(fps)));
                });
            });

            // 2. Flat Architectural Tab Bar with 2px amber bottom underline.
            let pending_edits = state.title_edits.len();
            let tab_bar_resp = body_ui
                .horizontal(|ui| {
                    let n = shown.len().max(1) as f32;
                    let gap = 2.0;
                    let tab_w = ((inner.width() - gap * (n - 1.0)) / n).max(46.0);
                    ui.spacing_mut().item_spacing.x = gap;
                    for (tab, name) in &shown {
                        let selected = state.tab == *tab;
                        let label = if *tab == Tab::Graphics && pending_edits > 0 {
                            format!("{} ({pending_edits})", name.to_ascii_uppercase())
                        } else {
                            name.to_ascii_uppercase()
                        };
                        let (r, resp) = ui.allocate_exact_size(vec2(tab_w, 26.0), Sense::click());
                        if resp.clicked() {
                            state.tab = *tab;
                        }
                        let p = ui.painter_at(r);
                        if selected {
                            p.rect_filled(r, 0.0, GLASS_PANEL);
                            p.rect_filled(Rect::from_min_max(pos2(r.left(), r.bottom() - 2.0), r.max), 0.0, ROSE);
                        } else if resp.hovered() {
                            p.rect_filled(r, 0.0, GLASS_PANEL_HOVER);
                        }
                        p.text(
                            r.center(),
                            Align2::CENTER_CENTER,
                            label,
                            FontId::monospace(10.5),
                            if selected { TEXT } else if resp.hovered() { SUBTEXT } else { DIM },
                        );
                    }
                })
                .response;
            body_ui.painter().line_segment(
                [pos2(inner.left(), tab_bar_resp.rect.bottom()), pos2(inner.right(), tab_bar_resp.rect.bottom())],
                Stroke::new(1.0f32, BORDER_GLASS),
            );

            // Reserve space at bottom for the compact 2-line inspector + sticky footer.
            let inspector_h = 62.0;
            let footer_h = 34.0;
            let used_top = body_ui.cursor().top() - inner.top();
            let scroll_h = (inner.height() - used_top - inspector_h - footer_h - 16.0).max(140.0);

            // 3. Scrollable Tab Body.
            let mut inspector = InspectorInfo::default();
            let scrolled = egui::ScrollArea::vertical()
                .id_salt(("vice drawer", state.tab as u8))
                .auto_shrink([false, false])
                .max_width(inner.width())
                .min_scrolled_height(scroll_h)
                .max_height(scroll_h)
                .show(&mut body_ui, |ui| {
                    let scroll_w = ui.available_width().max(160.0);
                    ui.set_width(scroll_w);
                    ui.set_max_width(scroll_w);
                    let clip = ui.clip_rect().intersect(Rect::from_x_y_ranges(inner.left()..=inner.right(), ui.clip_rect().y_range()));
                    ui.set_clip_rect(clip);
                    ui.spacing_mut().item_spacing = vec2(6.0, 5.0);
                    match state.tab {
                        Tab::Display => display_tab(ui, stats, state, &mut inspector),
                        Tab::Graphics => graphics_tab(ui, state, &mut inspector),
                        Tab::Overlay => overlay_tab(ui, state, &mut inspector),
                        Tab::Achievements => achievements_tab(ui, state, &mut inspector),
                        Tab::Cheats => cheats_tab(ui, state, &mut inspector),
                        Tab::Tunables => tunables_tab(ui, state, &mut inspector),
                        Tab::Dev => dev_tab(ui, stats, actions, state, ambient_on, &mut inspector),
                    }
                    ui.add_space(6.0);
                });
            state.content_height = scrolled.content_size.y;

            if !inspector.title.is_empty() {
                state.last_inspector = inspector;
            }

            // 4. Compact Contextual Inspector Card (height-bounded so long descriptions never push footer offscreen).
            let info = &state.last_inspector;
            let insp_inner_h = (inspector_h - 14.0).max(32.0);
            let insp_resp = egui::Frame::new()
                .fill(GLASS_WELL)
                .stroke(Stroke::new(1.0f32, BORDER_SUBTLE))
                .corner_radius(2.0)
                .inner_margin(Margin { left: 11, right: 10, top: 6, bottom: 6 })
                .show(&mut body_ui, |ui| {
                    ui.set_width((inner.width() - 22.0).max(160.0));
                    ui.set_min_height(insp_inner_h);
                    ui.set_max_height(insp_inner_h);
                    if info.title.is_empty() {
                        ui.label(RichText::new("Hover any setting for details · Q / E switch tabs").size(10.5).color(FAINT));
                    } else {
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(info.title.to_ascii_uppercase()).size(10.0).strong().monospace().color(ROSE_TEXT));
                            if let Some(entry_name) = info.reset_entry
                                && let Some(e) = crate::live::entries().iter().find(|e| e.name() == entry_name)
                                && e.changed()
                            {
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    if ui
                                        .add(
                                            egui::Button::new(RichText::new("Reset").size(10.0).strong().color(TEXT))
                                                .fill(GLASS_PANEL_HOVER)
                                                .stroke(Stroke::new(1.0f32, BORDER_GLASS))
                                                .corner_radius(2.0)
                                                .min_size(vec2(0.0, 18.0)),
                                        )
                                        .clicked()
                                    {
                                        e.reset();
                                    }
                                });
                            }
                        });
                        egui::ScrollArea::vertical()
                            .id_salt("vice inspector body")
                            .max_height((insp_inner_h - 18.0).max(18.0))
                            .show(ui, |ui| {
                                ui.add(egui::Label::new(RichText::new(&info.body).size(11.0).color(DIM)).wrap());
                            });
                    }
                })
                .response;
            if !info.title.is_empty() {
                body_ui.painter().rect_filled(Rect::from_min_size(insp_resp.rect.min, vec2(2.0, insp_resp.rect.height())), 0.0, ROSE);
            }

            // 5. Minimal Footer Bar.
            rose_rule(&mut body_ui);
            body_ui.horizontal(|ui| {
                let cap_badge = short_fps_cap_badge(crate::live::FRAME_INTERVAL_SET.get(), crate::live::FRAME_INTERVAL_MS.get());
                ui.label(RichText::new(format!("{cap_badge} · F1/ESC close · Q/E tabs")).size(10.0).monospace().color(DIM));
                ui.add_space(8.0);
                // Leave the game through its own shutdown, as its own menu does.
                if chip_button(ui, "Quit game", false, true).clicked() {
                    actions.push(Action::Quit);
                }
                if chip_button(ui, "Restart game", false, true).clicked() {
                    actions.push(Action::Restart);
                }

                if state.tab == Tab::Graphics {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        let settings = super::feed::title_settings();
                        let editable = settings.as_ref().is_some_and(|s| s.edit.is_ok());
                        let pending = state.title_edits.len();
                        let apply_lbl = if pending > 0 { format!("Apply ({pending})") } else { "Apply".to_owned() };
                        let apply_clicked = chip_button(ui, &apply_lbl, pending > 0, editable).clicked() || (editable && pending > 0 && enter_pressed);
                        if apply_clicked {
                            let changes = if !state.title_edits.is_empty() {
                                std::mem::take(&mut state.title_edits)
                            } else {
                                settings.as_ref().map(|s| s.knobs.iter().map(|k| (k.name, k.value)).collect()).unwrap_or_default()
                            };
                            super::feed::request_title_settings(changes);
                            super::feed::force_title_settings();
                        }
                        if pending > 0 && chip_button(ui, "Revert", false, true).clicked() {
                            state.title_edits.clear();
                        }
                    });
                }
            });

            // 6. Direct edge & corner resize handles (docked inner edge + floating edges/corner).
            let max_w = (screen.width() - 2.0 * MENU_MARGIN).max(320.0);
            let max_h = (screen.height() - 2.0 * MENU_MARGIN).max(300.0);
            let edge = 7.0;
            match layout {
                MenuLayout::Left => {
                    let r_rect = Rect::from_min_max(
                        pos2(drawer_rect.right() - edge, drawer_rect.top() + 2.0),
                        pos2(drawer_rect.right() + 2.0, drawer_rect.bottom()),
                    );
                    let resp = ui.interact(r_rect, egui::Id::new("victory menu resize r"), Sense::drag());
                    if resp.hovered() || resp.dragged() {
                        ctx.set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
                        ui.painter().line_segment(
                            [pos2(drawer_rect.right() - 1.0, drawer_rect.top() + 2.0), pos2(drawer_rect.right() - 1.0, drawer_rect.bottom())],
                            Stroke::new(2.0f32, ROSE),
                        );
                    }
                    if resp.dragged() {
                        let next_w = (drawer_rect.width() + resp.drag_delta().x).clamp(MENU_MIN_W, MENU_MAX_W).min(max_w);
                        crate::live::MENU_WIDTH.store(next_w);
                    }
                    if resp.drag_stopped() {
                        crate::live::menu_width_changed();
                    }
                }
                MenuLayout::Right => {
                    let l_rect = Rect::from_min_max(
                        pos2(drawer_rect.left() - 2.0, drawer_rect.top() + 2.0),
                        pos2(drawer_rect.left() + edge, drawer_rect.bottom()),
                    );
                    let resp = ui.interact(l_rect, egui::Id::new("victory menu resize l"), Sense::drag());
                    if resp.hovered() || resp.dragged() {
                        ctx.set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
                        ui.painter().line_segment(
                            [pos2(drawer_rect.left() + 1.0, drawer_rect.top() + 2.0), pos2(drawer_rect.left() + 1.0, drawer_rect.bottom())],
                            Stroke::new(2.0f32, ROSE),
                        );
                    }
                    if resp.dragged() {
                        let next_w = (drawer_rect.width() - resp.drag_delta().x).clamp(MENU_MIN_W, MENU_MAX_W).min(max_w);
                        crate::live::MENU_WIDTH.store(next_w);
                    }
                    if resp.drag_stopped() {
                        crate::live::menu_width_changed();
                    }
                }
                MenuLayout::Floating => {
                    // Right edge (keeps left anchored).
                    let r_rect = Rect::from_min_max(
                        pos2(drawer_rect.right() - edge, drawer_rect.top() + 38.0),
                        pos2(drawer_rect.right() + 2.0, drawer_rect.bottom() - 16.0),
                    );
                    let r_resp = ui.interact(r_rect, egui::Id::new("victory menu float resize r"), Sense::drag());
                    if r_resp.hovered() || r_resp.dragged() {
                        ctx.set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
                        ui.painter().line_segment(
                            [pos2(drawer_rect.right() - 1.0, drawer_rect.top() + 2.0), pos2(drawer_rect.right() - 1.0, drawer_rect.bottom())],
                            Stroke::new(2.0f32, ROSE),
                        );
                    }
                    if r_resp.dragged() {
                        let next_w = (drawer_rect.width() + r_resp.drag_delta().x).clamp(MENU_MIN_W, MENU_MAX_W).min(max_w);
                        let (nx, ny) = floating_pos_to_norm(screen, drawer_rect.left(), drawer_rect.top(), next_w, drawer_rect.height());
                        crate::live::MENU_WIDTH.store(next_w);
                        crate::live::MENU_POS_X.store(nx);
                        crate::live::MENU_POS_Y.store(ny);
                    }
                    if r_resp.drag_stopped() {
                        crate::live::menu_width_changed();
                        crate::live::save_menu_pos(crate::live::MENU_POS_X.get(), crate::live::MENU_POS_Y.get());
                    }

                    // Left edge (keeps right anchored).
                    let l_rect = Rect::from_min_max(
                        pos2(drawer_rect.left() - 2.0, drawer_rect.top() + 38.0),
                        pos2(drawer_rect.left() + edge, drawer_rect.bottom() - 16.0),
                    );
                    let l_resp = ui.interact(l_rect, egui::Id::new("victory menu float resize l"), Sense::drag());
                    if l_resp.hovered() || l_resp.dragged() {
                        ctx.set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
                        ui.painter().line_segment(
                            [pos2(drawer_rect.left() + 1.0, drawer_rect.top() + 2.0), pos2(drawer_rect.left() + 1.0, drawer_rect.bottom())],
                            Stroke::new(2.0f32, ROSE),
                        );
                    }
                    if l_resp.dragged() {
                        let old_right = drawer_rect.right();
                        let next_w = (drawer_rect.width() - l_resp.drag_delta().x).clamp(MENU_MIN_W, MENU_MAX_W).min(max_w);
                        let new_left = old_right - next_w;
                        let (nx, ny) = floating_pos_to_norm(screen, new_left, drawer_rect.top(), next_w, drawer_rect.height());
                        crate::live::MENU_WIDTH.store(next_w);
                        crate::live::MENU_POS_X.store(nx);
                        crate::live::MENU_POS_Y.store(ny);
                    }
                    if l_resp.drag_stopped() {
                        crate::live::menu_width_changed();
                        crate::live::save_menu_pos(crate::live::MENU_POS_X.get(), crate::live::MENU_POS_Y.get());
                    }

                    // Bottom edge (keeps top anchored).
                    let b_rect = Rect::from_min_max(
                        pos2(drawer_rect.left() + 8.0, drawer_rect.bottom() - edge),
                        pos2(drawer_rect.right() - 16.0, drawer_rect.bottom() + 2.0),
                    );
                    let b_resp = ui.interact(b_rect, egui::Id::new("victory menu float resize b"), Sense::drag());
                    if b_resp.hovered() || b_resp.dragged() {
                        ctx.set_cursor_icon(egui::CursorIcon::ResizeVertical);
                        ui.painter().line_segment(
                            [pos2(drawer_rect.left(), drawer_rect.bottom() - 1.0), pos2(drawer_rect.right(), drawer_rect.bottom() - 1.0)],
                            Stroke::new(2.0f32, ROSE),
                        );
                    }
                    if b_resp.dragged() {
                        let next_h = (drawer_rect.height() + b_resp.drag_delta().y).clamp(MENU_MIN_H, MENU_MAX_H).min(max_h);
                        let (nx, ny) = floating_pos_to_norm(screen, drawer_rect.left(), drawer_rect.top(), drawer_rect.width(), next_h);
                        crate::live::MENU_HEIGHT.store(next_h);
                        crate::live::MENU_POS_X.store(nx);
                        crate::live::MENU_POS_Y.store(ny);
                    }
                    if b_resp.drag_stopped() {
                        crate::live::menu_height_changed();
                        crate::live::save_menu_pos(crate::live::MENU_POS_X.get(), crate::live::MENU_POS_Y.get());
                    }

                    // Bottom-right diagonal corner resize grip (keeps top-left anchored).
                    let c_rect = Rect::from_min_max(
                        pos2(drawer_rect.right() - 16.0, drawer_rect.bottom() - 16.0),
                        pos2(drawer_rect.right() + 2.0, drawer_rect.bottom() + 2.0),
                    );
                    let c_resp = ui.interact(c_rect, egui::Id::new("victory menu float resize br"), Sense::drag());
                    let grip_col = if c_resp.hovered() || c_resp.dragged() {
                        ctx.set_cursor_icon(egui::CursorIcon::ResizeNwSe);
                        ROSE
                    } else {
                        BORDER_HOVER
                    };
                    let gp = ui.painter();
                    for offset in [4.0, 8.0, 12.0] {
                        gp.line_segment(
                            [
                                pos2(drawer_rect.right() - offset, drawer_rect.bottom() - 2.0),
                                pos2(drawer_rect.right() - 2.0, drawer_rect.bottom() - offset),
                            ],
                            Stroke::new(1.25f32, grip_col),
                        );
                    }
                    if c_resp.dragged() {
                        let d = c_resp.drag_delta();
                        let next_w = (drawer_rect.width() + d.x).clamp(MENU_MIN_W, MENU_MAX_W).min(max_w);
                        let next_h = (drawer_rect.height() + d.y).clamp(MENU_MIN_H, MENU_MAX_H).min(max_h);
                        let (nx, ny) = floating_pos_to_norm(screen, drawer_rect.left(), drawer_rect.top(), next_w, next_h);
                        crate::live::MENU_WIDTH.store(next_w);
                        crate::live::MENU_HEIGHT.store(next_h);
                        crate::live::MENU_POS_X.store(nx);
                        crate::live::MENU_POS_Y.store(ny);
                    }
                    if c_resp.drag_stopped() {
                        crate::live::menu_width_changed();
                        crate::live::menu_height_changed();
                        crate::live::save_menu_pos(crate::live::MENU_POS_X.get(), crate::live::MENU_POS_Y.get());
                    }
                }
            }
        });
    let _ = &mut open;
    open
}

fn ui_key(ctx: &egui::Context, key: Key) -> bool {
    ctx.input(|i| i.key_pressed(key))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A plausible frame's numbers for pictures of the overlay.
    pub(crate) fn sample_stats() -> Stats {
        let mut s = Stats {
            fps: 31.4,
            frame_ms: 31.8,
            p90_ms: 38.0,
            low1_fps: 17.0,
            max_ms: 81.0,
            card_busy: 88.0,
            card_ms: 28.0,
            submit_ms: 19.6,
            copies_ms: 1.4,
            textures_ms: 3.1,
            draws: 8903,
            size: (1920, 1080),
            gpu_name: "AMD Radeon RX 9070 XT".into(),
            cpu_name: "AMD Ryzen 7 9800X3D".into(),
            cpu_pct: 41.0,
            cores_pct: (0..16).map(|i| [62.0, 35.0, 91.0, 20.0, 48.0, 12.0, 70.0, 30.0][i % 8]).collect(),
            vram_local: Some((11_800 << 20, 13_400 << 20)),
            vram_reserved: Some(7_700 << 20),
            vram_dedicated: Some(16 << 30),
            vram_shared: Some(900 << 20),
            vram_parts: [2_900 << 20, 4_100 << 20, 1_300 << 20, 800 << 20],
            vram_other: Some(2_700 << 20),
            vram_others: None,
            commit: 31 << 30,
            ram_used: 21 << 30,
            ram_total: 64 << 30,
            commit_used: 52 << 30,
            commit_total: 80 << 30,
            translators: Some(Translators { calls: 61_000.0, ms: 14.2, lists: 23.0, abandoned: 0.1, late_lists: 0.4, late_ms: 1.3, latest_ms: 2.8 }),
            texture_queue: [4096, 12, 0, 3, 2],
            texture_uploads: (182_000, 31 << 30),
            pipelines_making: 2,
            pipelines: [412, 6_900, 1_200],
            pipeline_paths: [[6_900, 6_900 * 2_000, 15_000], [0, 0, 0], [380, 380 * 9_000, 140_000], [32, 32 * 700_000, 1_900_000]],
            shader_cache: (7_350, 12),
            interval_ms: Some(33.333),
            title_interval_ms: Some(33.333),
            now: 12.0,
            ..Default::default()
        };
        s.history.extend((0..360).map(|i| {
            let t = 2.0 + i as f32 * (10.0 / 360.0);
            let wobble = ((i as f32) * 0.37).sin() * 3.0 + ((i as f32) * 0.11).cos() * 2.0;
            let spike = if i % 97 == 40 { 45.0 } else if i % 53 == 7 { 18.0 } else { 0.0 };
            (t, 31.5 + wobble + spike)
        }));
        s
    }

    #[test]
    fn video_memory_keeps_budget_capacity_and_usage_distinct() {
        let lines = video_memory_lines(Some((17 << 30, 16 << 30)), Some(24 << 30), Some(1 << 29));
        assert_eq!(lines, ["17.0 of 16.0 GiB budget", "capacity 24.0 GiB · shared 0.5 GiB"]);
        assert_eq!(video_memory_lines(None, None, Some(0))[0], "N/A of N/A GiB budget");
    }

    #[test]
    fn levels_are_named() {
        assert_eq!(knob_value("directionalShadowQuality", 3), "4096 px cascades");
        assert_eq!(knob_value("taa", 0), "Off (no TAA, no jitter)");
        assert_eq!(knob_short_value("taa", 1), "TAA");
        assert_eq!(knob_short_value("taa", 2), "TAA High");
        assert_eq!(knob_label("taa"), "Anti-aliasing");
        let taa = TitleKnob { name: "taa", value: 1, start: 1, max: 2 };
        assert_eq!(knob_choices(&taa), 0..=2);
        assert_eq!(knob_value("treeQuality", 2), "Level 2");
        assert_eq!(knob_short_value("treeQuality", 2), "High");
        assert_eq!(knob_label("imposterQuality"), "Far trees");
        let k = TitleKnob { name: "treeQuality", value: 5, start: 0, max: 7 };
        assert_eq!(knob_choices(&k), 0..=5);
        let k = TitleKnob { name: "treeQuality", value: 0, start: 1, max: 7 };
        assert_eq!(knob_choices(&k), 0..=3);
    }

    #[test]
    fn fps_cap_labels_match_presets() {
        assert_eq!(current_fps_cap_label(false, 33.333), "Game Default (30 FPS)");
        assert_eq!(current_fps_cap_label(true, 0.0), "Uncapped");
        assert_eq!(current_fps_cap_label(true, 16.667), "60 FPS  (16.7 ms)");
        assert_eq!(current_fps_cap_label(true, 33.333), "30 FPS  (33.3 ms)");
        assert_eq!(current_fps_cap_label(true, 10.0), "100 FPS  (10.0 ms)");
    }

    /// Every HUD style and every drawer tab builds cleanly without panicking.
    #[test]
    fn every_tab_builds() {
        let ctx = egui::Context::default();
        apply_style(&ctx);
        let stats = sample_stats();
        let mut state = MenuState::default();
        for (tab, _) in TABS {
            state.tab = tab;
            for _ in 0..2 {
                let input = egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(1280.0, 720.0))),
                    ..Default::default()
                };
                let out = ctx.run(input, |ctx| {
                    hud(ctx, &stats);
                    let mut actions = Vec::new();
                    assert!(menu(ctx, &stats, &mut state, false, &mut actions));
                });
                assert!(!out.shapes.is_empty());
            }
        }
        // Test all 4 F3 HUD layout modes directly.
        for style in HudStyle::ALL {
            let out = ctx.run(egui::RawInput::default(), |ctx| {
                egui::Area::new(egui::Id::new(("test hud", style as u8))).show(ctx, |ui| match style {
                    HudStyle::Frameless => hud_frameless(ui, &stats, 0.85, true, true, true),
                    HudStyle::Ticker => hud_ticker(ui, &stats, 0.85, true, true, true),
                    HudStyle::Card => hud_card(ui, &stats, 0.85, true, true, true),
                    HudStyle::Pill => hud_pill(ui, &stats, 0.85, true),
                });
            });
            assert!(!out.shapes.is_empty());
        }
        // Directly exercise Cheats, Tunables, and Dev tabs even when opt-in flags are off.
        let out = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let mut insp = InspectorInfo::default();
                let mut actions = Vec::new();
                achievements_tab(ui, &mut state, &mut insp);
                cheats_tab(ui, &mut state, &mut insp);
                tunables_tab(ui, &mut state, &mut insp);
                dev_tab(ui, &stats, &mut actions, &mut state, true, &mut insp);
                dev_tab(ui, &stats, &mut actions, &mut state, false, &mut insp);
            });
        });
        assert!(!out.shapes.is_empty());
        assert_eq!(shown_tabs().any(|(t, _)| t == Tab::Achievements), crate::achieve::enabled());
        assert_eq!(shown_tabs().any(|(t, _)| t == Tab::Tunables), crate::live::DEV_MODE.get());
        assert_eq!(shown_tabs().any(|(t, _)| t == Tab::Dev), crate::live::DEV_MODE.get());
    }

    #[test]
    fn the_fps_shown_follows_frame_generation() {
        let mut s = sample_stats();
        assert_eq!(shown_rate(&s), (s.fps, None));
        s.generation = Some(Generation { presented_fps: 118.0, real_fps: 60.0, measured: true, share: 1.0, hudless: 1.0 });
        assert_eq!(shown_rate(&s), (118.0, Some("real 60".to_owned())));
        s.generation = Some(Generation { presented_fps: 90.0, real_fps: 60.0, measured: false, share: 0.5, hudless: 0.0 });
        assert_eq!(shown_rate(&s), (90.0, Some("real 60 · est.".to_owned())));
        s.generation = Some(Generation { presented_fps: 60.0, real_fps: 60.0, measured: true, share: 0.0, hudless: 0.0 });
        assert_eq!(shown_rate(&s), (s.fps, None));
    }

    #[test]
    fn menu_layouts_stay_within_screen_and_roundtrip_floating_pos() {
        for (w, h) in [(1280.0, 720.0), (1920.0, 1080.0), (3440.0, 1440.0)] {
            let screen = Rect::from_min_size(Pos2::ZERO, vec2(w, h));
            let left = compute_menu_rect(screen, MenuLayout::Left);
            let right = compute_menu_rect(screen, MenuLayout::Right);
            let float = compute_menu_rect(screen, MenuLayout::Floating);
            assert!((left.left() - MENU_MARGIN).abs() < 1e-3);
            assert!((right.right() - (w - MENU_MARGIN)).abs() < 1e-3);
            assert!((left.width() - right.width()).abs() < 1e-3);
            assert!(float.left() >= MENU_MARGIN - 0.5 && float.right() <= w - MENU_MARGIN + 0.5);
            assert!(float.top() >= MENU_MARGIN - 0.5 && float.bottom() <= h - MENU_MARGIN + 0.5);
            // Round-trip a dragged top-left coordinate cleanly inside bounds.
            let target_x = MENU_MARGIN + 120.0;
            let target_y = MENU_MARGIN + 40.0;
            let (nx, ny) = floating_pos_to_norm(screen, target_x, target_y, float.width(), float.height());
            assert!((0.0..=1.0).contains(&nx) && (0.0..=1.0).contains(&ny));
        }
    }

    #[test]
    fn the_next_starts_fsr_choice_reads_back_with_defaults() {
        assert_eq!(fsr_next(None, None), ("off".to_owned(), "3".to_owned()));
        assert_eq!(fsr_next(Some("balanced"), Some("4")), ("balanced".to_owned(), "4".to_owned()));
        assert_eq!(fsr_next(Some(" performance "), Some("5")), ("performance".to_owned(), "3".to_owned()));
        assert_eq!(fsr_next(Some("ultra"), None), ("off".to_owned(), "3".to_owned()));
    }

    /// Long streaming feed rows and env paths on the Dev tab must never shift
    /// subsequent widgets left of the drawer or push the scrollbar past its
    /// right edge.
    #[test]
    fn dev_tab_never_overflows_drawer_bounds() {
        super::super::feed::publish(
            "Title streaming (VICTORY_TITLE_STREAM_PROBE)",
            vec![
                ("Title frames".into(), "49.2 a second".into()),
                ("Texture level pool".into(), "2636 MB in use (most 2754, peak 4076) of 6236 MB".into()),
                (
                    "Batch ring".into(),
                    "14.2 begun/s, 14.0 retired/s, at most 3 in flight, 21 MB in flight or reserved".into(),
                ),
                (
                    "Job lists".into(),
                    "3.2 waiting (most 21), 0.5 issued (most 21), 1.1 to let go, at least 59 free of 64".into(),
                ),
                (
                    "First list".into(),
                    "due yet held at 0% of looks (0 frames), not due yet at 60%".into(),
                ),
            ],
        );

        let stats = sample_stats();
        for (w, h) in [(1920.0, 1080.0), (1280.0, 720.0)] {
            let ctx = egui::Context::default();
            apply_style(&ctx);
            let mut state = MenuState::default();
            state.tab = Tab::Dev;
            let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(w, h));
            let drawer = compute_menu_rect(screen, crate::live::menu_layout());
            let min_x = drawer.left();
            let max_x = drawer.right();

            // Run 3 passes so ScrollArea content_size stabilizes across frames.
            let mut last = None;
            for _ in 0..3 {
                let input = egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(w, h))),
                    ..Default::default()
                };
                let out = ctx.run(input, |ctx| {
                    let mut actions = Vec::new();
                    assert!(menu(ctx, &stats, &mut state, false, &mut actions));
                });
                last = Some(out);
            }
            let out = last.unwrap();
            let clipped = ctx.tessellate(out.shapes, out.pixels_per_point);
            assert!(!clipped.is_empty());
            for cp in &clipped {
                // Every clip rect of the drawer must remain horizontally within the drawer
                // (or intersect it without extending past the drawer edges when painting).
                if let egui::epaint::Primitive::Mesh(mesh) = &cp.primitive {
                    for v in &mesh.vertices {
                        // Only check vertices that actually fall inside the primitive's clip rect.
                        let x = v.pos.x.clamp(cp.clip_rect.min.x, cp.clip_rect.max.x);
                        assert!(
                            x >= min_x - 1.5 && x <= max_x + 1.5,
                            "Dev tab vertex leaked horizontally at {w}x{h}: x={x} (raw {}), clip={:?}, drawer=[{min_x}, {max_x}]",
                            v.pos.x,
                            cp.clip_rect
                        );
                    }
                }
            }
        }
    }
}
