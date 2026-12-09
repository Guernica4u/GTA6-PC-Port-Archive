//! What the overlay shows:
//! - **F3 HUD:** Tactical Slate **Frameless** micro-meters by default (crisp
//!   drop-shadow monospace telemetry with sharp left accent ticks and an amber
//!   sparkline over the game frame — zero card clutter), plus selectable
//!   Compact Bar, Telemetry Card, and Compact Badge styles, corner anchor,
//!   opacity, metric toggles, and persistent open/closed visibility saved in
//!   `overlay.txt`.
//! - **F1 Menu:** Sharp matte obsidian **Tactical Slate** side drawer so the
//!   live game world remains visible on the right while tweaking Display,
//!   Graphics, Lighting, Overlay, and opt-in Cheats and Dev tabs.

// The look's whole kit (colours, rows, meters) as ReVictory's drawer has it;
// this one shows its Cheats tab only.
#![allow(dead_code)]

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

use egui::epaint::{CornerRadius, Mesh, Shadow};
use egui::{
    Align, Align2, Color32, FontId, Key, Layout, Margin, Pos2, Rect, RichText, Sense, Stroke,
    StrokeKind, pos2, vec2,
};

mod online;

/// The co-op HUD over the game while in a lobby and the menu is shut
/// (`online::hud`).
pub(crate) fn coop_hud(ctx: &egui::Context, state: &mut MenuState) {
    online::hud(ctx, &mut state.online);
}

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
pub(crate) const DRAWER_BG: Color32 = rgba(11, 12, 15, 244);
pub(crate) const GLASS_PANEL: Color32 = rgba(18, 21, 29, 236);
pub(crate) const GLASS_PANEL_HOVER: Color32 = rgba(25, 29, 40, 245);
pub(crate) const GLASS_WELL: Color32 = rgba(9, 10, 13, 244);
pub(crate) const GLASS_POPUP: Color32 = rgba(13, 15, 20, 252);
pub(crate) const HUD_SCRIM_DARK: Color32 = rgba(11, 12, 15, 238);

pub(crate) const BORDER_GLASS: Color32 = Color32::from_rgb(38, 44, 56);
pub(crate) const BORDER_SUBTLE: Color32 = Color32::from_rgb(28, 32, 42);
pub(crate) const BORDER_HOVER: Color32 = Color32::from_rgb(56, 64, 82);

pub(crate) const INK_DARK: Color32 = Color32::from_rgb(11, 12, 15);
pub(crate) const TEXT: Color32 = Color32::from_rgb(238, 241, 246);
pub(crate) const SUBTEXT: Color32 = Color32::from_rgb(196, 203, 216);
pub(crate) const DIM: Color32 = Color32::from_rgb(138, 147, 166);
pub(crate) const FAINT: Color32 = Color32::from_rgb(92, 100, 117);

// Disciplined Vice Amber accent & semantic telemetry colors.
pub(crate) const ROSE: Color32 = Color32::from_rgb(240, 178, 58);
pub(crate) const ROSE_TEXT: Color32 = Color32::from_rgb(247, 195, 92);
pub(crate) const ROSE_SOFT: Color32 = rgba(240, 178, 58, 34);
pub(crate) const ROSE_BORDER: Color32 = rgba(240, 178, 58, 135);
pub(crate) const ORANGE: Color32 = Color32::from_rgb(235, 140, 62);
pub(crate) const TEAL: Color32 = Color32::from_rgb(75, 194, 123);
pub(crate) const TEAL_SOFT: Color32 = rgba(75, 194, 123, 32);
pub(crate) const AMBER: Color32 = Color32::from_rgb(240, 178, 58);
pub(crate) const BAD: Color32 = Color32::from_rgb(217, 76, 87);
pub(crate) const BLUE_ACCENT: Color32 = Color32::from_rgb(111, 168, 232);
pub(crate) const VIOLET_ACCENT: Color32 = Color32::from_rgb(163, 139, 230);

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

/// Windows' own fonts with Chinese, Japanese and Korean glyphs, the first one
/// found is used (none is shipped): egui's built-in fonts have none, so larp's
/// localized labels (zh-CN, zh-TW, ...) showed as boxes.
const CJK_FONTS: [&str; 5] = ["msyh.ttc", "msjh.ttc", "Deng.ttf", "simhei.ttf", "malgun.ttf"];

/// egui's fonts with a Windows CJK font after each family's own, so Latin text
/// keeps its look and other characters fall back to it.
fn add_cjk_fallback(ctx: &egui::Context) {
    let windir = std::env::var_os("WINDIR").unwrap_or_else(|| "C:\\Windows".into());
    let fonts = std::path::Path::new(&windir).join("Fonts");
    let Some((name, bytes)) = CJK_FONTS.iter().find_map(|f| std::fs::read(fonts.join(f)).ok().map(|b| (*f, b))) else {
        tracing::warn!("overlay: no Windows CJK font found ({CJK_FONTS:?}); Chinese text shows as boxes");
        return;
    };
    let mut defs = egui::FontDefinitions::default();
    // The first face of a collection (.ttc): YaHei / JhengHei regular.
    defs.font_data.insert("cjk".to_owned(), std::sync::Arc::new(egui::FontData::from_owned(bytes)));
    for family in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
        defs.families.entry(family).or_default().push("cjk".to_owned());
    }
    ctx.set_fonts(defs);
    tracing::info!("overlay: CJK text falls back to {name}");
}

/// The overlay's look, put on a context once.
pub(crate) fn apply_style(ctx: &egui::Context) {
    use egui::TextStyle;
    add_cjk_fallback(ctx);
    ctx.set_visuals(egui::Visuals::dark());
    ctx.style_mut(|s| {
        s.text_styles
            .insert(TextStyle::Heading, FontId::proportional(17.0));
        s.text_styles
            .insert(TextStyle::Body, FontId::proportional(12.5));
        s.text_styles
            .insert(TextStyle::Button, FontId::proportional(12.0));
        s.text_styles
            .insert(TextStyle::Small, FontId::proportional(10.5));
        s.text_styles
            .insert(TextStyle::Monospace, FontId::monospace(11.0));
        let sp = &mut s.spacing;
        sp.item_spacing = vec2(8.0, 6.0);
        sp.button_padding = vec2(10.0, 5.0);
        sp.window_margin = Margin::same(0);
        sp.interact_size = vec2(32.0, 24.0);
        sp.slider_width = 112.0;
        sp.combo_width = 166.0;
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
        v.window_shadow = Shadow {
            offset: [0, 8],
            blur: 20,
            spread: 0,
            color: Color32::from_black_alpha(190),
        };
        v.popup_shadow = Shadow {
            offset: [0, 8],
            blur: 18,
            spread: 0,
            color: Color32::from_black_alpha(200),
        };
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
    pub(crate) ram_used: u64,
    pub(crate) ram_total: u64,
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
            (
                g.presented_fps,
                Some(format!("real {:.0}{estimated}", g.real_fps)),
            )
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
    /// larp's settings (its F10 menu's options).
    #[default]
    Settings,
    Cheats,
    /// Co-op lobbies (`online`).
    Online,
}

const TABS: [(Tab, &str); 3] = [
    (Tab::Settings, "Settings"),
    (Tab::Cheats, "Cheats"),
    (Tab::Online, "Online"),
];

/// The tabs shown: larp's settings (also its F10 menu), the cheats and
/// co-op. The performance panel is F3 (and larp's F9).
fn shown_tabs() -> impl Iterator<Item = (Tab, &'static str)> {
    TABS.into_iter()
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
    weather_lock: bool,
    clock_hour: u8,
    clock_minute: u8,
    wardrobe_mode_items: bool,
    wardrobe_category: String,
    wardrobe_search: String,
    wardrobe_selected_outfit: u32,
    wardrobe_selected_item: u32,
    cheats_catalog_requested: bool,
    /// Benchmark tools: the saved spots (read when the tab opens), the name a
    /// new one gets, the typed position, the cash a test starts with, the
    /// speed multiplier and fly speed chosen.
    bench_spots: Option<Vec<super::feed::BenchSpot>>,
    bench_spot_name: String,
    bench_coords: [String; 4],
    bench_cash: String,
    /// Changes picked in the Cheats tab and not applied yet ("Apply all
    /// changes"): the relationship level and Jason's and Lucia's Criminal
    /// Profile scores.
    staged_relationship: Option<u8>,
    staged_profiles: [Option<i8>; 2],
    bench_speed: u8,
    bench_fly: u16,
    /// Target character for Fitness stats: `0` = Active, `1` = Jason, `2` = Lucia.
    fitness_target: u8,
    /// The Online tab's fields and the co-op HUD's chat line.
    online: online::Online,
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
            weather_lock: false,
            clock_hour: 12,
            clock_minute: 0,
            wardrobe_mode_items: false,
            wardrobe_category: String::new(),
            wardrobe_search: String::new(),
            wardrobe_selected_outfit: 0,
            wardrobe_selected_item: 0,
            cheats_catalog_requested: false,
            bench_spots: None,
            bench_spot_name: String::new(),
            bench_coords: Default::default(),
            bench_cash: "100000".to_owned(),
            staged_relationship: None,
            staged_profiles: [None; 2],
            bench_speed: 4,
            bench_fly: 60,
            fitness_target: 0,
            online: online::Online::default(),
        }
    }
}

/// The FSR profiles the menu offers for the next start: saved value, label.
const FSR_PROFILES: [(&str, &str); 5] = [
    ("off", "Off (Native)"),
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
        choices
            .iter()
            .find(|(k, _)| *k == v)
            .map_or(default, |(k, _)| *k)
            .to_owned()
    };
    (
        pick(profile, &FSR_PROFILES, "off"),
        pick(version, &FSR_VERSIONS, "3"),
    )
}

pub(crate) fn gib(bytes: u64) -> f64 {
    bytes as f64 / (1u64 << 30) as f64
}

fn gib_or(bytes: Option<u64>) -> String {
    bytes.map_or_else(|| "N/A".to_owned(), |b| format!("{:.1}", gib(b)))
}

/// The video memory lines: the process's use against the system's budget,
/// and the card's capacity and the shared memory used.
pub(crate) fn video_memory_lines(
    local: Option<(u64, u64)>,
    dedicated: Option<u64>,
    shared: Option<u64>,
) -> [String; 2] {
    [
        format!(
            "{} of {} GiB budget",
            gib_or(local.map(|s| s.0)),
            gib_or(local.map(|s| s.1))
        ),
        format!(
            "capacity {} GiB · shared {} GiB",
            gib_or(dedicated),
            gib_or(shared)
        ),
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

/// Horizontal gradient band from `left` to `right`.
fn gradient(painter: &egui::Painter, rect: Rect, left: Color32, right: Color32) {
    let mut mesh = Mesh::default();
    mesh.colored_vertex(rect.left_top(), left);
    mesh.colored_vertex(rect.right_top(), right);
    mesh.colored_vertex(rect.right_bottom(), right);
    mesh.colored_vertex(rect.left_bottom(), left);
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(0, 2, 3);
    painter.add(egui::Shape::mesh(mesh));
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
        ui.label(
            RichText::new(title.to_ascii_uppercase())
                .size(10.0)
                .strong()
                .color(DIM),
        );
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
        .inner_margin(Margin {
            left: 11,
            right: 10,
            top: 6,
            bottom: 6,
        })
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new(text).size(11.0).color(TEXT));
        })
        .response;
    ui.painter().rect_filled(
        Rect::from_min_size(resp.rect.min, vec2(2.0, resp.rect.height())),
        0.0,
        color,
    );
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
        let border = if response.hovered() {
            BORDER_HOVER
        } else {
            BORDER_GLASS
        };
        p.rect(
            rect,
            2.0,
            GLASS_WELL,
            Stroke::new(1.0f32, border),
            StrokeKind::Inside,
        );
        let mid_x = rect.center().x;
        let off_rect = Rect::from_min_max(
            pos2(rect.left() + 1.0, rect.top() + 1.0),
            pos2(mid_x, rect.bottom() - 1.0),
        );
        let on_rect = Rect::from_min_max(
            pos2(mid_x, rect.top() + 1.0),
            pos2(rect.right() - 1.0, rect.bottom() - 1.0),
        );
        if *on {
            p.rect_filled(on_rect, 1.0, ROSE);
        } else {
            p.rect_filled(off_rect, 1.0, Color32::from_rgb(34, 39, 51));
        }
        p.line_segment(
            [
                pos2(mid_x, rect.top() + 1.0),
                pos2(mid_x, rect.bottom() - 1.0),
            ],
            Stroke::new(1.0f32, BORDER_SUBTLE),
        );
        let font = FontId::monospace(10.0);
        p.text(
            off_rect.center(),
            Align2::CENTER_CENTER,
            "OFF",
            font.clone(),
            if *on { FAINT } else { TEXT },
        );
        p.text(
            on_rect.center(),
            Align2::CENTER_CENTER,
            "ON",
            font,
            if *on { INK_DARK } else { FAINT },
        );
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
        let rail = Rect::from_min_max(
            pos2(rect.left() + 5.0, rect.center().y - 1.5),
            pos2(rect.right() - 5.0, rect.center().y + 1.5),
        );
        p.rect_filled(rail, 0.0, BORDER_GLASS);
        let fill_x = rail.left() + rail.width() * t;
        if fill_x > rail.left() + 1.0 {
            p.rect_filled(
                Rect::from_min_max(rail.min, pos2(fill_x, rail.bottom())),
                0.0,
                ROSE,
            );
        }
        let thumb_w = if response.hovered() || response.dragged() {
            7.0
        } else {
            6.0
        };
        let thumb_h = if response.hovered() || response.dragged() {
            14.0
        } else {
            12.0
        };
        let thumb = Rect::from_center_size(pos2(fill_x, rect.center().y), vec2(thumb_w, thumb_h));
        p.rect(
            thumb,
            1.0,
            TEXT,
            Stroke::new(1.0f32, ROSE),
            StrokeKind::Outside,
        );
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
        let (r, resp) = ui.allocate_exact_size(
            vec2(22.0, 22.0),
            if enabled {
                Sense::click()
            } else {
                Sense::hover()
            },
        );
        let bg = if !enabled {
            GLASS_WELL
        } else if resp.hovered() {
            GLASS_PANEL_HOVER
        } else {
            GLASS_WELL
        };
        let stroke = if enabled && resp.hovered() {
            BORDER_HOVER
        } else {
            BORDER_GLASS
        };
        ui.painter()
            .rect(r, 2.0, bg, Stroke::new(1.0f32, stroke), StrokeKind::Inside);
        ui.painter().text(
            r.center(),
            Align2::CENTER_CENTER,
            glyph,
            FontId::proportional(13.5),
            if enabled { TEXT } else { FAINT },
        );
        resp.clicked() && enabled
    };

    // Right-to-left layout: emit `›`, `Value`, `‹`.
    if arrow(ui, "›") {
        delta = 1;
    }
    ui.allocate_ui_with_layout(
        vec2(96.0, 22.0),
        Layout::centered_and_justified(egui::Direction::LeftToRight),
        |ui| {
            let resp = ui.add(
                egui::Label::new(RichText::new(value_text).size(11.5).strong().color(fg)).sense(
                    if enabled {
                        Sense::click()
                    } else {
                        Sense::hover()
                    },
                ),
            );
            if resp.clicked() && enabled {
                delta = 1;
            }
        },
    );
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
    let fill = if selected {
        GLASS_PANEL_HOVER
    } else {
        GLASS_PANEL
    };
    let border = if selected {
        BORDER_HOVER
    } else {
        BORDER_SUBTLE
    };
    let resp = egui::Frame::new()
        .fill(fill)
        .stroke(Stroke::new(1.0f32, border))
        .corner_radius(2.0)
        .inner_margin(Margin {
            left: 10,
            right: 10,
            top: 6,
            bottom: 6,
        })
        .show(ui, |ui| {
            let row_w = (ui.available_width() - 2.0).max(160.0);
            ui.set_width(row_w);
            let left_max = (row_w - 176.0).max(110.0);
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.set_max_width(left_max);
                    ui.spacing_mut().item_spacing.y = 1.0;
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 5.0;
                        ui.add(
                            egui::Label::new(RichText::new(label).size(12.0).strong().color(TEXT))
                                .truncate(),
                        );
                        if modified {
                            let (dot, _) = ui.allocate_exact_size(vec2(4.0, 4.0), Sense::hover());
                            ui.painter().rect_filled(dot, 0.0, ROSE);
                        }
                        if let Some((b_text, b_bg, b_fg)) = badge {
                            pill_badge(ui, b_text, b_bg, b_fg);
                        }
                    });
                    if let Some((sub, col)) = subtitle {
                        let clean = sub.replace('→', "->");
                        ui.add(
                            egui::Label::new(RichText::new(&clean).size(10.5).color(col))
                                .truncate(),
                        )
                        .on_hover_text(clean);
                    }
                });
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    control(ui);
                });
            });
        })
        .response;
    if selected {
        ui.painter().rect_filled(
            Rect::from_min_size(resp.rect.min, vec2(2.0, resp.rect.height())),
            0.0,
            ROSE,
        );
    }
    let hovered = ui.rect_contains_pointer(resp.rect);
    if hovered {
        state.selected_key = key.to_owned();
    }
    hovered || selected
}

fn kv(ui: &mut egui::Ui, key: &str, value: impl Into<String>, color: Color32) {
    let val = value.into().replace('→', "->");
    ui.horizontal(|ui| {
        let total_w = ui.available_width().max(120.0);
        let key_resp = ui.label(RichText::new(key).size(11.0).color(DIM));
        let val_w = (total_w - key_resp.rect.width() - 12.0).max(60.0);
        ui.allocate_ui_with_layout(
            vec2(val_w, key_resp.rect.height().max(15.0)),
            Layout::right_to_left(Align::Center),
            |ui| {
                ui.add(
                    egui::Label::new(RichText::new(&val).size(11.0).monospace().color(color))
                        .truncate(),
                )
                .on_hover_text(&val);
            },
        );
    });
}

fn bar(ui: &mut egui::Ui, share: f64, color: Color32, height: f32) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::hover());
    let p = ui.painter();
    p.rect_filled(rect, 0.0, BORDER_SUBTLE);
    let w = rect.width() * share.clamp(0.0, 1.0) as f32;
    if w >= 1.0 {
        p.rect_filled(
            Rect::from_min_size(rect.min, vec2(w, rect.height())),
            0.0,
            color,
        );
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
            p.rect_filled(
                Rect::from_min_size(pos2(x, rect.top()), vec2(w, rect.height())),
                0.0,
                color,
            );
            x += w;
        }
    }
}

/// Frame-time sparkline styled in Tactical Slate Vice Amber.
fn graph(ui: &mut egui::Ui, stats: &Stats, width: f32, height: f32, framed: bool, guides: bool) {
    let (rect, _) = ui.allocate_exact_size(vec2(width.max(48.0), height), Sense::hover());
    let painter = ui.painter_at(rect);
    if framed {
        painter.rect(
            rect,
            2.0,
            GLASS_WELL,
            Stroke::new(1.0f32, BORDER_SUBTLE),
            StrokeKind::Inside,
        );
    }
    let peak = stats
        .history
        .iter()
        .map(|h| h.1)
        .fold(40.0f32, f32::max)
        .min(250.0);
    let top = [50.0f32, 100.0, 133.0, 200.0, 250.0]
        .into_iter()
        .find(|t| peak <= *t)
        .unwrap_or(250.0);
    let pad = if framed { 3.0 } else { 1.5 };
    let y =
        |ms: f32| rect.bottom() - pad - (ms / top).clamp(0.0, 1.0) * (rect.height() - 2.0 * pad);
    for (ms, text) in [(16.7f32, "60"), (33.3, "30"), (66.7, "15")] {
        if ms < top {
            let at = y(ms);
            painter.line_segment(
                [pos2(rect.left() + pad, at), pos2(rect.right() - pad, at)],
                Stroke::new(1.0f32, white_alpha(24)),
            );
            if guides && (ms / top > 0.16) {
                painter.text(
                    pos2(rect.right() - 4.0, at - 1.5),
                    Align2::RIGHT_BOTTOM,
                    text,
                    FontId::proportional(9.0),
                    FAINT,
                );
            }
        }
    }
    let x =
        |t: f32| rect.right() - pad - (stats.now - t) / GRAPH_SECONDS * (rect.width() - 2.0 * pad);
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
    for &(t, ms) in stats
        .history
        .iter()
        .filter(|(t, ms)| stats.now - t <= GRAPH_SECONDS && *ms > 72.0)
    {
        painter.circle_filled(pos2(x(t), y(ms)), 2.2, frame_color(ms));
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
        Cheat::NeverWanted(_) => {
            "Continuously clears wanted level while enabled so police never pursue you."
        }
        Cheat::RepairVehicle => "Restores the current vehicle's body, panels, and engine health.",
        Cheat::VehicleGodMode(_) => {
            "Continuously repairs your current vehicle on every tick while driving."
        }
        Cheat::FlipVehicle => "Levels an overturned vehicle upright and clears any frozen state.",
        Cheat::DeleteVehicle => "Removes your current vehicle (or the last vehicle you spawned).",
        Cheat::WarpIntoLastVehicle => {
            "Warps the player directly into the driver seat of the last spawned vehicle."
        }
        Cheat::NextWeather => "Cycles the world to the next weather type.",
        Cheat::SetWeather { .. } => {
            "Switches the world immediately to the chosen weather type (with optional lock)."
        }
        Cheat::SetHour(_) | Cheat::SetTime { .. } => {
            "Sets the in-game clock to the chosen time of day."
        }
        Cheat::FreezeTime(_) => "Pauses or resumes the in-game time-of-day clock.",
        Cheat::SpawnVehicle { .. } => {
            "Spawns any vehicle from the game's live catalog on the ground with active physics, optionally seating you inside."
        }
        Cheat::AddCash => "Grants ~$100,000 through the game's reward transaction.",
        Cheat::GodMode(_) => "Continuously refills player health while enabled.",
        Cheat::EquipClothing { .. } => {
            "Streams (if needed) and equips an outfit or individual clothing item live on your active character."
        }
        Cheat::RemoveClothing { .. } => {
            "Removes the selected outfit or clothing item from your active character."
        }
        Cheat::RefreshCatalogs => {
            "Re-scans the game's live vehicle, weather, and active character wardrobe catalogs."
        }
        Cheat::Teleport { .. } => {
            "Moves the player (or the player's vehicle) to a saved spot or typed world position."
        }
        Cheat::SetCash(_) => {
            "Sets physical wallet cash (used by ATMs and shops) to the exact amount typed."
        }
        Cheat::SetBuckMe(_) => {
            "Sets your BuckMe account balance directly to the exact amount typed."
        }
        Cheat::SpeedBoost(_) => {
            "Multiplies how far the player moves each frame, on foot and in vehicles."
        }
        Cheat::Fly(_) => {
            "Holds the player in the air and moves them with the arrow keys and Page Up / Page Down."
        }
        Cheat::ResetTestState(_) => {
            "Health full, wanted level 0, vehicle repaired and cash set: the state a test starts from."
        }
        Cheat::SetRelationship(_) => {
            "Changes Jason & Lucia's shared relationship level (Running on Empty 1/4, Not So Hot 2/4, Crazy in Love 3/4, Hot Together 4/4). The pause menu shows it the next time it is opened."
        }
        Cheat::SetCharacterProfile { .. } => {
            "Changes Jason's or Lucia's own Criminal Profile (Professional, Hardened, Violent, Psycho), as their sheet in the pause menu shows it the next time the menu is opened."
        }
        Cheat::SetPhysicalLevel { .. } => {
            "Sets the active player's Physical Level attributes (Strength, Cardio, Focus, etc.) directly through the game's attribute rank table and updates HUD meters and bonuses live."
        }
        Cheat::SetFitnessStat { .. } => {
            "Sets the active character's Fitness stats (Muscle, Cardio, Focus, Weight) directly in the game's stats manager."
        }
        Cheat::InfiniteAmmo(_) => {
            "Sets the weapon inventory's infinite ammo flag on your active character so firing never consumes ammo."
        }
        Cheat::AimAssist(_) => {
            "Forces full wide hard aim lock-on whenever aiming with a gun (LT), overriding free-aim or mission restrictions."
        }
        Cheat::OneShotMode(_) => {
            "Makes every player shot either instantly incapacitate or instantly kill any NPC (never affects the player)."
        }
    }
}

const CHEAT_HOURS: [(u8, &str); 4] = [(6, "06:00"), (12, "12:00"), (18, "18:00"), (0, "00:00")];

/// A panel of the benchmark tools (the vehicle spawner's look).
fn tools_panel(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui)) {
    egui::Frame::new()
        .fill(GLASS_PANEL)
        .stroke(Stroke::new(1.0f32, BORDER_SUBTLE))
        .corner_radius(2.0)
        .inner_margin(Margin::symmetric(10, 8))
        .show(ui, |ui| {
            ui.set_width((ui.available_width() - 2.0).max(160.0));
            ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
            add(ui);
        });
    ui.add_space(4.0);
}

/// Top-down tactical radar mini-map showing the player's live heading and
/// clickable saved benchmark spots within 2 km.
fn draw_bench_radar(
    ui: &mut egui::Ui,
    pose: Option<super::feed::PlayerPose>,
    spots: &[super::feed::BenchSpot],
    tp_ok: bool,
) {
    let size = vec2(92.0, 92.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    let p = ui.painter_at(rect);
    let c = rect.center();
    let r = rect.width() * 0.46;

    // Radar backdrop & range rings.
    p.rect_filled(rect, 4.0, Color32::from_rgba_unmultiplied(10, 14, 20, 235));
    p.rect_stroke(
        rect,
        4.0,
        Stroke::new(1.0_f32, BORDER_SUBTLE),
        egui::StrokeKind::Inside,
    );
    for frac in [0.35_f32, 0.68, 1.0] {
        p.circle_stroke(
            c,
            r * frac,
            Stroke::new(0.8_f32, Color32::from_rgba_unmultiplied(80, 140, 160, 48)),
        );
    }
    p.line_segment(
        [pos2(c.x - r, c.y), pos2(c.x + r, c.y)],
        Stroke::new(0.7_f32, Color32::from_rgba_unmultiplied(80, 140, 160, 38)),
    );
    p.line_segment(
        [pos2(c.x, c.y - r), pos2(c.x, c.y + r)],
        Stroke::new(0.7_f32, Color32::from_rgba_unmultiplied(80, 140, 160, 38)),
    );
    p.text(
        pos2(c.x, rect.top() + 7.0),
        Align2::CENTER_CENTER,
        "N",
        FontId::proportional(9.0),
        TEAL,
    );

    // Saved spots plotted relative to the player (2 km full radius).
    let mut hovered_spot: Option<(&super::feed::BenchSpot, f32)> = None;
    let pointer = ui.ctx().pointer_hover_pos();
    if let Some(pl) = pose {
        let range = 2000.0_f32;
        for s in spots {
            let dx = s.x - pl.x;
            let dy = s.y - pl.y;
            let dist = (dx * dx + dy * dy).sqrt();
            let scale = (dist / range).min(0.95);
            let angle = dy.atan2(dx);
            // World +X = East (+screen X), World +Y = North (-screen Y).
            let pt = pos2(c.x + angle.cos() * r * scale, c.y - angle.sin() * r * scale);
            let is_near = pointer.is_some_and(|mp| mp.distance(pt) <= 7.0);
            let col = if is_near { AMBER } else { ROSE };
            p.circle_filled(pt, if is_near { 4.2 } else { 3.0 }, col);
            p.circle_stroke(
                pt,
                if is_near { 6.0 } else { 4.5 },
                Stroke::new(
                    1.0_f32,
                    Color32::from_rgba_unmultiplied(col.r(), col.g(), col.b(), 110),
                ),
            );
            if is_near {
                hovered_spot = Some((s, dist));
            }
        }
        // Player heading arrow (0 deg = +Y North, 90 deg = -X West).
        let rad = pl.heading.to_radians();
        let fwd = vec2(-rad.sin(), -rad.cos());
        let right = vec2(rad.cos(), -rad.sin());
        let tip = c + fwd * 9.0;
        let bl = c - fwd * 5.0 - right * 5.5;
        let br = c - fwd * 5.0 + right * 5.5;
        let col = if pl.in_vehicle { AMBER } else { TEAL };
        p.add(egui::Shape::convex_polygon(
            vec![tip, br, c - fwd * 2.0, bl],
            col,
            Stroke::new(1.0_f32, Color32::WHITE),
        ));
    } else {
        p.circle_filled(c, 3.0, DIM);
    }

    if let Some((s, dist)) = hovered_spot {
        resp.clone()
            .on_hover_text(format!("{} ({:.0} m) - click to teleport", s.name, dist));
        if resp.clicked() && tp_ok {
            super::feed::request_cheat(super::feed::Cheat::teleport(s.x, s.y, s.z, s.heading));
        }
    } else {
        resp.on_hover_text("Live radar (2 km range). Hover/click a pink pin to teleport.");
    }
}

/// Compact row of painted status icon badges for active cheats.
fn draw_cheat_status_strip(
    ui: &mut egui::Ui,
    god: bool,
    never_wanted: bool,
    vgod: bool,
    fly: bool,
    speed: bool,
) {
    let items: [(&str, bool, Color32, u8); 5] = [
        ("GOD", god, TEAL, 0),
        ("NO COPS", never_wanted, BLUE_ACCENT, 1),
        ("VEH GOD", vgod, AMBER, 2),
        ("FLY", fly, ROSE, 3),
        ("SPEED", speed, VIOLET_ACCENT, 4),
    ];
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(5.0, 4.0);
        for (lbl, on, accent, kind) in items {
            let (rect, _) = ui.allocate_exact_size(vec2(74.0, 24.0), Sense::hover());
            let p = ui.painter_at(rect);
            let bg = if on {
                Color32::from_rgba_unmultiplied(accent.r(), accent.g(), accent.b(), 36)
            } else {
                Color32::from_rgba_unmultiplied(24, 28, 36, 180)
            };
            let stroke_col = if on { accent } else { BORDER_SUBTLE };
            let fg = if on { accent } else { DIM };
            p.rect_filled(rect, 3.0, bg);
            p.rect_stroke(
                rect,
                3.0,
                Stroke::new(1.0_f32, stroke_col),
                egui::StrokeKind::Inside,
            );
            let ic = pos2(rect.left() + 12.0, rect.center().y);
            match kind {
                0 => {
                    // Shield
                    let pts = vec![
                        pos2(ic.x, ic.y - 6.0),
                        pos2(ic.x + 5.0, ic.y - 3.5),
                        pos2(ic.x + 4.0, ic.y + 2.5),
                        pos2(ic.x, ic.y + 6.0),
                        pos2(ic.x - 4.0, ic.y + 2.5),
                        pos2(ic.x - 5.0, ic.y - 3.5),
                    ];
                    p.add(egui::Shape::closed_line(pts, Stroke::new(1.4_f32, fg)));
                }
                1 => {
                    // 5-point star outline
                    let mut pts = Vec::with_capacity(10);
                    for i in 0..10 {
                        let a =
                            -std::f32::consts::FRAC_PI_2 + (i as f32) * std::f32::consts::PI / 5.0;
                        let rad = if i % 2 == 0 { 6.0 } else { 2.6 };
                        pts.push(pos2(ic.x + a.cos() * rad, ic.y + a.sin() * rad));
                    }
                    p.add(egui::Shape::closed_line(pts, Stroke::new(1.2_f32, fg)));
                }
                2 => {
                    // Mini car silhouette
                    let body = Rect::from_center_size(pos2(ic.x, ic.y + 1.0), vec2(11.0, 4.5));
                    p.rect_filled(body, 1.5, fg);
                    p.circle_filled(pos2(ic.x - 3.2, ic.y + 4.0), 1.8, fg);
                    p.circle_filled(pos2(ic.x + 3.2, ic.y + 4.0), 1.8, fg);
                }
                3 => {
                    // Wings
                    p.line_segment(
                        [pos2(ic.x - 6.0, ic.y - 2.0), pos2(ic.x, ic.y + 2.0)],
                        Stroke::new(1.6_f32, fg),
                    );
                    p.line_segment(
                        [pos2(ic.x + 6.0, ic.y - 2.0), pos2(ic.x, ic.y + 2.0)],
                        Stroke::new(1.6_f32, fg),
                    );
                    p.line_segment(
                        [pos2(ic.x - 4.0, ic.y - 4.5), pos2(ic.x, ic.y - 1.0)],
                        Stroke::new(1.2_f32, fg),
                    );
                    p.line_segment(
                        [pos2(ic.x + 4.0, ic.y - 4.5), pos2(ic.x, ic.y - 1.0)],
                        Stroke::new(1.2_f32, fg),
                    );
                }
                _ => {
                    // Lightning bolt
                    p.line_segment(
                        [pos2(ic.x + 1.0, ic.y - 6.0), pos2(ic.x - 3.0, ic.y + 0.5)],
                        Stroke::new(1.6_f32, fg),
                    );
                    p.line_segment(
                        [pos2(ic.x - 3.0, ic.y + 0.5), pos2(ic.x + 1.5, ic.y + 0.5)],
                        Stroke::new(1.6_f32, fg),
                    );
                    p.line_segment(
                        [pos2(ic.x + 1.5, ic.y + 0.5), pos2(ic.x - 1.5, ic.y + 6.0)],
                        Stroke::new(1.6_f32, fg),
                    );
                }
            }
            p.text(
                pos2(rect.left() + 22.0, rect.center().y),
                Align2::LEFT_CENTER,
                lbl,
                FontId::proportional(9.5),
                fg,
            );
        }
    });
}

/// Visual preview card with a crisp vector vehicle silhouette for the Vehicle Spawner.
fn draw_vehicle_preview(ui: &mut egui::Ui, name: &str, class_name: &str, spawn_inside: bool) {
    let w = (ui.available_width() - 2.0).max(160.0);
    let (rect, _) = ui.allocate_exact_size(vec2(w, 54.0), Sense::hover());
    let p = ui.painter_at(rect);
    p.rect_filled(rect, 3.0, Color32::from_rgba_unmultiplied(12, 16, 24, 220));
    p.rect_stroke(
        rect,
        3.0,
        Stroke::new(1.0_f32, BORDER_SUBTLE),
        egui::StrokeKind::Inside,
    );

    let art = Rect::from_min_size(rect.min + vec2(6.0, 5.0), vec2(84.0, 44.0));
    p.rect_filled(art, 2.0, Color32::from_rgba_unmultiplied(20, 26, 38, 220));
    let cls = format!("{} {}", class_name, name).to_ascii_lowercase();
    let cx = art.center().x;
    let cy = art.center().y;
    let body_col = TEAL;
    let glass_col = Color32::from_rgba_unmultiplied(180, 235, 255, 190);
    let wheel_col = Color32::from_rgb(230, 236, 245);

    if cls.contains("heli")
        || cls.contains("chopper")
        || cls.contains("buzzard")
        || cls.contains("maverick")
    {
        // Helicopter silhouette
        p.line_segment(
            [pos2(cx - 32.0, cy - 13.0), pos2(cx + 26.0, cy - 13.0)],
            Stroke::new(2.0_f32, wheel_col),
        );
        p.line_segment(
            [pos2(cx - 3.0, cy - 13.0), pos2(cx - 3.0, cy - 6.0)],
            Stroke::new(2.0_f32, body_col),
        );
        p.rect_filled(
            Rect::from_center_size(pos2(cx - 4.0, cy), vec2(32.0, 14.0)),
            6.0,
            body_col,
        );
        p.rect_filled(
            Rect::from_center_size(pos2(cx - 12.0, cy - 1.0), vec2(12.0, 7.0)),
            3.0,
            glass_col,
        );
        p.line_segment(
            [pos2(cx + 12.0, cy - 1.0), pos2(cx + 32.0, cy - 4.0)],
            Stroke::new(3.0_f32, body_col),
        );
        p.circle_stroke(
            pos2(cx + 33.0, cy - 5.0),
            4.5,
            Stroke::new(1.4_f32, wheel_col),
        );
        p.line_segment(
            [pos2(cx - 18.0, cy + 12.0), pos2(cx + 10.0, cy + 12.0)],
            Stroke::new(1.8_f32, wheel_col),
        );
    } else if cls.contains("plane")
        || cls.contains("jet")
        || cls.contains("hydra")
        || cls.contains("lazer")
    {
        // Plane silhouette
        let fuse = vec![
            pos2(cx - 30.0, cy + 2.0),
            pos2(cx + 28.0, cy - 1.0),
            pos2(cx + 32.0, cy - 11.0),
            pos2(cx + 22.0, cy - 3.0),
            pos2(cx - 14.0, cy - 4.0),
        ];
        p.add(egui::Shape::convex_polygon(fuse, body_col, Stroke::NONE));
        let wing = vec![
            pos2(cx - 6.0, cy),
            pos2(cx + 10.0, cy + 11.0),
            pos2(cx + 16.0, cy + 10.0),
            pos2(cx + 6.0, cy),
        ];
        p.add(egui::Shape::convex_polygon(wing, glass_col, Stroke::NONE));
    } else if cls.contains("boat")
        || cls.contains("yacht")
        || cls.contains("jetmax")
        || cls.contains("dinghy")
    {
        // Boat silhouette
        let hull = vec![
            pos2(cx - 32.0, cy + 1.0),
            pos2(cx + 30.0, cy + 2.0),
            pos2(cx + 24.0, cy + 10.0),
            pos2(cx - 22.0, cy + 10.0),
        ];
        p.add(egui::Shape::convex_polygon(hull, body_col, Stroke::NONE));
        let cabin = vec![
            pos2(cx - 10.0, cy + 1.0),
            pos2(cx + 2.0, cy - 8.0),
            pos2(cx + 18.0, cy - 8.0),
            pos2(cx + 22.0, cy + 1.0),
        ];
        p.add(egui::Shape::convex_polygon(cabin, glass_col, Stroke::NONE));
        p.line_segment(
            [pos2(cx - 34.0, cy + 14.0), pos2(cx + 34.0, cy + 14.0)],
            Stroke::new(1.4_f32, BLUE_ACCENT),
        );
    } else if cls.contains("motor")
        || cls.contains("bike")
        || cls.contains("cycle")
        || cls.contains("sanchez")
        || cls.contains("bati")
    {
        // Motorcycle silhouette
        p.circle_stroke(
            pos2(cx - 20.0, cy + 8.0),
            8.5,
            Stroke::new(2.2_f32, wheel_col),
        );
        p.circle_stroke(
            pos2(cx + 20.0, cy + 8.0),
            8.5,
            Stroke::new(2.2_f32, wheel_col),
        );
        p.line_segment(
            [pos2(cx - 20.0, cy + 8.0), pos2(cx - 6.0, cy - 5.0)],
            Stroke::new(2.6_f32, body_col),
        );
        p.line_segment(
            [pos2(cx - 6.0, cy - 5.0), pos2(cx + 14.0, cy - 2.0)],
            Stroke::new(3.2_f32, body_col),
        );
        p.line_segment(
            [pos2(cx + 14.0, cy - 2.0), pos2(cx + 20.0, cy + 8.0)],
            Stroke::new(2.4_f32, body_col),
        );
        p.line_segment(
            [pos2(cx - 9.0, cy - 10.0), pos2(cx - 4.0, cy - 5.0)],
            Stroke::new(2.0_f32, glass_col),
        );
    } else if cls.contains("truck")
        || cls.contains("commercial")
        || cls.contains("industrial")
        || cls.contains("van")
        || cls.contains("utility")
    {
        // Truck / Van silhouette
        p.rect_filled(
            Rect::from_min_max(pos2(cx - 32.0, cy - 11.0), pos2(cx + 10.0, cy + 8.0)),
            2.0,
            body_col,
        );
        p.rect_filled(
            Rect::from_min_max(pos2(cx + 12.0, cy - 7.0), pos2(cx + 32.0, cy + 8.0)),
            2.0,
            body_col,
        );
        p.rect_filled(
            Rect::from_min_max(pos2(cx + 18.0, cy - 5.0), pos2(cx + 30.0, cy + 1.0)),
            1.0,
            glass_col,
        );
        p.circle_filled(pos2(cx - 20.0, cy + 10.0), 6.0, wheel_col);
        p.circle_filled(pos2(cx + 20.0, cy + 10.0), 6.0, wheel_col);
    } else if cls.contains("suv") || cls.contains("off-road") || cls.contains("offroad") {
        // SUV silhouette
        p.rect_filled(
            Rect::from_min_max(pos2(cx - 30.0, cy - 2.0), pos2(cx + 31.0, cy + 8.0)),
            3.0,
            body_col,
        );
        let roof = vec![
            pos2(cx - 22.0, cy - 2.0),
            pos2(cx - 16.0, cy - 12.0),
            pos2(cx + 14.0, cy - 12.0),
            pos2(cx + 20.0, cy - 2.0),
        ];
        p.add(egui::Shape::convex_polygon(roof, body_col, Stroke::NONE));
        let win = vec![
            pos2(cx - 17.0, cy - 3.0),
            pos2(cx - 13.0, cy - 10.0),
            pos2(cx + 12.0, cy - 10.0),
            pos2(cx + 16.0, cy - 3.0),
        ];
        p.add(egui::Shape::convex_polygon(win, glass_col, Stroke::NONE));
        p.circle_filled(pos2(cx - 19.0, cy + 10.0), 6.2, wheel_col);
        p.circle_filled(pos2(cx + 19.0, cy + 10.0), 6.2, wheel_col);
    } else {
        // Sleek sports/sedan car silhouette
        let body = vec![
            pos2(cx - 34.0, cy + 8.0),
            pos2(cx - 33.0, cy + 1.0),
            pos2(cx - 18.0, cy - 2.0),
            pos2(cx - 7.0, cy - 10.0),
            pos2(cx + 13.0, cy - 10.0),
            pos2(cx + 24.0, cy - 1.0),
            pos2(cx + 34.0, cy + 2.0),
            pos2(cx + 34.0, cy + 8.0),
        ];
        p.add(egui::Shape::convex_polygon(body, body_col, Stroke::NONE));
        let win = vec![
            pos2(cx - 13.0, cy - 2.0),
            pos2(cx - 5.0, cy - 8.5),
            pos2(cx + 11.0, cy - 8.5),
            pos2(cx + 19.0, cy - 2.0),
        ];
        p.add(egui::Shape::convex_polygon(win, glass_col, Stroke::NONE));
        p.circle_filled(pos2(cx - 20.0, cy + 10.0), 5.8, wheel_col);
        p.circle_filled(pos2(cx + 20.0, cy + 10.0), 5.8, wheel_col);
        p.circle_filled(
            pos2(cx - 20.0, cy + 10.0),
            2.5,
            Color32::from_rgb(20, 26, 36),
        );
        p.circle_filled(
            pos2(cx + 20.0, cy + 10.0),
            2.5,
            Color32::from_rgb(20, 26, 36),
        );
    }

    let tx = art.right() + 10.0;
    let max_text_w = (rect.right() - tx - 8.0).max(60.0);
    let galley_title = ui.painter().layout(
        name.to_owned(),
        FontId::proportional(12.0),
        TEXT,
        max_text_w,
    );
    p.galley(pos2(tx, rect.top() + 8.0), galley_title, TEXT);
    let sub = format!(
        "{}  ·  {}",
        if class_name.is_empty() {
            "Vehicle"
        } else {
            class_name
        },
        if spawn_inside {
            "Warp into driver seat"
        } else {
            "Spawn in front"
        }
    );
    let galley_sub = ui
        .painter()
        .layout(sub, FontId::proportional(10.0), DIM, max_text_w);
    p.galley(pos2(tx, rect.top() + 28.0), galley_sub, DIM);
}

/// Visual preview card with a garment silhouette for the Wardrobe section.
fn draw_wardrobe_preview(ui: &mut egui::Ui, name: &str, category: &str, is_outfit: bool) {
    let w = (ui.available_width() - 2.0).max(160.0);
    let (rect, _) = ui.allocate_exact_size(vec2(w, 48.0), Sense::hover());
    let p = ui.painter_at(rect);
    p.rect_filled(rect, 3.0, Color32::from_rgba_unmultiplied(12, 16, 24, 220));
    p.rect_stroke(
        rect,
        3.0,
        Stroke::new(1.0_f32, BORDER_SUBTLE),
        egui::StrokeKind::Inside,
    );

    let art = Rect::from_min_size(rect.min + vec2(6.0, 5.0), vec2(52.0, 38.0));
    p.rect_filled(art, 2.0, Color32::from_rgba_unmultiplied(24, 20, 34, 220));
    let cx = art.center().x;
    let cy = art.center().y;
    let cat = format!("{} {}", category, name).to_ascii_lowercase();
    let col = ROSE_TEXT;

    if is_outfit {
        // Full outfit silhouette
        p.circle_filled(pos2(cx, cy - 11.0), 4.2, col);
        p.rect_filled(
            Rect::from_center_size(pos2(cx, cy - 1.0), vec2(12.0, 12.0)),
            2.5,
            col,
        );
        p.line_segment(
            [pos2(cx - 3.0, cy + 5.0), pos2(cx - 4.0, cy + 15.0)],
            Stroke::new(3.2_f32, col),
        );
        p.line_segment(
            [pos2(cx + 3.0, cy + 5.0), pos2(cx + 4.0, cy + 15.0)],
            Stroke::new(3.2_f32, col),
        );
    } else if cat.contains("hat")
        || cat.contains("cap")
        || cat.contains("helm")
        || cat.contains("head")
    {
        // Cap / hat
        p.circle_filled(pos2(cx - 2.0, cy + 1.0), 10.0, col);
        p.rect_filled(
            Rect::from_min_max(pos2(cx - 14.0, cy + 1.0), pos2(cx + 16.0, cy + 6.0)),
            2.0,
            col,
        );
    } else if cat.contains("glass") || cat.contains("shade") || cat.contains("eye") {
        // Sunglasses
        p.rect_filled(
            Rect::from_center_size(pos2(cx - 8.5, cy), vec2(12.0, 8.0)),
            2.0,
            col,
        );
        p.rect_filled(
            Rect::from_center_size(pos2(cx + 8.5, cy), vec2(12.0, 8.0)),
            2.0,
            col,
        );
        p.line_segment(
            [pos2(cx - 2.5, cy - 1.0), pos2(cx + 2.5, cy - 1.0)],
            Stroke::new(2.0_f32, col),
        );
    } else if cat.contains("pant")
        || cat.contains("short")
        || cat.contains("leg")
        || cat.contains("jean")
    {
        // Pants
        p.rect_filled(
            Rect::from_min_max(pos2(cx - 8.0, cy - 13.0), pos2(cx + 8.0, cy - 6.0)),
            1.0,
            col,
        );
        p.line_segment(
            [pos2(cx - 4.5, cy - 6.0), pos2(cx - 5.5, cy + 13.0)],
            Stroke::new(5.0_f32, col),
        );
        p.line_segment(
            [pos2(cx + 4.5, cy - 6.0), pos2(cx + 5.5, cy + 13.0)],
            Stroke::new(5.0_f32, col),
        );
    } else if cat.contains("shoe")
        || cat.contains("boot")
        || cat.contains("feet")
        || cat.contains("sneak")
    {
        // Shoe profile
        p.rect_filled(
            Rect::from_min_max(pos2(cx - 12.0, cy - 6.0), pos2(cx - 1.0, cy + 6.0)),
            2.0,
            col,
        );
        p.rect_filled(
            Rect::from_min_max(pos2(cx - 12.0, cy + 1.0), pos2(cx + 14.0, cy + 9.0)),
            3.0,
            col,
        );
    } else {
        // Shirt / Jacket
        p.rect_filled(
            Rect::from_center_size(pos2(cx, cy + 1.0), vec2(16.0, 22.0)),
            2.0,
            col,
        );
        p.line_segment(
            [pos2(cx - 8.0, cy - 8.0), pos2(cx - 16.0, cy + 1.0)],
            Stroke::new(5.0_f32, col),
        );
        p.line_segment(
            [pos2(cx + 8.0, cy - 8.0), pos2(cx + 16.0, cy + 1.0)],
            Stroke::new(5.0_f32, col),
        );
    }

    let tx = art.right() + 10.0;
    let max_text_w = (rect.right() - tx - 8.0).max(60.0);
    let galley_title = ui.painter().layout(
        name.to_owned(),
        FontId::proportional(11.5),
        TEXT,
        max_text_w,
    );
    p.galley(pos2(tx, rect.top() + 7.0), galley_title, TEXT);
    let sub = if is_outfit {
        "Full outfit".to_owned()
    } else if category.is_empty() {
        "Clothing item".to_owned()
    } else {
        category.to_owned()
    };
    let galley_sub = ui
        .painter()
        .layout(sub, FontId::proportional(10.0), DIM, max_text_w);
    p.galley(pos2(tx, rect.top() + 25.0), galley_sub, DIM);
}

/// Visual sky & weather icon card for the Weather section.
fn draw_weather_preview(ui: &mut egui::Ui, weather_name: &str, locked: bool) {
    let w = (ui.available_width() - 2.0).max(160.0);
    let (rect, _) = ui.allocate_exact_size(vec2(w, 46.0), Sense::hover());
    let p = ui.painter_at(rect);
    p.rect_filled(rect, 3.0, Color32::from_rgba_unmultiplied(12, 16, 24, 220));
    p.rect_stroke(
        rect,
        3.0,
        Stroke::new(1.0_f32, BORDER_SUBTLE),
        egui::StrokeKind::Inside,
    );

    let art = Rect::from_min_size(rect.min + vec2(6.0, 5.0), vec2(60.0, 36.0));
    let wn = weather_name.to_ascii_lowercase();
    let sky_bg = if wn.contains("sun") || wn.contains("clear") {
        Color32::from_rgba_unmultiplied(45, 36, 16, 230)
    } else if wn.contains("thunder") || wn.contains("storm") {
        Color32::from_rgba_unmultiplied(24, 18, 36, 230)
    } else if wn.contains("rain") || wn.contains("drizzle") {
        Color32::from_rgba_unmultiplied(14, 26, 38, 230)
    } else {
        Color32::from_rgba_unmultiplied(22, 28, 38, 230)
    };
    p.rect_filled(art, 2.0, sky_bg);
    let cx = art.center().x;
    let cy = art.center().y;

    if wn.contains("sun") || wn.contains("clear") {
        p.circle_filled(pos2(cx, cy), 7.5, AMBER);
        for i in 0..8 {
            let a = (i as f32) * std::f32::consts::FRAC_PI_4;
            p.line_segment(
                [
                    pos2(cx + a.cos() * 10.0, cy + a.sin() * 10.0),
                    pos2(cx + a.cos() * 13.5, cy + a.sin() * 13.5),
                ],
                Stroke::new(1.5_f32, AMBER),
            );
        }
    } else if wn.contains("thunder") || wn.contains("storm") {
        p.circle_filled(pos2(cx - 7.0, cy - 3.0), 7.0, DIM);
        p.circle_filled(pos2(cx + 3.0, cy - 5.0), 8.5, DIM);
        p.circle_filled(pos2(cx + 11.0, cy - 2.0), 6.0, DIM);
        p.line_segment(
            [pos2(cx + 1.0, cy + 1.0), pos2(cx - 3.0, cy + 8.0)],
            Stroke::new(2.0_f32, AMBER),
        );
        p.line_segment(
            [pos2(cx - 3.0, cy + 8.0), pos2(cx + 2.0, cy + 8.0)],
            Stroke::new(2.0_f32, AMBER),
        );
        p.line_segment(
            [pos2(cx + 2.0, cy + 8.0), pos2(cx - 2.0, cy + 14.0)],
            Stroke::new(2.0_f32, AMBER),
        );
    } else if wn.contains("rain") || wn.contains("drizzle") || wn.contains("clearing") {
        p.circle_filled(pos2(cx - 7.0, cy - 4.0), 7.0, TEXT);
        p.circle_filled(pos2(cx + 3.0, cy - 6.0), 8.0, TEXT);
        p.circle_filled(pos2(cx + 11.0, cy - 3.0), 5.5, TEXT);
        for dx in [-8.0_f32, 0.0, 8.0] {
            p.line_segment(
                [pos2(cx + dx, cy + 4.0), pos2(cx + dx - 3.0, cy + 12.0)],
                Stroke::new(1.5_f32, BLUE_ACCENT),
            );
        }
    } else if wn.contains("fog") || wn.contains("smog") || wn.contains("mist") {
        for dy in [-6.0_f32, 0.0, 6.0] {
            p.line_segment(
                [pos2(cx - 16.0, cy + dy), pos2(cx + 16.0, cy + dy)],
                Stroke::new(2.2_f32, DIM),
            );
        }
    } else if wn.contains("snow") || wn.contains("blizzard") {
        for i in 0..3 {
            let a = (i as f32) * std::f32::consts::PI / 3.0;
            p.line_segment(
                [
                    pos2(cx - a.cos() * 10.0, cy - a.sin() * 10.0),
                    pos2(cx + a.cos() * 10.0, cy + a.sin() * 10.0),
                ],
                Stroke::new(1.6_f32, Color32::WHITE),
            );
        }
    } else {
        p.circle_filled(pos2(cx - 8.0, cy + 2.0), 7.0, TEXT);
        p.circle_filled(pos2(cx + 1.0, cy - 2.0), 9.0, TEXT);
        p.circle_filled(pos2(cx + 11.0, cy + 2.0), 6.5, TEXT);
    }

    let tx = art.right() + 10.0;
    let max_text_w = (rect.right() - tx - 8.0).max(60.0);
    let galley_title = ui.painter().layout(
        weather_name.to_owned(),
        FontId::proportional(11.5),
        TEXT,
        max_text_w,
    );
    p.galley(pos2(tx, rect.top() + 7.0), galley_title, TEXT);
    let sub = if locked {
        "Weather locked for consistent benchmarks"
    } else {
        "Dynamic weather cycle"
    };
    let galley_sub = ui.painter().layout(
        sub.to_owned(),
        FontId::proportional(10.0),
        if locked { ROSE_TEXT } else { DIM },
        max_text_w,
    );
    p.galley(
        pos2(tx, rect.top() + 24.0),
        galley_sub,
        if locked { ROSE_TEXT } else { DIM },
    );
}

/// The Cheats tab's benchmark tools: where the player is, saved spots and
/// typed coordinates to teleport to, short hops, a speed multiplier, fly
/// mode, an unattended-test preset (god mode, never wanted, vehicle god
/// mode), the cash a test starts with and a reset to that state.
fn bench_tools(
    ui: &mut egui::Ui,
    state: &mut MenuState,
    inspector: &mut InspectorInfo,
    allowed_of: &dyn Fn(super::feed::Cheat) -> Result<(), String>,
) {
    use super::feed::{self, BenchSpot, Cheat};
    section_label(ui, "Benchmark tools");
    let tp_ok = allowed_of(Cheat::teleport(0.0, 0.0, 0.0, None)).is_ok();
    let pose = feed::player_pose();
    let spots = state
        .bench_spots
        .get_or_insert_with(feed::bench_spots)
        .clone();

    // Where the player is (with live tactical radar), and saving it as a spot.
    tools_panel(ui, |ui| {
        ui.horizontal(|ui| {
            draw_bench_radar(ui, pose, &spots, tp_ok);
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing = vec2(5.0, 5.0);
                match pose {
                    Some(p) => {
                        ui.label(
                            RichText::new(format!("X {:.1}  Y {:.1}  Z {:.1}", p.x, p.y, p.z))
                                .size(11.5)
                                .strong()
                                .color(TEXT),
                        );
                        ui.label(
                            RichText::new(format!(
                                "Heading {:.0} deg{}",
                                p.heading,
                                if p.in_vehicle {
                                    " (in vehicle)"
                                } else {
                                    " (on foot)"
                                }
                            ))
                            .size(10.5)
                            .color(if p.in_vehicle {
                                AMBER
                            } else {
                                TEAL
                            }),
                        );
                    }
                    None => {
                        ui.label(
                            RichText::new("Player position")
                                .size(11.5)
                                .strong()
                                .color(TEXT),
                        );
                        ui.label(RichText::new("Not in the world yet").size(10.5).color(DIM));
                    }
                };
                ui.add(
                    egui::TextEdit::singleline(&mut state.bench_spot_name)
                        .hint_text("Spot name...")
                        .desired_width(170.0),
                );
                ui.horizontal_wrapped(|ui| {
                    if chip_button(ui, "Save spot", false, pose.is_some()).clicked()
                        && let Some(p) = pose
                    {
                        let mut all = spots.clone();
                        let name = match state.bench_spot_name.trim() {
                            "" => format!("spot_{}", all.len() + 1),
                            n => n.to_owned(),
                        };
                        all.retain(|s| s.name != name);
                        all.push(BenchSpot {
                            name: name.clone(),
                            x: p.x,
                            y: p.y,
                            z: p.z,
                            heading: Some(p.heading),
                        });
                        let text = match feed::save_bench_spots(&all) {
                            Ok(()) => format!("Saved '{name}' (scripts\\bench.ps1 uses it too)."),
                            Err(e) => format!("Could not save: {e}"),
                        };
                        feed::cheat_outcome(
                            Cheat::teleport(0.0, 0.0, 0.0, None),
                            super::feed::Outcome::Applied,
                            text,
                        );
                        state.bench_spots = Some(all);
                        state.bench_spot_name.clear();
                    }
                    if chip_button(ui, "Copy", false, pose.is_some()).clicked()
                        && let Some(p) = pose
                    {
                        ui.ctx().copy_text(format!(
                            "x = {:.2}\ny = {:.2}\nz = {:.2}\nheading = {:.1}",
                            p.x, p.y, p.z, p.heading
                        ));
                    }
                    if chip_button(ui, "Reload", false, true).clicked() {
                        state.bench_spots = Some(feed::bench_spots());
                    }
                });
            });
        });
    });

    // Saved spots.
    tools_panel(ui, |ui| {
        ui.label(
            RichText::new(format!("Saved spots ({})", spots.len()))
                .size(11.0)
                .strong()
                .color(DIM),
        );
        if spots.is_empty() {
            ui.label(
                RichText::new("None yet: stand somewhere and press Save spot.")
                    .size(11.0)
                    .color(DIM),
            );
        }
        let mut remove: Option<String> = None;
        egui::ScrollArea::vertical()
            .id_salt("bench spots")
            .max_height(150.0)
            .show(ui, |ui| {
                for s in &spots {
                    ui.horizontal(|ui| {
                        if chip_button(ui, "Go", true, tp_ok).clicked() {
                            feed::request_cheat(Cheat::teleport(s.x, s.y, s.z, s.heading));
                        }
                        ui.add(
                            egui::Label::new(
                                RichText::new(&s.name).size(11.5).strong().color(TEXT),
                            )
                            .truncate(),
                        );
                        ui.label(
                            RichText::new(format!("({:.0}, {:.0}, {:.0})", s.x, s.y, s.z))
                                .size(10.5)
                                .color(DIM),
                        );
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if chip_button(ui, "X", false, true)
                                .on_hover_text("Delete this spot")
                                .clicked()
                            {
                                remove = Some(s.name.clone());
                            }
                        });
                    });
                }
            });
        if let Some(name) = remove {
            let all: Vec<BenchSpot> = spots.iter().filter(|s| s.name != name).cloned().collect();
            let _ = feed::save_bench_spots(&all);
            state.bench_spots = Some(all);
        }
    });

    // Typed coordinates and short hops.
    tools_panel(ui, |ui| {
        ui.horizontal_wrapped(|ui| {
            for (i, hint) in ["X", "Y", "Z", "Hdg"].iter().enumerate() {
                ui.add(
                    egui::TextEdit::singleline(&mut state.bench_coords[i])
                        .hint_text(*hint)
                        .desired_width(if i == 3 { 48.0 } else { 62.0 }),
                );
            }
            let parse = |s: &str| s.trim().parse::<f32>().ok();
            let typed = (
                parse(&state.bench_coords[0]),
                parse(&state.bench_coords[1]),
                parse(&state.bench_coords[2]),
            );
            let can = tp_ok && typed.0.is_some() && typed.1.is_some();
            if chip_button(ui, "Teleport", true, can).clicked()
                && let (Some(x), Some(y)) = (typed.0, typed.1)
            {
                // Without a Z: the player's own height plus a little, to land.
                let z = typed.2.or(pose.map(|p| p.z + 2.0)).unwrap_or(100.0);
                feed::request_cheat(Cheat::teleport(x, y, z, parse(&state.bench_coords[3])));
            }
        });
        ui.horizontal_wrapped(|ui| {
            for (label, ahead, up) in [
                ("Fwd 25m", 25.0f32, 0.0f32),
                ("Fwd 100m", 100.0, 0.0),
                ("Fwd 500m", 500.0, 2.0),
                ("Up 50m", 0.0, 50.0),
            ] {
                if chip_button(ui, label, false, tp_ok && pose.is_some()).clicked()
                    && let Some(p) = pose
                {
                    let (s, c) = p.heading.to_radians().sin_cos();
                    feed::request_cheat(Cheat::teleport(
                        p.x - s * ahead,
                        p.y + c * ahead,
                        p.z + up,
                        None,
                    ));
                }
            }
        });
    });

    // Moving fast: speed multiplier and fly mode.
    let speed_on = feed::speed_boost() > 1;
    let fly_on = feed::fly_speed() > 0;
    tools_panel(ui, |ui| {
        ui.horizontal_wrapped(|ui| {
            let mut on = speed_on;
            if ui
                .add_enabled(tp_ok, |ui: &mut egui::Ui| vice_toggle(ui, &mut on))
                .changed()
            {
                feed::request_cheat(Cheat::SpeedBoost(if on { state.bench_speed } else { 1 }));
            }
            ui.label(
                RichText::new("Speed multiplier")
                    .size(11.5)
                    .color(if speed_on { TEXT } else { DIM }),
            );
            let r = ui.add(egui::Slider::new(&mut state.bench_speed, 2..=20).suffix("x"));
            if r.drag_stopped() && speed_on {
                feed::request_cheat(Cheat::SpeedBoost(state.bench_speed));
            }
        });
        ui.horizontal_wrapped(|ui| {
            let mut on = fly_on;
            if ui
                .add_enabled(tp_ok, |ui: &mut egui::Ui| vice_toggle(ui, &mut on))
                .changed()
            {
                feed::request_cheat(Cheat::Fly(if on { state.bench_fly } else { 0 }));
            }
            ui.label(
                RichText::new("Fly mode")
                    .size(11.5)
                    .color(if fly_on { TEXT } else { DIM }),
            );
            let r = ui.add(egui::Slider::new(&mut state.bench_fly, 10..=400).suffix(" m/s"));
            if r.drag_stopped() && fly_on {
                feed::request_cheat(Cheat::Fly(state.bench_fly));
            }
        });
        ui.label(
            RichText::new("Fly: Up/Down move, Left/Right turn, PgUp/PgDn altitude, Shift x4. Ctrl+] cycles spots.")
                .size(10.5)
                .color(DIM),
        );
    });

    // Unattended tests and the state a test starts from.
    let afk = feed::god_mode() && feed::never_wanted() && feed::vehicle_god_mode();
    let afk_ok =
        allowed_of(Cheat::GodMode(false)).is_ok() && allowed_of(Cheat::NeverWanted(false)).is_ok();
    let cash_ok = allowed_of(Cheat::SetCash(0)).is_ok();
    let reset_ok = allowed_of(Cheat::ResetTestState(0)).is_ok();
    let active = glass_row(
        ui,
        state,
        "cheat.bench_afk",
        "AFK test mode",
        Some(("God mode, never wanted and vehicle god mode together", DIM)),
        None,
        afk,
        |ui| {
            let mut on = afk;
            ui.add_enabled_ui(afk_ok, |ui| {
                if vice_toggle(ui, &mut on).changed() {
                    feed::request_cheat(Cheat::GodMode(on));
                    feed::request_cheat(Cheat::NeverWanted(on));
                    feed::request_cheat(Cheat::VehicleGodMode(on));
                }
            });
        },
    );
    if active {
        *inspector = InspectorInfo {
            title: "AFK Test Mode".to_owned(),
            body: "For tests left running unattended: the player's health is refilled ten times a second, the wanted level is kept at 0 and the current vehicle repaired on every tick.".to_owned(),
            reset_entry: None,
        };
    }
    tools_panel(ui, |ui| {
        let buckme_ok = allowed_of(Cheat::SetBuckMe(0)).is_ok();
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("Amount $").size(11.5).color(TEXT));
            ui.add(egui::TextEdit::singleline(&mut state.bench_cash).desired_width(96.0));
            let dollars = state
                .bench_cash
                .trim()
                .replace([',', '_'], "")
                .parse::<i64>()
                .ok()
                .filter(|d| (0..=2_000_000_000).contains(d));
            if chip_button(ui, "Set Cash", false, cash_ok && dollars.is_some())
                .on_hover_text("Sets physical Wallet Cash (pocket cash for ATMs/shops)")
                .clicked()
                && let Some(d) = dollars
            {
                feed::request_cheat(Cheat::SetCash(d));
            }
            if chip_button(ui, "Set BuckMe", true, buckme_ok && dollars.is_some())
                .on_hover_text("Sets your BuckMe digital account balance directly")
                .clicked()
                && let Some(d) = dollars
            {
                feed::request_cheat(Cheat::SetBuckMe(d));
            }
            if chip_button(ui, "Reset test state", false, reset_ok && dollars.is_some())
                .on_hover_text(
                    "Health full, wanted level 0, vehicle repaired, cash set to this amount",
                )
                .clicked()
                && let Some(d) = dollars
            {
                feed::request_cheat(Cheat::ResetTestState(d));
            }
        });
        if feed::player_cash().is_some() || feed::player_buckme().is_some() {
            let cash_s = feed::player_cash().map_or_else(|| "-".to_owned(), |c| format!("${c}"));
            let buck_s = feed::player_buckme().map_or_else(|| "-".to_owned(), |b| format!("${b}"));
            ui.label(
                RichText::new(format!("Wallet Cash: {cash_s}   ·   BuckMe: {buck_s}"))
                    .size(10.5)
                    .color(DIM),
            );
        }
    });
}

/// The relationship card (Jason & Lucia's shared level) and the Criminal
/// Profile card (each character's own), with "Apply all changes": a click
/// on a level or tier only stages it; the button sends every staged change.
/// The game's pause menu shows them the next time it is opened.
fn profile_cards(
    ui: &mut egui::Ui,
    state: &mut MenuState,
    inspector: &mut InspectorInfo,
    allowed_of: &dyn Fn(super::feed::Cheat) -> Result<(), String>,
) {
    use super::feed::{self, Cheat};
    let rel_ok = allowed_of(Cheat::SetRelationship(0)).is_ok();
    let prof_ok = allowed_of(Cheat::SetCharacterProfile { who: 0, score: 0 }).is_ok();
    let rel_live = feed::relationship();
    let profiles = feed::character_profiles();
    let tier_color = |t: u8| match t {
        0 => TEAL,
        1 => AMBER,
        2 => Color32::from_rgb(245, 148, 66),
        _ => BAD,
    };

    // Relationship.
    let rel_resp = egui::Frame::new()
        .fill(GLASS_PANEL)
        .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
        .corner_radius(2.0)
        .inner_margin(Margin::symmetric(10, 7))
        .show(ui, |ui| {
            ui.set_width((ui.available_width() - 2.0).max(160.0));
            ui.spacing_mut().item_spacing = vec2(5.0, 5.0);
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new("Relationship (Jason & Lucia)")
                        .size(12.0)
                        .strong()
                        .color(TEXT),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let (text, col) = match rel_live {
                        Some(s) => (
                            format!("now {} ({}/4)", s.label(), s.effective_tier() + 1),
                            tier_color(3 - s.effective_tier()),
                        ),
                        None => ("Live once in world".to_owned(), DIM),
                    };
                    ui.label(RichText::new(text).size(10.5).strong().color(col));
                });
            });
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = vec2(4.0, 4.0);
                for level in 0u8..=3 {
                    let picked = state
                        .staged_relationship
                        .or(rel_live.map(|s| s.effective_tier()))
                        == Some(level);
                    let label = format!("{} {}/4", feed::relationship_label(level), level + 1);
                    if chip_button(ui, &label, picked, rel_ok).clicked() {
                        state.staged_relationship = Some(level);
                    }
                }
            });
        })
        .response;
    if rel_resp.hovered() {
        *inspector = InspectorInfo {
            title: "Relationship".to_owned(),
            body: cheat_description(Cheat::SetRelationship(0)).to_owned(),
            reset_entry: None,
        };
    }
    ui.add_space(4.0);

    // Each character's Criminal Profile.
    let prof_resp =
        egui::Frame::new()
            .fill(GLASS_PANEL)
            .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
            .corner_radius(2.0)
            .inner_margin(Margin::symmetric(10, 7))
            .show(ui, |ui| {
                ui.set_width((ui.available_width() - 2.0).max(160.0));
                ui.spacing_mut().item_spacing = vec2(5.0, 5.0);
                ui.label(
                    RichText::new("Criminal profile (per character)")
                        .size(12.0)
                        .strong()
                        .color(TEXT),
                );
                for (i, name) in ["Jason", "Lucia"].iter().enumerate() {
                    let live = profiles[i];
                    let shown = state.staged_profiles[i].map(f32::from).or(live);
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = vec2(4.0, 4.0);
                        ui.label(
                            RichText::new(format!("{name:<6}"))
                                .size(11.5)
                                .strong()
                                .color(TEXT),
                        );
                        for (t, label) in feed::CRIMINAL_PROFILES.iter().enumerate() {
                            let picked = shown
                                .is_some_and(|s| usize::from(feed::criminal_profile_tier(s)) == t);
                            if chip_button(ui, label, picked, prof_ok).clicked() {
                                state.staged_profiles[i] = Some(feed::CRIMINAL_PROFILE_SCORES[t]);
                            }
                        }
                        let mut score = i32::from(state.staged_profiles[i].unwrap_or_else(|| {
                            live.map_or(0, |l| l.round().clamp(-100.0, 100.0) as i8)
                        }));
                        let r = ui.add_enabled(
                            prof_ok,
                            egui::Slider::new(&mut score, -100..=100).text("score"),
                        );
                        if r.changed() {
                            state.staged_profiles[i] = Some(score as i8);
                        }
                        let now = match live {
                            Some(l) => format!("now {} ({l:.0})", feed::criminal_profile_label(l)),
                            None => "not loaded".to_owned(),
                        };
                        ui.label(RichText::new(now).size(10.5).color(
                            live.map_or(DIM, |l| tier_color(feed::criminal_profile_tier(l))),
                        ));
                    });
                }
            })
            .response;
    if prof_resp.hovered() {
        *inspector = InspectorInfo {
            title: "Criminal Profile".to_owned(),
            body: cheat_description(Cheat::SetCharacterProfile { who: 0, score: 0 }).to_owned(),
            reset_entry: None,
        };
    }

    // Apply all staged changes.
    let mut pending: Vec<Cheat> = Vec::new();
    if let Some(level) = state.staged_relationship
        && rel_live.is_none_or(|s| s.effective_tier() != level)
    {
        pending.push(Cheat::SetRelationship(level));
    }
    for (i, staged) in state.staged_profiles.iter().enumerate() {
        if let Some(score) = *staged
            && profiles[i].is_none_or(|l| (l - f32::from(score)).abs() >= 0.5)
        {
            pending.push(Cheat::SetCharacterProfile {
                who: i as u8 + 1,
                score,
            });
        }
    }
    ui.horizontal(|ui| {
        let label = if pending.is_empty() {
            "Apply all changes".to_owned()
        } else {
            format!("Apply all changes ({})", pending.len())
        };
        if chip_button(ui, &label, !pending.is_empty(), !pending.is_empty()).clicked() {
            for cheat in pending.drain(..) {
                feed::request_cheat(cheat);
            }
            state.staged_relationship = None;
            state.staged_profiles = [None; 2];
        }
        if chip_button(
            ui,
            "Discard",
            false,
            state.staged_relationship.is_some()
                || state.staged_profiles.iter().any(Option::is_some),
        )
        .clicked()
        {
            state.staged_relationship = None;
            state.staged_profiles = [None; 2];
        }
        ui.label(
            RichText::new("Close and reopen the pause menu to see the changes.")
                .size(10.5)
                .color(DIM),
        );
    });
    ui.add_space(4.0);
}

fn cheats_tab(ui: &mut egui::Ui, state: &mut MenuState, inspector: &mut InspectorInfo) {
    use super::feed::{Cheat, Outcome};
    let cheats = super::feed::cheats();
    let Some(each) = cheats.each.as_ref() else {
        note(ui, "Verifying game functions once loaded...", AMBER);
        return;
    };
    let allowed_of = |c: Cheat| {
        each.iter()
            .find(|e| e.0 == c.kind())
            .map_or(Err("Not checked.".to_owned()), |e| e.1.clone())
    };

    let vehicles = super::feed::vehicles();
    let weather_cat = super::feed::weathers();
    let clothing_cat = super::feed::clothing();

    // Auto-request live catalogs the first time the tab is opened while empty.
    if !state.cheats_catalog_requested
        && (vehicles.is_empty()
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
    // 0. Benchmark tools
    // ------------------------------------------------------------------------
    bench_tools(ui, state, inspector, &allowed_of);

    // ------------------------------------------------------------------------
    // 1. Player & Wanted
    // ------------------------------------------------------------------------
    section_label(ui, "Player & Wanted");
    draw_cheat_status_strip(
        ui,
        super::feed::god_mode(),
        super::feed::never_wanted(),
        super::feed::vehicle_god_mode(),
        super::feed::fly_speed() > 0,
        super::feed::speed_boost() > 1,
    );
    ui.add_space(4.0);

    let god_ok = allowed_of(Cheat::GodMode(false)).is_ok();
    let mut god = super::feed::god_mode();
    let god_active = glass_row(
        ui,
        state,
        "cheat.god",
        "God mode",
        Some(("Continuously refills player health", DIM)),
        None,
        god,
        |ui| {
            ui.add_enabled_ui(god_ok, |ui| {
                if vice_toggle(ui, &mut god).changed() {
                    super::feed::request_cheat(Cheat::GodMode(god));
                }
            });
        },
    );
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
        "cheat.infinite_ammo",
        "Infinite ammo",
        Some(("Weapons never consume ammo while on", DIM)),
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

    let aim_ok = allowed_of(Cheat::AimAssist(false)).is_ok();
    let mut aim_assist = super::feed::aim_assist();
    let aim_active = glass_row(
        ui,
        state,
        "cheat.aim_assist",
        "Hard aim lock-on",
        Some(("LT auto hard-locks onto targets with guns", DIM)),
        None,
        aim_assist,
        |ui| {
            ui.add_enabled_ui(aim_ok, |ui| {
                if vice_toggle(ui, &mut aim_assist).changed() {
                    super::feed::request_cheat(Cheat::AimAssist(aim_assist));
                }
            });
        },
    );
    if aim_active {
        *inspector = InspectorInfo {
            title: "Hard Aim Lock-On".to_owned(),
            body: cheat_description(Cheat::AimAssist(false)).to_owned(),
            reset_entry: None,
        };
    }

    let oneshot_ok = allowed_of(Cheat::OneShotMode(0)).is_ok();
    let oneshot = super::feed::one_shot_mode();
    let oneshot_sub = match oneshot {
        1 => ("1-shot kill active", BAD),
        2 => ("1-shot incapacitate active", AMBER),
        _ => ("Normal weapon damage", DIM),
    };
    let oneshot_active = glass_row(
        ui,
        state,
        "cheat.one_shot",
        "One-shot mode",
        Some(oneshot_sub),
        None,
        oneshot != 0,
        |ui| {
            if chip_button(ui, "1-Shot Kill", oneshot == 1, oneshot_ok).clicked() {
                super::feed::request_cheat(Cheat::OneShotMode(if oneshot == 1 { 0 } else { 1 }));
            }
            if chip_button(ui, "1-Shot Incap", oneshot == 2, oneshot_ok).clicked() {
                super::feed::request_cheat(Cheat::OneShotMode(if oneshot == 2 { 0 } else { 2 }));
            }
            if chip_button(ui, "Off", oneshot == 0, oneshot_ok).clicked() {
                super::feed::request_cheat(Cheat::OneShotMode(0));
            }
        },
    );
    if oneshot_active {
        *inspector = InspectorInfo {
            title: "One-Shot Mode".to_owned(),
            body: cheat_description(Cheat::OneShotMode(0)).to_owned(),
            reset_entry: None,
        };
    }

    let heal_ok = allowed_of(Cheat::Heal).is_ok();
    let cash_ok = allowed_of(Cheat::AddCash).is_ok();
    let clear_ok = allowed_of(Cheat::ClearWanted).is_ok();
    let up_ok = allowed_of(Cheat::WantedUp).is_ok();
    let down_ok = allowed_of(Cheat::WantedDown).is_ok();
    let quick_active = glass_row(
        ui,
        state,
        "cheat.quick_player",
        "Quick actions",
        None,
        None,
        false,
        |ui| {
            if chip_button(ui, "+1*", false, up_ok).clicked() {
                super::feed::request_cheat(Cheat::WantedUp);
            }
            if chip_button(ui, "-1*", false, down_ok).clicked() {
                super::feed::request_cheat(Cheat::WantedDown);
            }
            if chip_button(ui, "Clear", false, clear_ok).clicked() {
                super::feed::request_cheat(Cheat::ClearWanted);
            }
            if chip_button(ui, "+$100K", false, cash_ok).clicked() {
                super::feed::request_cheat(Cheat::AddCash);
            }
            if chip_button(ui, "Heal", false, heal_ok).clicked() {
                super::feed::request_cheat(Cheat::Heal);
            }
        },
    );
    if quick_active {
        *inspector = InspectorInfo {
            title: "Quick Player Actions".to_owned(),
            body: "Instantly refill health, add $100,000, or adjust your wanted level.".to_owned(),
            reset_entry: None,
        };
    }

    // Relationship (shared) and each character's Criminal Profile: picks are
    // staged, then "Apply all changes" makes them in one go.
    profile_cards(ui, state, inspector, &allowed_of);

    let phys_ok = allowed_of(Cheat::SetPhysicalLevel { slot: 0, level: 0 }).is_ok();
    let fit_ok = allowed_of(Cheat::SetFitnessStat {
        owner: 0,
        stat: 0,
        value: 0,
    })
    .is_ok();
    let phys = super::feed::physical_state();
    let phys_resp = egui::Frame::new()
        .fill(GLASS_PANEL)
        .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
        .corner_radius(2.0)
        .inner_margin(Margin::symmetric(10, 7))
        .show(ui, |ui| {
            ui.set_width((ui.available_width() - 2.0).max(160.0));
            ui.spacing_mut().item_spacing = vec2(5.0, 5.0);
            ui.horizontal(|ui| {
                let title = if phys.character.is_empty() {
                    "Physical level & fitness".to_owned()
                } else {
                    format!("Physical level ({})", phys.character)
                };
                ui.label(RichText::new(title).size(12.0).strong().color(TEXT));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if chip_button(ui, "Max all", false, phys_ok).clicked() {
                        super::feed::request_cheat(Cheat::SetPhysicalLevel {
                            slot: u8::MAX,
                            level: u8::MAX,
                        });
                    }
                    if chip_button(ui, "Reset all", false, phys_ok).clicked() {
                        super::feed::request_cheat(Cheat::SetPhysicalLevel {
                            slot: u8::MAX,
                            level: 0,
                        });
                    }
                });
            });

            if phys.attrs.is_empty() {
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        RichText::new("Levels load once in world:")
                            .size(10.5)
                            .color(DIM),
                    );
                    for lvl in [0u8, 1, 2, 3, 4] {
                        if chip_button(ui, &format!("All Lv {lvl}"), false, phys_ok).clicked() {
                            super::feed::request_cheat(Cheat::SetPhysicalLevel {
                                slot: u8::MAX,
                                level: lvl,
                            });
                        }
                    }
                });
            } else {
                for a in &phys.attrs {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(&a.name).size(11.0).color(TEXT));
                        ui.label(
                            RichText::new(format!("Lv {}/{}", a.rank, a.max_rank))
                                .size(10.5)
                                .strong()
                                .color(if a.rank >= a.max_rank && a.max_rank > 0 {
                                    TEAL
                                } else {
                                    AMBER
                                }),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if chip_button(
                                ui,
                                "Max",
                                a.rank >= a.max_rank && a.max_rank > 0,
                                phys_ok,
                            )
                            .clicked()
                            {
                                super::feed::request_cheat(Cheat::SetPhysicalLevel {
                                    slot: a.slot,
                                    level: u8::MAX,
                                });
                            }
                            let next_lv = (a.base_rank + 1)
                                .clamp(a.min_rank, a.max_rank.max(a.min_rank))
                                as u8;
                            let prev_lv = (a.base_rank - 1)
                                .clamp(a.min_rank, a.max_rank.max(a.min_rank))
                                as u8;
                            if chip_button(ui, "+1", false, phys_ok && a.base_rank < a.max_rank)
                                .clicked()
                            {
                                super::feed::request_cheat(Cheat::SetPhysicalLevel {
                                    slot: a.slot,
                                    level: next_lv,
                                });
                            }
                            if chip_button(ui, "-1", false, phys_ok && a.base_rank > a.min_rank)
                                .clicked()
                            {
                                super::feed::request_cheat(Cheat::SetPhysicalLevel {
                                    slot: a.slot,
                                    level: prev_lv,
                                });
                            }
                            if chip_button(ui, "Min", a.base_rank <= a.min_rank, phys_ok).clicked()
                            {
                                super::feed::request_cheat(Cheat::SetPhysicalLevel {
                                    slot: a.slot,
                                    level: a.min_rank.max(0) as u8,
                                });
                            }
                        });
                    });
                }
            }

            hairline(ui);
            ui.horizontal(|ui| {
                let target_lbl = match state.fitness_target {
                    1 => "Fitness (Jason)",
                    2 => "Fitness (Lucia)",
                    _ => "Fitness (Active)",
                };
                ui.label(RichText::new(target_lbl).size(11.0).strong().color(TEXT));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if chip_button(ui, "Lucia", state.fitness_target == 2, fit_ok).clicked() {
                        state.fitness_target = 2;
                    }
                    if chip_button(ui, "Jason", state.fitness_target == 1, fit_ok).clicked() {
                        state.fitness_target = 1;
                    }
                    if chip_button(ui, "Active", state.fitness_target == 0, fit_ok).clicked() {
                        state.fitness_target = 0;
                    }
                });
            });
            let owner = state.fitness_target;
            let fit_vals = phys.fitness_for(owner);
            for stat_idx in 0u8..4 {
                let name = super::feed::fitness_stat_label(stat_idx);
                let cur = fit_vals[stat_idx as usize];
                ui.horizontal(|ui| {
                    ui.label(RichText::new(name).size(11.0).color(DIM));
                    let val_txt = cur.map_or_else(|| "--".to_owned(), |v| v.to_string());
                    ui.label(RichText::new(val_txt).size(10.5).strong().color(TEXT));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let base_val = cur.unwrap_or(0);
                        if chip_button(ui, "100", cur == Some(100), fit_ok).clicked() {
                            super::feed::request_cheat(Cheat::SetFitnessStat {
                                owner,
                                stat: stat_idx,
                                value: 100,
                            });
                        }
                        if chip_button(ui, "+10", false, fit_ok).clicked() {
                            super::feed::request_cheat(Cheat::SetFitnessStat {
                                owner,
                                stat: stat_idx,
                                value: (base_val + 10).min(100),
                            });
                        }
                        if chip_button(ui, "-10", false, fit_ok).clicked() {
                            super::feed::request_cheat(Cheat::SetFitnessStat {
                                owner,
                                stat: stat_idx,
                                value: (base_val - 10).max(0),
                            });
                        }
                        if chip_button(ui, "50", cur == Some(50), fit_ok).clicked() {
                            super::feed::request_cheat(Cheat::SetFitnessStat {
                                owner,
                                stat: stat_idx,
                                value: 50,
                            });
                        }
                        if chip_button(ui, "0", cur == Some(0), fit_ok).clicked() {
                            super::feed::request_cheat(Cheat::SetFitnessStat {
                                owner,
                                stat: stat_idx,
                                value: 0,
                            });
                        }
                    });
                });
            }
        })
        .response;
    if phys_resp.hovered() {
        *inspector = InspectorInfo {
            title: "Physical Level & Fitness".to_owned(),
            body: format!(
                "{} {}",
                cheat_description(Cheat::SetPhysicalLevel { slot: 0, level: 0 }),
                cheat_description(Cheat::SetFitnessStat {
                    owner: 0,
                    stat: 0,
                    value: 0
                }),
            ),
            reset_entry: None,
        };
    }
    ui.add_space(4.0);

    // ------------------------------------------------------------------------
    // 2. Vehicle Spawner (Live Catalog + Search + Class Filter + Spawn Inside)
    // ------------------------------------------------------------------------
    section_label(ui, &format!("Vehicle Spawner ({})", vehicles.len()));

    let spawn_ok = allowed_of(Cheat::SpawnVehicle {
        hash: 0,
        warp_in: false,
    })
    .is_ok();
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

    if (state.veh_selected_hash == 0
        || !filtered_vehicles
            .iter()
            .any(|v| v.hash == state.veh_selected_hash))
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
                let cls_text = if state.veh_class.is_empty() {
                    "All classes"
                } else {
                    state.veh_class.as_str()
                };
                egui::ComboBox::from_id_salt("cheat veh class")
                    .selected_text(RichText::new(cls_text).size(11.0).color(TEXT))
                    .width(134.0)
                    .show_ui(ui, |ui| {
                        if ui
                            .selectable_label(state.veh_class.is_empty(), "All classes")
                            .clicked()
                        {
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
                .selected_text(
                    RichText::new(&selected_veh_label)
                        .size(11.5)
                        .strong()
                        .color(TEXT),
                )
                .width(combo_w)
                .height(260.0)
                .show_ui(ui, |ui| {
                    for v in &filtered_vehicles {
                        let label = format!("{}  ·  {}", v.display_label(), v.class_name);
                        if ui
                            .selectable_label(state.veh_selected_hash == v.hash, label)
                            .clicked()
                        {
                            state.veh_selected_hash = v.hash;
                        }
                    }
                });

            // Visual silhouette preview card for the selected vehicle
            if let Some(v) = filtered_vehicles
                .iter()
                .find(|v| v.hash == state.veh_selected_hash)
            {
                draw_vehicle_preview(
                    ui,
                    &v.display_label(),
                    &v.class_name,
                    state.veh_spawn_inside,
                );
            } else {
                draw_vehicle_preview(ui, &selected_veh_label, "", state.veh_spawn_inside);
            }

            // Row 3: Spawn in Vehicle toggle + Spawn button
            ui.horizontal(|ui| {
                vice_toggle(ui, &mut state.veh_spawn_inside);
                ui.label(
                    RichText::new("Spawn in vehicle")
                        .size(11.5)
                        .color(if state.veh_spawn_inside { TEXT } else { DIM }),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let can_spawn = spawn_ok && state.veh_selected_hash != 0;
                    if chip_button(ui, "Spawn Vehicle", can_spawn, can_spawn).clicked() {
                        super::feed::request_cheat(Cheat::SpawnVehicle {
                            hash: state.veh_selected_hash,
                            warp_in: state.veh_spawn_inside,
                        });
                    }
                    if chip_button(
                        ui,
                        "Refresh",
                        false,
                        allowed_of(Cheat::RefreshCatalogs).is_ok(),
                    )
                    .on_hover_text("Refresh live catalogs")
                    .clicked()
                    {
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
    let vutil_active = glass_row(
        ui,
        state,
        "cheat.veh_utils",
        "Vehicle actions",
        None,
        None,
        false,
        |ui| {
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
        },
    );
    if vutil_active {
        *inspector = InspectorInfo {
            title: "Vehicle Actions".to_owned(),
            body: "Repair damage, flip an overturned car upright, jump back into your last spawned car, or delete it.".to_owned(),
            reset_entry: None,
        };
    }

    // ------------------------------------------------------------------------
    // 3. Wardrobe — Live Clothing & Outfit Changer
    // ------------------------------------------------------------------------
    let wardrobe_title = if clothing_cat.character_label.is_empty() {
        "Wardrobe · Live Clothing".to_owned()
    } else {
        format!(
            "Wardrobe · {} ({} outfits · {} items)",
            clothing_cat.character_label,
            clothing_cat.outfits.len(),
            clothing_cat.items.len()
        )
    };
    section_label(ui, &wardrobe_title);

    let equip_ok = allowed_of(Cheat::EquipClothing {
        hash: 0,
        is_outfit: false,
    })
    .is_ok();
    let remove_ok = allowed_of(Cheat::RemoveClothing {
        hash: 0,
        is_outfit: false,
    })
    .is_ok();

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
                if chip_button(
                    ui,
                    &format!("Outfits ({})", clothing_cat.outfits.len()),
                    !state.wardrobe_mode_items,
                    true,
                )
                .clicked()
                {
                    state.wardrobe_mode_items = false;
                }
                if chip_button(
                    ui,
                    &format!("Items ({})", clothing_cat.items.len()),
                    state.wardrobe_mode_items,
                    true,
                )
                .clicked()
                {
                    state.wardrobe_mode_items = true;
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if chip_button(
                        ui,
                        "Refresh",
                        false,
                        allowed_of(Cheat::RefreshCatalogs).is_ok(),
                    )
                    .clicked()
                    {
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
                        .hint_text(if state.wardrobe_mode_items {
                            "Search clothing..."
                        } else {
                            "Search outfits..."
                        })
                        .desired_width(search_w),
                );
                if state.wardrobe_mode_items {
                    if !state.wardrobe_category.is_empty()
                        && !clothing_cat
                            .categories
                            .iter()
                            .any(|c| c == &state.wardrobe_category)
                    {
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
                            if ui
                                .selectable_label(
                                    state.wardrobe_category.is_empty(),
                                    "All categories",
                                )
                                .clicked()
                            {
                                state.wardrobe_category.clear();
                            }
                            for cat in &clothing_cat.categories {
                                if ui
                                    .selectable_label(state.wardrobe_category == *cat, cat)
                                    .clicked()
                                {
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
                    .filter(|e| {
                        w_needle.is_empty() || e.name.to_ascii_lowercase().contains(&w_needle)
                    })
                    .collect()
            } else {
                clothing_cat
                    .items
                    .iter()
                    .filter(|e| {
                        let cat_ok = state.wardrobe_category.is_empty()
                            || e.category == state.wardrobe_category;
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
                        if ui
                            .selectable_label(*selected_hash == e.hash, label)
                            .clicked()
                        {
                            *selected_hash = e.hash;
                            if equip_ok {
                                super::feed::request_cheat(Cheat::EquipClothing {
                                    hash: e.hash,
                                    is_outfit,
                                });
                            }
                        }
                    }
                });

            // Visual garment preview card
            if let Some(e) = cur_pos.and_then(|i| list.get(i)) {
                draw_wardrobe_preview(ui, &e.name, &e.category, is_outfit);
            } else {
                draw_wardrobe_preview(ui, &sel_label, "", is_outfit);
            }

            // Live Prev / Next / Equip / Remove row
            ui.horizontal(|ui| {
                let has_items = !list.is_empty();
                if chip_button(ui, "< Prev", false, equip_ok && has_items).clicked()
                    && let Some(pos) = cur_pos
                {
                    let next_idx = if pos == 0 { list.len() - 1 } else { pos - 1 };
                    let h = list[next_idx].hash;
                    *selected_hash = h;
                    super::feed::request_cheat(Cheat::EquipClothing { hash: h, is_outfit });
                }
                if chip_button(ui, "Next >", false, equip_ok && has_items).clicked()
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
    // 4. World, Weather Dropdown & Time
    // ------------------------------------------------------------------------
    section_label(ui, "World · Weather & Time");

    let set_weather_ok = allowed_of(Cheat::SetWeather {
        index: 0,
        lock: false,
    })
    .is_ok();
    let next_weather_ok = allowed_of(Cheat::NextWeather).is_ok();
    let active_weather_name = weather_cat
        .entries
        .iter()
        .find(|w| w.index == weather_cat.current_to)
        .or_else(|| {
            weather_cat
                .entries
                .iter()
                .find(|w| w.index == weather_cat.current_from)
        })
        .map(|w| w.name.clone())
        .unwrap_or_else(|| {
            if weather_cat.entries.is_empty() {
                "Waiting for weather table...".to_owned()
            } else {
                format!("Weather #{}", weather_cat.current_to)
            }
        });

    let mut weather_lock = state.weather_lock;
    draw_weather_preview(ui, &active_weather_name, weather_cat.locked);
    ui.add_space(4.0);
    let weather_active = glass_row(
        ui,
        state,
        "cheat.weather_dd",
        "Weather",
        Some((
            if weather_cat.locked {
                "Locked"
            } else {
                "Instant change"
            },
            if weather_cat.locked { ROSE_TEXT } else { DIM },
        )),
        None,
        weather_cat.locked,
        |ui| {
            if chip_button(ui, "Next", false, next_weather_ok).clicked() {
                super::feed::request_cheat(Cheat::NextWeather);
            }
            egui::ComboBox::from_id_salt("cheat weather select")
                .selected_text(
                    RichText::new(&active_weather_name)
                        .size(11.5)
                        .strong()
                        .color(TEXT),
                )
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
            body: cheat_description(Cheat::SetWeather {
                index: 0,
                lock: false,
            })
            .to_owned(),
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
            body:
                "Locks the active weather so the game does not cycle away from your chosen preset."
                    .to_owned(),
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
    let time_active = glass_row(
        ui,
        state,
        "cheat.time",
        "Time presets",
        None,
        None,
        false,
        |ui| {
            for (hour, text) in CHEAT_HOURS.into_iter().rev() {
                if chip_button(ui, text, false, time_ok).clicked() {
                    clock_hour = hour;
                    clock_minute = 0;
                    super::feed::request_cheat(Cheat::SetHour(hour));
                }
            }
        },
    );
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
            body: "Drag to choose any hour (00:00–23:00) and press Set to jump immediately."
                .to_owned(),
            reset_entry: None,
        };
    }
}
pub(crate) fn menu(
    ctx: &egui::Context,
    stats: &Stats,
    state: &mut MenuState,
    actions: &mut Vec<Action>,
) -> bool {
    let mut open = true;
    let screen = ctx.content_rect();
    let margin = 14.0;
    let drawer_w = (screen.width() * 0.37)
        .clamp(420.0, 520.0)
        .min((screen.width() - 2.0 * margin).max(320.0));
    let drawer_h = (screen.height() - 2.0 * margin).max(300.0);
    let drawer_rect = Rect::from_min_size(
        pos2(screen.left() + margin, screen.top() + margin),
        vec2(drawer_w, drawer_h),
    );

    let shown: Vec<_> = shown_tabs().collect();
    if !shown.iter().any(|(t, _)| *t == state.tab) {
        state.tab = Tab::Settings;
    }

    // Q / E keyboard tab cycling when no text field has focus.
    if !wants_keyboard() {
        let prev = ui_key(ctx, Key::Q);
        let next = ui_key(ctx, Key::E);
        if (prev || next)
            && let Some(pos) = shown.iter().position(|(t, _)| *t == state.tab)
        {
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

    egui::Area::new(egui::Id::new("victory menu"))
        .fixed_pos(drawer_rect.min)
        .order(egui::Order::Foreground)
        .show(ctx, |ui| {
            ui.set_min_size(drawer_rect.size());
            ui.set_max_size(drawer_rect.size());

            // Tactical Slate matte obsidian drawer surface + 2px top amber rule.
            let p = ui.painter();
            p.rect(
                drawer_rect,
                2.0,
                DRAWER_BG,
                Stroke::new(1.0f32, BORDER_GLASS),
                StrokeKind::Inside,
            );
            p.rect_filled(
                Rect::from_min_size(drawer_rect.left_top(), vec2(drawer_rect.width(), 2.0)),
                0.0,
                ROSE,
            );

            let inner = drawer_rect.shrink2(vec2(14.0, 12.0));
            let mut body_ui = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(inner)
                    .layout(Layout::top_down(Align::Min)),
            );
            body_ui.spacing_mut().item_spacing = vec2(6.0, 8.0);

            // 1. Compact Header: 3px amber mark + ReVIctory brand + live FPS/VRAM readout.
            body_ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                let (mark, _) = ui.allocate_exact_size(vec2(3.0, 14.0), Sense::hover());
                ui.painter().rect_filled(mark, 0.0, ROSE);
                ui.add_space(7.0);
                ui.label(RichText::new("RE").size(14.0).strong().color(TEXT));
                ui.label(RichText::new("VI").size(14.0).strong().color(ROSE));
                ui.label(RichText::new("CTORY").size(14.0).strong().color(TEXT));
                ui.add_space(7.0);
                pill_badge(ui, "F1", GLASS_WELL, DIM);

                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 10.0;
                    if let Some((used, budget)) = stats.vram_local {
                        let pct = used as f64 * 100.0 / budget.max(1) as f64;
                        let col = share_color(pct, 90.0, 100.0);
                        ui.label(
                            RichText::new(format!("{:.1}G VRAM", gib(used)))
                                .size(10.5)
                                .monospace()
                                .color(col),
                        );
                    }
                    ui.label(
                        RichText::new(format!("{:.1} ms", stats.frame_ms))
                            .size(10.5)
                            .monospace()
                            .color(DIM),
                    );
                    let (fps, _) = shown_rate(stats);
                    ui.label(
                        RichText::new(format!("{fps:.0} FPS"))
                            .size(11.5)
                            .strong()
                            .monospace()
                            .color(fps_color(fps)),
                    );
                });
            });

            // 2. Flat Architectural Tab Bar with 2px amber bottom underline.
            let tab_bar_resp = body_ui
                .horizontal(|ui| {
                    let n = shown.len().max(1) as f32;
                    let gap = 2.0;
                    let tab_w = ((inner.width() - gap * (n - 1.0)) / n).max(46.0);
                    ui.spacing_mut().item_spacing.x = gap;
                    for (tab, name) in &shown {
                        let selected = state.tab == *tab;
                        let label = name.to_ascii_uppercase();
                        let (r, resp) = ui.allocate_exact_size(vec2(tab_w, 26.0), Sense::click());
                        if resp.clicked() {
                            state.tab = *tab;
                        }
                        let p = ui.painter();
                        if selected {
                            p.rect_filled(r, 0.0, GLASS_PANEL);
                            p.rect_filled(
                                Rect::from_min_max(pos2(r.left(), r.bottom() - 2.0), r.max),
                                0.0,
                                ROSE,
                            );
                        } else if resp.hovered() {
                            p.rect_filled(r, 0.0, GLASS_PANEL_HOVER);
                        }
                        p.text(
                            r.center(),
                            Align2::CENTER_CENTER,
                            label,
                            FontId::monospace(10.5),
                            if selected {
                                TEXT
                            } else if resp.hovered() {
                                SUBTEXT
                            } else {
                                DIM
                            },
                        );
                    }
                })
                .response;
            body_ui.painter().line_segment(
                [
                    pos2(inner.left(), tab_bar_resp.rect.bottom()),
                    pos2(inner.right(), tab_bar_resp.rect.bottom()),
                ],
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
                .min_scrolled_height(scroll_h)
                .max_height(scroll_h)
                .show(&mut body_ui, |ui| {
                    ui.set_width((inner.width() - 10.0).max(160.0));
                    ui.spacing_mut().item_spacing = vec2(6.0, 5.0);
                    match state.tab {
                        Tab::Settings => settings_tab(ui, &mut inspector),
                        Tab::Cheats => cheats_tab(ui, state, &mut inspector),
                        Tab::Online => online::tab(ui, &mut state.online),
                    }
                    ui.add_space(6.0);
                });
            state.content_height = scrolled.content_size.y;

            if !inspector.title.is_empty() {
                state.last_inspector = inspector;
            }

            // 4. Compact Contextual Inspector Card.
            let info = &state.last_inspector;
            let insp_resp = egui::Frame::new()
                .fill(GLASS_WELL)
                .stroke(Stroke::new(1.0f32, BORDER_SUBTLE))
                .corner_radius(2.0)
                .inner_margin(Margin {
                    left: 11,
                    right: 10,
                    top: 6,
                    bottom: 6,
                })
                .show(&mut body_ui, |ui| {
                    ui.set_width((inner.width() - 22.0).max(160.0));
                    ui.set_min_height(inspector_h - 16.0);
                    if info.title.is_empty() {
                        ui.label(
                            RichText::new("Hover any setting for details · Q / E switch tabs")
                                .size(10.5)
                                .color(FAINT),
                        );
                    } else {
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new(info.title.to_ascii_uppercase())
                                    .size(10.0)
                                    .strong()
                                    .monospace()
                                    .color(ROSE_TEXT),
                            );
                        });
                        ui.label(RichText::new(&info.body).size(11.0).color(DIM));
                    }
                })
                .response;
            if !info.title.is_empty() {
                body_ui.painter().rect_filled(
                    Rect::from_min_size(insp_resp.rect.min, vec2(2.0, insp_resp.rect.height())),
                    0.0,
                    ROSE,
                );
            }

            // 5. Minimal Footer Bar.
            rose_rule(&mut body_ui);
            body_ui.horizontal(|ui| {
                ui.label(
                    RichText::new("F1/ESC close")
                        .size(10.0)
                        .monospace()
                        .color(DIM),
                );
                ui.add_space(8.0);
                // Leave the game through its own shutdown, as its own menu does.
                if chip_button(ui, "Quit game", false, true).clicked() {
                    actions.push(Action::Quit);
                }
                if chip_button(ui, "Restart game", false, true).clicked() {
                    actions.push(Action::Restart);
                }
            });
        });
    let _ = &mut open;
    open
}

fn ui_key(ctx: &egui::Context, key: Key) -> bool {
    ctx.input(|i| i.key_pressed(key))
}

// ============================================================================
// Settings tab: larp's options (its F10 menu's), in the drawer's look
// ============================================================================

/// larp's settings, grouped as its file groups them: each a row with its
/// choices; a change goes through larp's own menu path
/// (`larp_hle::settings::rv_sync`): saved to its `settings.ini` and applied
/// as from F10.
fn settings_tab(ui: &mut egui::Ui, inspector: &mut InspectorInfo) {
    let settings = super::feed::larp_settings();
    if settings.is_empty() {
        note(ui, "larp's settings show here once the game has started.", DIM);
        return;
    }
    for (page, title) in [("picture", "PICTURE & UPSCALING"), ("untested", "MORE (UNTESTED)")] {
        let rows: Vec<_> = settings.iter().filter(|s| s.page == page).collect();
        if rows.is_empty() {
            continue;
        }
        section_label(ui, title);
        for s in rows {
            let response = ui
                .horizontal(|ui| {
                    ui.set_min_height(26.0);
                    ui.label(RichText::new(&s.label).size(12.0).color(TEXT));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let shown = s.fixed.as_ref().map_or_else(
                            || s.choices.get(s.current).cloned().unwrap_or_default(),
                            |v| format!("{v} (fixed)"),
                        );
                        ui.add_enabled_ui(s.fixed.is_none(), |ui| {
                            egui::ComboBox::from_id_salt(("larp setting", s.key))
                                .selected_text(RichText::new(shown).size(11.5).monospace().color(ROSE_TEXT))
                                .width(190.0)
                                .show_ui(ui, |ui| {
                                    for (i, choice) in s.choices.iter().enumerate() {
                                        if ui.selectable_label(i == s.current, choice).clicked() && i != s.current {
                                            super::feed::request_larp_setting(s.key, i);
                                        }
                                    }
                                });
                        });
                    });
                })
                .response;
            if response.hovered() || response.contains_pointer() {
                *inspector = InspectorInfo {
                    title: s.label.clone(),
                    body: format!("{} ({})", s.about, s.when),
                    reset_entry: None,
                };
            }
            hairline(ui);
        }
    }
}

#[cfg(test)]
mod tests {
    /// larp's Chinese labels have glyphs in the overlay's fonts (a Windows CJK font).
    #[test]
    fn chinese_has_glyphs() {
        let ctx = egui::Context::default();
        super::apply_style(&ctx);
        let _ = ctx.run(egui::RawInput::default(), |_| {});
        let font = egui::FontId::proportional(12.5);
        assert!(ctx.fonts_mut(|f| f.has_glyphs(&font, "Frame generation")));
        assert!(ctx.fonts_mut(|f| f.has_glyphs(&font, "帧生成 超分辨率 设置")));
        assert!(ctx.fonts_mut(|f| f.has_glyphs(&egui::FontId::monospace(11.5), "画面帧率上限")));
    }
}
