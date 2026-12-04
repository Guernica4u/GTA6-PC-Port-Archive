//! Switches that can change while the title runs: each starts from its
//! `VICTORY_*` variable (read on first use, as before) and is then an
//! atomic the code reads where it acts, which the overlay's menu sets
//! ([`entries`]; each change logs "menu: NAME = VALUE"). The other switches
//! are read once at the start and the menu only shows them.

use std::sync::atomic::{AtomicU8, AtomicU64, Ordering::Relaxed};

/// An on/off switch.
pub(crate) struct LiveBool {
    pub(crate) name: &'static str,
    init: fn() -> bool,
    /// 0: not read yet; 1: off; 2: on.
    state: AtomicU8,
    /// 0: not read yet; 1: off; 2: on.
    start: AtomicU8,
}

impl LiveBool {
    pub(crate) const fn new(name: &'static str, init: fn() -> bool) -> LiveBool {
        LiveBool { name, init, state: AtomicU8::new(0), start: AtomicU8::new(0) }
    }

    fn begin(&self) -> u8 {
        let at_start = 1 + u8::from((self.init)());
        let _ = self.start.compare_exchange(0, at_start, Relaxed, Relaxed);
        let _ = self.state.compare_exchange(0, at_start, Relaxed, Relaxed);
        self.state.load(Relaxed)
    }

    #[inline]
    pub(crate) fn get(&self) -> bool {
        match self.state.load(Relaxed) {
            0 => self.begin() == 2,
            s => s == 2,
        }
    }

    /// What the run started with.
    pub(crate) fn start(&self) -> bool {
        self.get();
        self.start.load(Relaxed) == 2
    }

    /// Sets it without a line (a hotkey that says its own).
    pub(crate) fn store(&self, on: bool) {
        self.get();
        self.state.store(1 + u8::from(on), Relaxed);
    }

    /// Sets it from the menu.
    pub(crate) fn set(&self, on: bool) {
        if self.get() != on {
            self.store(on);
            tracing::info!("menu: {} = {}", self.name, u8::from(on));
        }
    }
}

/// A number.
pub(crate) struct LiveF32 {
    pub(crate) name: &'static str,
    init: fn() -> f32,
    /// The f32's bits; above `u32::MAX`: not read yet.
    bits: AtomicU64,
    start: AtomicU64,
}

const UNREAD: u64 = u64::MAX;

impl LiveF32 {
    pub(crate) const fn new(name: &'static str, init: fn() -> f32) -> LiveF32 {
        LiveF32 { name, init, bits: AtomicU64::new(UNREAD), start: AtomicU64::new(UNREAD) }
    }

    fn begin(&self) -> u64 {
        let at_start = u64::from((self.init)().to_bits());
        let _ = self.start.compare_exchange(UNREAD, at_start, Relaxed, Relaxed);
        let _ = self.bits.compare_exchange(UNREAD, at_start, Relaxed, Relaxed);
        self.bits.load(Relaxed)
    }

    #[inline]
    pub(crate) fn get(&self) -> f32 {
        let bits = match self.bits.load(Relaxed) {
            UNREAD => self.begin(),
            bits => bits,
        };
        f32::from_bits(bits as u32)
    }

    pub(crate) fn start(&self) -> f32 {
        self.get();
        f32::from_bits(self.start.load(Relaxed) as u32)
    }

    pub(crate) fn store(&self, v: f32) {
        self.get();
        self.bits.store(u64::from(v.to_bits()), Relaxed);
    }

    pub(crate) fn set(&self, v: f32) {
        if self.get() != v {
            self.store(v);
            tracing::info!("menu: {} = {}", self.name, v);
        }
    }
}

fn env_f32(name: &str) -> Option<f32> {
    std::env::var(name).ok()?.trim().parse::<f32>().ok().filter(|v| v.is_finite())
}

/// The stand-in's level for the indirect light (`crate::ambient`): the
/// estimate's share or the constant, whichever `VICTORY_AMBIENT` set.
pub(crate) static AMBIENT_LEVEL: LiveF32 = LiveF32::new("VICTORY_AMBIENT", ambient_at_start);

#[cfg(windows)]
fn ambient_at_start() -> f32 {
    crate::ambient::level_at_start()
}

#[cfg(not(windows))]
fn ambient_at_start() -> f32 {
    0.0
}

/// The stand-in reads the camera's near plane and vertical field of view from
/// each view's constants (`crate::ambient`, `VICTORY_AMBIENT_CAMERA`; on, `0`
/// or `off`: the fixed 0.1 m and 0.45 as before).
pub(crate) static AMBIENT_CAMERA: LiveBool = LiveBool::new("VICTORY_AMBIENT_CAMERA", || {
    std::env::var("VICTORY_AMBIENT_CAMERA").map_or(true, |v| !matches!(v.trim(), "0" | "off"))
});

/// The creases' shade is on.
pub(crate) static AMBIENT_SHADED: LiveBool = LiveBool::new("VICTORY_AMBIENT_SHADE on", || true);
/// The creases' shade: strength and radius in metres (`VICTORY_AMBIENT_SHADE`).
pub(crate) static AMBIENT_STRENGTH: LiveF32 = LiveF32::new("VICTORY_AMBIENT_SHADE strength", || shade_set()[0]);
pub(crate) static AMBIENT_RADIUS: LiveF32 = LiveF32::new("VICTORY_AMBIENT_SHADE radius", || shade_set()[1]);
/// The most the air scatters indoors, as a multiple of the light around
/// (`VICTORY_AMBIENT_AIR`, default 2.5 indoors; `0` or `off`: what the title has).
pub(crate) static AMBIENT_AIR: LiveF32 = LiveF32::new("VICTORY_AMBIENT_AIR", air_at_start);

#[cfg(windows)]
fn air_at_start() -> f32 {
    crate::ambient::air_at_start()
}

#[cfg(not(windows))]
fn air_at_start() -> f32 {
    0.0
}
/// The most the alpha light froxels hold indoors (glass, smoke, particles and
/// haze), as a multiple of the light around (`VICTORY_AMBIENT_ALPHA`, default 2;
/// `0` or `off`: what the title has).
pub(crate) static AMBIENT_ALPHA: LiveF32 = LiveF32::new("VICTORY_AMBIENT_ALPHA", alpha_at_start);

#[cfg(windows)]
fn alpha_at_start() -> f32 {
    crate::ambient::alpha_at_start()
}

#[cfg(not(windows))]
fn alpha_at_start() -> f32 {
    0.0
}
/// How fast the slow mean of the light around follows (time constant in ms;
/// 0: 0.04 of the way a frame) and the factor of a change taken at once
/// (`VICTORY_AMBIENT_SETTLE=<ms>,<jump>`).
pub(crate) static AMBIENT_SETTLE_MS: LiveF32 = LiveF32::new("VICTORY_AMBIENT_SETTLE ms", || settle_set()[0]);
pub(crate) static AMBIENT_JUMP: LiveF32 = LiveF32::new("VICTORY_AMBIENT_SETTLE jump", || settle_set()[1]);

/// The reflections' stand-in (`crate::ambient`, `VICTORY_REFLECT_STANDIN`):
/// the estimate's share (0: the title's reflections), the most a pixel
/// reflects as a multiple of it (`VICTORY_REFLECT_STANDIN_MOST`, 2) and the
/// least (`VICTORY_REFLECT_STANDIN_LEAST`, 0).
pub(crate) static REFLECT_LEVEL: LiveF32 = LiveF32::new("VICTORY_REFLECT_STANDIN", reflect_at_start);
/// The glass reflections' stand-in (`crate::ambient`, `VICTORY_REFLECT_GLASS`,
/// on by default at 1; `0` or `off`: off; shares limit/floor/sky-lit test with
/// opaque).
pub(crate) static REFLECT_GLASS: LiveF32 = LiveF32::new("VICTORY_REFLECT_GLASS", glass_reflect_at_start);
/// The water reflections' stand-in (`crate::ambient`, `VICTORY_REFLECT_WATER`,
/// on by default at 1; `0` or `off`: off; shares limit/floor/sky-lit test with
/// opaque).
pub(crate) static REFLECT_WATER: LiveF32 = LiveF32::new("VICTORY_REFLECT_WATER", water_reflect_at_start);
/// Post-`CS_RayMiss` reflection bound (`crate::ambient`, `VICTORY_REFLECT_RAYMISS`,
/// on by default at 1; `0` or `off`: off; bounds missed rays at half-res before
/// spatial/temporal denoising using the ray's own packed direction).
pub(crate) static REFLECT_RAYMISS: LiveF32 = LiveF32::new("VICTORY_REFLECT_RAYMISS", raymiss_reflect_at_start);
/// Secondary views' ambient stand-in (`crate::ambient`, `VICTORY_AMBIENT_SECONDARY`,
/// on by default at 1; `0` or `off`: off; pause menu, wardrobe, and mirrors via
/// `CS_ApplyProbeIrradiance`).
pub(crate) static AMBIENT_SECONDARY: LiveF32 = LiveF32::new("VICTORY_AMBIENT_SECONDARY", secondary_at_start);
/// Off-screen local light gathering (`crate::ambient`, `VICTORY_AMBIENT_LIGHTS`,
/// on by default at 1; `0` or `off`: off; injects nearby behind-camera lamps and
/// signs from the title's uploaded light list into the ambient estimate).
pub(crate) static AMBIENT_LIGHTS: LiveF32 = LiveF32::new("VICTORY_AMBIENT_LIGHTS", lights_at_start);
/// Depth-buffer ray march for laser sights (`crate::ambient`, `VICTORY_LASER_DEPTH`,
/// on by default; `0` or `off`: off).
pub(crate) static LASER_DEPTH: LiveBool = LiveBool::new("VICTORY_LASER_DEPTH", || {
    std::env::var("VICTORY_LASER_DEPTH").map_or(true, |v| !matches!(v.trim(), "0" | "off"))
});
/// Depth-buffer collision stand-in for GPU particles (`crate::ambient`,
/// `VICTORY_PARTICLE_DEPTH`, on by default; `0` or `off`: off).
pub(crate) static PARTICLE_DEPTH: LiveBool = LiveBool::new("VICTORY_PARTICLE_DEPTH", || {
    std::env::var("VICTORY_PARTICLE_DEPTH").map_or(true, |v| !matches!(v.trim(), "0" | "off"))
});
pub(crate) static REFLECT_MOST: LiveF32 = LiveF32::new("VICTORY_REFLECT_STANDIN_MOST", || {
    env_f32("VICTORY_REFLECT_STANDIN_MOST").filter(|v| *v >= 0.0).unwrap_or(2.0)
});
pub(crate) static REFLECT_LEAST: LiveF32 = LiveF32::new("VICTORY_REFLECT_STANDIN_LEAST", || {
    env_f32("VICTORY_REFLECT_STANDIN_LEAST").filter(|v| *v >= 0.0).unwrap_or(0.0)
});
/// The reflections' stand-in counts a view as out of doors (where the
/// title's reflections stay) only where the title's own diffuse light is
/// the sky's, a fair part of what its sky probe gives (`crate::ambient`,
/// `VICTORY_REFLECT_SKYLIT`; on, `0` or `off`: by sky in the view or the
/// title's light against the screen's alone, as before).
pub(crate) static REFLECT_SKYLIT: LiveBool = LiveBool::new("VICTORY_REFLECT_SKYLIT", || {
    std::env::var("VICTORY_REFLECT_SKYLIT").map_or(true, |v| !matches!(v.trim(), "0" | "off"))
});
/// Reflections and alpha froxels evaluate the outdoors/sky-lit gate per place
/// from the smoothed local title diffuse light (`crate::ambient`,
/// `VICTORY_AMBIENT_LOCAL_GATE`; on, `0` or `off`: whole-view median as before).
pub(crate) static AMBIENT_LOCAL_GATE: LiveBool = LiveBool::new("VICTORY_AMBIENT_LOCAL_GATE", || {
    std::env::var("VICTORY_AMBIENT_LOCAL_GATE").map_or(true, |v| !matches!(v.trim(), "0" | "off"))
});

#[cfg(windows)]
fn reflect_at_start() -> f32 {
    crate::ambient::reflect_at_start()
}

#[cfg(not(windows))]
fn reflect_at_start() -> f32 {
    0.0
}

#[cfg(windows)]
fn glass_reflect_at_start() -> f32 {
    crate::ambient::glass_reflect_at_start()
}

#[cfg(not(windows))]
fn glass_reflect_at_start() -> f32 {
    0.0
}

#[cfg(windows)]
fn water_reflect_at_start() -> f32 {
    crate::ambient::water_reflect_at_start()
}

#[cfg(not(windows))]
fn water_reflect_at_start() -> f32 {
    0.0
}

#[cfg(windows)]
fn raymiss_reflect_at_start() -> f32 {
    crate::ambient::raymiss_reflect_at_start()
}

#[cfg(not(windows))]
fn raymiss_reflect_at_start() -> f32 {
    0.0
}

#[cfg(windows)]
fn secondary_at_start() -> f32 {
    crate::ambient::secondary_at_start()
}

#[cfg(not(windows))]
fn secondary_at_start() -> f32 {
    0.0
}

#[cfg(windows)]
fn lights_at_start() -> f32 {
    crate::ambient::lights_at_start()
}

#[cfg(not(windows))]
fn lights_at_start() -> f32 {
    0.0
}

fn shade_set() -> [f32; 2] {
    // With real camera distances (near 0.05 m in play instead of the old fixed
    // 0.1 m), 0.3 m in real metres matches the reach 0.6 m had before.
    let default_radius = if AMBIENT_CAMERA.start() { 0.3 } else { 0.6 };
    let mut shade = [1.0, default_radius];
    let set = std::env::var("VICTORY_AMBIENT_SHADE").unwrap_or_default();
    for (to, v) in shade.iter_mut().zip(set.split(',')) {
        if let Ok(v) = v.trim().parse() {
            *to = v;
        }
    }
    shade
}

fn settle_set() -> [f32; 2] {
    let set = std::env::var("VICTORY_AMBIENT_SETTLE").unwrap_or_else(|_| "250,3".to_owned());
    let mut parts = set.split(',').map(|p| p.trim().parse::<f32>().ok());
    let ms = parts.next().flatten().filter(|v| v.is_finite() && *v > 0.0).unwrap_or(0.0);
    let jump = parts.next().flatten().filter(|v| v.is_finite() && *v >= 0.0).unwrap_or(3.0);
    [ms, jump]
}

/// Our frame clock's interval in place of the title's (`crate::frame`,
/// `VICTORY_FRAME_INTERVAL_MS`): whether it is used, and the milliseconds.
pub(crate) static FRAME_INTERVAL_SET: LiveBool =
    LiveBool::new("VICTORY_FRAME_INTERVAL_MS set", || crate::frame::asked().is_some());
pub(crate) static FRAME_INTERVAL_MS: LiveF32 = LiveF32::new("VICTORY_FRAME_INTERVAL_MS", || {
    crate::frame::asked().map_or(33.333, |d| d.as_secs_f32() * 1000.0)
});
/// The waiting for host pipelines allowed per title frame
/// (`crate::pipeline` make, `VICTORY_PIPELINE_WAIT_MS`).
pub(crate) static PIPELINE_WAIT_MS: LiveF32 = LiveF32::new("VICTORY_PIPELINE_WAIT_MS", || {
    let millis = std::env::var("VICTORY_PIPELINE_WAIT_MS").ok().and_then(|v| v.trim().parse::<u64>().ok()).unwrap_or(500);
    tracing::info!(millis, "host pipeline wait budget per frame");
    millis as f32
});
/// A view of the title's CPU occlusion image that would be null while its
/// texture waits shows a far depth instead (`crate::descriptor::host`
/// `neutral_for`; `VICTORY_OCCLUSION_FAR`, on unless 0; from VIda: most of the
/// scene gone for a frame).
pub(crate) static OCCLUSION_FAR: LiveBool =
    LiveBool::new("VICTORY_OCCLUSION_FAR", || std::env::var_os("VICTORY_OCCLUSION_FAR").is_none_or(|v| v != "0"));
/// Tables with unordered access views are copied when the draw or dispatch
/// is recorded, not read from the title's slots when the card runs it
/// (`crate::draw` `State::tables`; `VICTORY_SNAPSHOT_UAV_TABLES`, on unless 0;
/// from VIda: trees vanishing for a frame).
pub(crate) static SNAPSHOT_UAV_TABLES: LiveBool =
    LiveBool::new("VICTORY_SNAPSHOT_UAV_TABLES", || std::env::var_os("VICTORY_SNAPSHOT_UAV_TABLES").is_none_or(|v| v != "0"));
/// Texture refreshes (`crate::texture`): not waiting for the runtime's
/// remapping, and hot textures.
pub(crate) static TEXTURE_NO_WAIT: LiveBool =
    LiveBool::new("VICTORY_TEXTURE_NO_WAIT", || std::env::var_os("VICTORY_TEXTURE_NO_WAIT").is_some_and(|v| v == "1"));
pub(crate) static TEXTURE_HOT: LiveBool =
    LiveBool::new("VICTORY_TEXTURE_HOT", || std::env::var_os("VICTORY_TEXTURE_HOT").is_none_or(|v| v != "0"));
/// The overlay's size (`VICTORY_OVERLAY_SCALE` if set; else saved `overlay_scale`; default 1.0).
pub(crate) static OVERLAY_SCALE: LiveF32 = LiveF32::new("VICTORY_OVERLAY_SCALE", || {
    env_f32("VICTORY_OVERLAY_SCALE")
        .or_else(|| crate::overlay::saved("overlay_scale")?.parse::<f32>().ok().filter(|v| v.is_finite()))
        .filter(|v| (0.5..=3.0).contains(v))
        .unwrap_or(1.0)
});

pub(crate) fn overlay_scale_changed() {
    crate::overlay::save("overlay_scale", &format!("{:.2}", OVERLAY_SCALE.get()));
}

/// F3 HUD background/scrim opacity (`VICTORY_HUD_OPACITY` or saved `hud_opacity`, default 0.85).
pub(crate) static HUD_OPACITY: LiveF32 = LiveF32::new("VICTORY_HUD_OPACITY", || {
    env_f32("VICTORY_HUD_OPACITY")
        .or_else(|| crate::overlay::saved("hud_opacity")?.parse::<f32>().ok().filter(|v| v.is_finite()))
        .filter(|v| (0.35..=1.0).contains(v))
        .unwrap_or(0.85)
});

pub(crate) fn hud_opacity_changed() {
    crate::overlay::save("hud_opacity", &format!("{:.2}", HUD_OPACITY.get()));
}

/// F3 HUD: show live frame-time sparkline graph (default on).
pub(crate) static HUD_SHOW_GRAPH: LiveBool =
    LiveBool::new("VICTORY_HUD_GRAPH", || postfx_env_or_saved("VICTORY_HUD_GRAPH", "hud_graph"));

fn hud_graph_changed() {
    crate::overlay::save("hud_graph", if HUD_SHOW_GRAPH.get() { "1" } else { "0" });
}

/// F3 HUD: show CPU load and system RAM usage (default on).
pub(crate) static HUD_SHOW_CPU_RAM: LiveBool =
    LiveBool::new("VICTORY_HUD_CPU_RAM", || postfx_env_or_saved("VICTORY_HUD_CPU_RAM", "hud_cpu_ram"));

fn hud_cpu_ram_changed() {
    crate::overlay::save("hud_cpu_ram", if HUD_SHOW_CPU_RAM.get() { "1" } else { "0" });
}

/// F3 HUD: show translator developer metrics (Submit ms and Late lists; default off).
pub(crate) static HUD_SHOW_DEV: LiveBool = LiveBool::new("VICTORY_HUD_DEV", || match std::env::var_os("VICTORY_HUD_DEV") {
    Some(v) => v != "0",
    None => crate::overlay::saved("hud_dev").is_some_and(|v| v == "1"),
});

fn hud_dev_changed() {
    crate::overlay::save("hud_dev", if HUD_SHOW_DEV.get() { "1" } else { "0" });
}

/// The menu's opt-in Developer Mode tab (`VICTORY_DEV_MODE` if set; else saved
/// `dev_mode`; off by default). Keeps deep translator, pipeline, lighting
/// stand-in internals, and diagnostic tools out of the player menu unless needed.
pub(crate) static DEV_MODE: LiveBool = LiveBool::new("VICTORY_DEV_MODE", || match std::env::var_os("VICTORY_DEV_MODE") {
    Some(v) => v != "0",
    None => crate::overlay::saved("dev_mode").is_some_and(|v| v == "1"),
});

fn dev_mode_changed() {
    crate::overlay::save("dev_mode", if DEV_MODE.get() { "1" } else { "0" });
}

/// F3 HUD layout style (saved in `overlay.txt` as `hud_style`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub(crate) enum HudStyle {
    /// Default: frameless shadow-backed floating text with thin colored accent ticks.
    Frameless = 0,
    /// Single-row horizontal glass bar along the top or bottom edge.
    Ticker = 1,
    /// Compact frosted Vice Glass vertical card with mini utilization bars.
    Card = 2,
    /// Ultra-compact single-line floating FPS & VRAM pill.
    Pill = 3,
}

impl HudStyle {
    pub(crate) const ALL: [HudStyle; 4] = [HudStyle::Frameless, HudStyle::Ticker, HudStyle::Card, HudStyle::Pill];

    pub(crate) fn key(self) -> &'static str {
        match self {
            HudStyle::Frameless => "frameless",
            HudStyle::Ticker => "ticker",
            HudStyle::Card => "card",
            HudStyle::Pill => "pill",
        }
    }

    pub(crate) fn label_id(self) -> &'static str {
        match self {
            HudStyle::Frameless => "runtime.frameless",
            HudStyle::Ticker => "runtime.compact_bar",
            HudStyle::Card => "runtime.telemetry_card",
            HudStyle::Pill => "runtime.compact_badge",
        }
    }

    fn from_key(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "frameless" => Some(HudStyle::Frameless),
            "ticker" | "bar" => Some(HudStyle::Ticker),
            "card" => Some(HudStyle::Card),
            "pill" | "minimal" => Some(HudStyle::Pill),
            _ => None,
        }
    }

    fn from_u8(v: u8) -> Self {
        match v {
            1 => HudStyle::Ticker,
            2 => HudStyle::Card,
            3 => HudStyle::Pill,
            _ => HudStyle::Frameless,
        }
    }
}

/// F3 HUD anchor corner (saved in `overlay.txt` as `hud_corner`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub(crate) enum HudCorner {
    TopLeft = 0,
    TopRight = 1,
    BottomLeft = 2,
    BottomRight = 3,
}

impl HudCorner {
    pub(crate) const ALL: [HudCorner; 4] =
        [HudCorner::TopLeft, HudCorner::TopRight, HudCorner::BottomLeft, HudCorner::BottomRight];

    pub(crate) fn key(self) -> &'static str {
        match self {
            HudCorner::TopLeft => "tl",
            HudCorner::TopRight => "tr",
            HudCorner::BottomLeft => "bl",
            HudCorner::BottomRight => "br",
        }
    }

    pub(crate) fn label_id(self) -> &'static str {
        match self {
            HudCorner::TopLeft => "runtime.top_left",
            HudCorner::TopRight => "runtime.top_right",
            HudCorner::BottomLeft => "runtime.bottom_left",
            HudCorner::BottomRight => "runtime.bottom_right",
        }
    }

    fn from_key(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "tl" | "top-left" | "topleft" => Some(HudCorner::TopLeft),
            "tr" | "top-right" | "topright" => Some(HudCorner::TopRight),
            "bl" | "bottom-left" | "bottomleft" => Some(HudCorner::BottomLeft),
            "br" | "bottom-right" | "bottomright" => Some(HudCorner::BottomRight),
            _ => None,
        }
    }

    fn from_u8(v: u8) -> Self {
        match v {
            1 => HudCorner::TopRight,
            2 => HudCorner::BottomLeft,
            3 => HudCorner::BottomRight,
            _ => HudCorner::TopLeft,
        }
    }
}

const HUD_UNINIT: u8 = u8::MAX;
static HUD_STYLE_STATE: AtomicU8 = AtomicU8::new(HUD_UNINIT);
static HUD_CORNER_STATE: AtomicU8 = AtomicU8::new(HUD_UNINIT);

pub(crate) fn hud_style() -> HudStyle {
    let cur = HUD_STYLE_STATE.load(Relaxed);
    if cur != HUD_UNINIT {
        return HudStyle::from_u8(cur);
    }
    let init = std::env::var("VICTORY_HUD_STYLE")
        .ok()
        .and_then(|v| HudStyle::from_key(&v))
        .or_else(|| crate::overlay::saved("hud_style").and_then(|v| HudStyle::from_key(&v)))
        .unwrap_or(HudStyle::Frameless);
    let _ = HUD_STYLE_STATE.compare_exchange(HUD_UNINIT, init as u8, Relaxed, Relaxed);
    HudStyle::from_u8(HUD_STYLE_STATE.load(Relaxed))
}

pub(crate) fn set_hud_style(style: HudStyle) {
    if hud_style() != style {
        HUD_STYLE_STATE.store(style as u8, Relaxed);
        crate::overlay::save("hud_style", style.key());
        tracing::info!("menu: hud_style = {}", style.key());
    }
}

pub(crate) fn hud_corner() -> HudCorner {
    let cur = HUD_CORNER_STATE.load(Relaxed);
    if cur != HUD_UNINIT {
        return HudCorner::from_u8(cur);
    }
    let init = std::env::var("VICTORY_HUD_CORNER")
        .ok()
        .and_then(|v| HudCorner::from_key(&v))
        .or_else(|| crate::overlay::saved("hud_corner").and_then(|v| HudCorner::from_key(&v)))
        .unwrap_or(HudCorner::TopLeft);
    let _ = HUD_CORNER_STATE.compare_exchange(HUD_UNINIT, init as u8, Relaxed, Relaxed);
    HudCorner::from_u8(HUD_CORNER_STATE.load(Relaxed))
}

pub(crate) fn set_hud_corner(corner: HudCorner) {
    if hud_corner() != corner {
        HUD_CORNER_STATE.store(corner as u8, Relaxed);
        crate::overlay::save("hud_corner", corner.key());
        tracing::info!("menu: hud_corner = {}", corner.key());
    }
}

/// The startup card (`VICTORY_STARTUP_CARD` if set; else what the menu
/// saved last; off by default: the user found it in the way). Saved when
/// changed in the menu.
pub(crate) static STARTUP_CARD: LiveBool = LiveBool::new("VICTORY_STARTUP_CARD", || {
    match std::env::var_os("VICTORY_STARTUP_CARD") {
        Some(v) => v != "0",
        None => crate::overlay::saved("startup_card").is_some_and(|v| v == "1"),
    }
});

fn startup_card_changed() {
    crate::overlay::save("startup_card", if STARTUP_CARD.get() { "1" } else { "0" });
}

/// FSR frame generation (`crate::framegen`): `VICTORY_FSR_FRAMEGEN` if set;
/// else what the menu saved last; off by default. It switches live once the
/// swap chain is FFX's (made at the start when asked for and the DLL is
/// there); otherwise a change applies at the next start. Saved when changed
/// in the menu.
pub(crate) static FRAMEGEN: LiveBool = LiveBool::new("VICTORY_FSR_FRAMEGEN", crate::framegen::asked);

fn framegen_changed() {
    crate::overlay::save("fsr_framegen", if FRAMEGEN.get() { "1" } else { "0" });
}

/// The menu's Cheats tab (`VICTORY_CHEATS` if set; else what the menu saved
/// last; off by default). Saved when changed in the menu.
pub(crate) static CHEATS: LiveBool = LiveBool::new("VICTORY_CHEATS", || match std::env::var_os("VICTORY_CHEATS") {
    Some(v) => v != "0",
    None => crate::overlay::saved("cheats").is_some_and(|v| v == "1"),
});

fn cheats_changed() {
    crate::overlay::save("cheats", if CHEATS.get() { "1" } else { "0" });
}

fn postfx_env_or_saved(env_name: &str, saved_key: &str) -> bool {
    match std::env::var(env_name) {
        Ok(v) => !matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "off" | "false"),
        Err(_) => crate::overlay::saved(saved_key).is_none_or(|v| v != "0"),
    }
}

/// Screen-edge vignette (`VICTORY_VIGNETTE` if set; else what the menu saved
/// last; on by default). Switched live via `victory_loader::postfx`.
pub(crate) static VIGNETTE: LiveBool =
    LiveBool::new("VICTORY_VIGNETTE", || postfx_env_or_saved("VICTORY_VIGNETTE", "vignette"));

/// Depth of field (`VICTORY_DOF` if set; else what the menu saved last; on by
/// default). Switched live via `victory_loader::postfx`.
pub(crate) static DOF: LiveBool = LiveBool::new("VICTORY_DOF", || postfx_env_or_saved("VICTORY_DOF", "dof"));

fn vignette_changed() {
    let on = VIGNETTE.get();
    crate::overlay::save("vignette", if on { "1" } else { "0" });
    crate::overlay::feed::notify_postfx(on, DOF.get());
}

fn dof_changed() {
    let on = DOF.get();
    crate::overlay::save("dof", if on { "1" } else { "0" });
    crate::overlay::feed::notify_postfx(VIGNETTE.get(), on);
}

/// What kind of value an entry has.
pub(crate) enum Kind {
    Bool(&'static LiveBool),
    /// With its range, the decimals shown and its unit ("ms", "×", "m"; ""
    /// for none).
    Number { value: &'static LiveF32, min: f32, max: f32, decimals: usize, unit: &'static str },
}

/// A switch the menu can change.
pub(crate) struct Entry {
    pub(crate) group: &'static str,
    /// What the menu calls it.
    pub(crate) label_id: &'static str,
    /// One or two sentences, shown when the pointer rests on it.
    pub(crate) description_id: &'static str,
    pub(crate) kind: Kind,
    /// Run after a change (makes it take effect where a read alone does not).
    pub(crate) apply: Option<fn()>,
}

impl Entry {
    pub(crate) fn name(&self) -> &'static str {
        match self.kind {
            Kind::Bool(b) => b.name,
            Kind::Number { value, .. } => value.name,
        }
    }

    /// Back to what the run started with.
    pub(crate) fn reset(&self) {
        match self.kind {
            Kind::Bool(b) => b.set(b.start()),
            Kind::Number { value, .. } => value.set(value.start()),
        }
        if let Some(apply) = self.apply {
            apply();
        }
    }

    /// Whether it differs from what the run started with.
    pub(crate) fn changed(&self) -> bool {
        match self.kind {
            Kind::Bool(b) => b.get() != b.start(),
            Kind::Number { value, .. } => value.get() != value.start(),
        }
    }
}

fn frame_interval_changed() {
    crate::frame::interval_changed();
}

const fn number(value: &'static LiveF32, min: f32, max: f32, decimals: usize, unit: &'static str) -> Kind {
    Kind::Number { value, min, max, decimals, unit }
}

/// The switches the menu can change, in the order shown.
pub(crate) fn entries() -> &'static [Entry] {
    static ENTRIES: [Entry; 39] = [
        Entry {
            group: "Lighting",
            label_id: "settings.ambient_level.label",
            description_id: "settings.ambient_level.help",
            kind: number(&AMBIENT_LEVEL, 0.0, 3.0, 2, "×"),
            apply: None,
        },
        Entry {
            group: "Lighting",
            label_id: "settings.ambient_camera.label",
            description_id: "settings.ambient_camera.help",
            kind: Kind::Bool(&AMBIENT_CAMERA),
            apply: None,
        },
        Entry {
            group: "Lighting",
            label_id: "settings.ambient_shaded.label",
            description_id: "settings.ambient_shaded.help",
            kind: Kind::Bool(&AMBIENT_SHADED),
            apply: None,
        },
        Entry {
            group: "Lighting",
            label_id: "settings.ambient_strength.label",
            description_id: "settings.ambient_strength.help",
            kind: number(&AMBIENT_STRENGTH, 0.0, 3.0, 2, "×"),
            apply: None,
        },
        Entry {
            group: "Lighting",
            label_id: "settings.ambient_radius.label",
            description_id: "settings.ambient_radius.help",
            kind: number(&AMBIENT_RADIUS, 0.05, 3.0, 2, "m"),
            apply: None,
        },
        Entry {
            group: "Lighting",
            label_id: "settings.ambient_air.label",
            description_id: "settings.ambient_air.help",
            kind: number(&AMBIENT_AIR, 0.0, 8.0, 2, "×"),
            apply: None,
        },
        Entry {
            group: "Lighting",
            label_id: "settings.ambient_alpha.label",
            description_id: "settings.ambient_alpha.help",
            kind: number(&AMBIENT_ALPHA, 0.0, 8.0, 2, "×"),
            apply: None,
        },
        Entry {
            group: "Lighting",
            label_id: "settings.ambient_settle_ms.label",
            description_id: "settings.ambient_settle_ms.help",
            kind: number(&AMBIENT_SETTLE_MS, 0.0, 5000.0, 0, "ms"),
            apply: None,
        },
        Entry {
            group: "Lighting",
            label_id: "settings.ambient_jump.label",
            description_id: "settings.ambient_jump.help",
            kind: number(&AMBIENT_JUMP, 0.0, 20.0, 1, "×"),
            apply: None,
        },
        Entry {
            group: "Lighting",
            label_id: "settings.reflect_level.label",
            description_id: "settings.reflect_level.help",
            kind: number(&REFLECT_LEVEL, 0.0, 3.0, 2, "×"),
            apply: None,
        },
        Entry {
            group: "Lighting",
            label_id: "settings.reflect_glass.label",
            description_id: "settings.reflect_glass.help",
            kind: number(&REFLECT_GLASS, 0.0, 3.0, 2, "×"),
            apply: None,
        },
        Entry {
            group: "Lighting",
            label_id: "common.reflect_water.label",
            description_id: "settings.reflect_water.help",
            kind: number(&REFLECT_WATER, 0.0, 3.0, 2, "×"),
            apply: None,
        },
        Entry {
            group: "Lighting",
            label_id: "settings.reflect_raymiss.label",
            description_id: "settings.reflect_raymiss.help",
            kind: number(&REFLECT_RAYMISS, 0.0, 3.0, 2, "×"),
            apply: None,
        },
        Entry {
            group: "Lighting",
            label_id: "settings.ambient_lights.label",
            description_id: "settings.ambient_lights.help",
            kind: number(&AMBIENT_LIGHTS, 0.0, 3.0, 2, "×"),
            apply: None,
        },
        Entry {
            group: "Lighting",
            label_id: "settings.ambient_secondary.label",
            description_id: "settings.ambient_secondary.help",
            kind: number(&AMBIENT_SECONDARY, 0.0, 3.0, 2, "×"),
            apply: None,
        },
        Entry {
            group: "Lighting",
            label_id: "settings.laser_depth.label",
            description_id: "settings.laser_depth.help",
            kind: Kind::Bool(&LASER_DEPTH),
            apply: None,
        },
        Entry {
            group: "Lighting",
            label_id: "settings.particle_depth.label",
            description_id: "settings.particle_depth.help",
            kind: Kind::Bool(&PARTICLE_DEPTH),
            apply: None,
        },
        Entry {
            group: "Lighting",
            label_id: "settings.reflect_most.label",
            description_id: "settings.reflect_most.help",
            kind: number(&REFLECT_MOST, 0.0, 10.0, 2, "×"),
            apply: None,
        },
        Entry {
            group: "Lighting",
            label_id: "settings.reflect_least.label",
            description_id: "settings.reflect_least.help",
            kind: number(&REFLECT_LEAST, 0.0, 2.0, 2, "×"),
            apply: None,
        },
        Entry {
            group: "Lighting",
            label_id: "settings.reflect_skylit.label",
            description_id: "settings.reflect_skylit.help",
            kind: Kind::Bool(&REFLECT_SKYLIT),
            apply: None,
        },
        Entry {
            group: "Lighting",
            label_id: "settings.ambient_local_gate.label",
            description_id: "settings.ambient_local_gate.help",
            kind: Kind::Bool(&AMBIENT_LOCAL_GATE),
            apply: None,
        },
        Entry {
            group: "Frame pacing",
            label_id: "settings.frame_interval_set.label",
            description_id: "settings.frame_interval_set.help",
            kind: Kind::Bool(&FRAME_INTERVAL_SET),
            apply: Some(frame_interval_changed),
        },
        Entry {
            group: "Frame pacing",
            label_id: "settings.frame_interval_ms.label",
            description_id: "settings.frame_interval_ms.help",
            kind: number(&FRAME_INTERVAL_MS, 0.0, 100.0, 2, "ms"),
            apply: Some(frame_interval_changed),
        },
        Entry {
            group: "Pipelines",
            label_id: "settings.pipeline_wait_ms.label",
            description_id: "settings.pipeline_wait_ms.help",
            kind: number(&PIPELINE_WAIT_MS, 0.0, 10000.0, 0, "ms"),
            apply: None,
        },
        Entry {
            group: "Pipelines",
            label_id: "settings.occlusion_far.label",
            description_id: "settings.occlusion_far.help",
            kind: Kind::Bool(&OCCLUSION_FAR),
            apply: None,
        },
        Entry {
            group: "Pipelines",
            label_id: "settings.snapshot_uav_tables.label",
            description_id: "settings.snapshot_uav_tables.help",
            kind: Kind::Bool(&SNAPSHOT_UAV_TABLES),
            apply: None,
        },
        Entry {
            group: "Textures",
            label_id: "settings.texture_no_wait.label",
            description_id: "settings.texture_no_wait.help",
            kind: Kind::Bool(&TEXTURE_NO_WAIT),
            apply: None,
        },
        Entry {
            group: "Textures",
            label_id: "settings.texture_hot.label",
            description_id: "settings.texture_hot.help",
            kind: Kind::Bool(&TEXTURE_HOT),
            apply: None,
        },
        Entry {
            group: "Overlay",
            label_id: "settings.overlay_scale.label",
            description_id: "settings.overlay_scale.help",
            kind: number(&OVERLAY_SCALE, 0.5, 2.5, 2, "×"),
            apply: Some(overlay_scale_changed),
        },
        Entry {
            group: "Overlay",
            label_id: "settings.hud_opacity.label",
            description_id: "settings.hud_opacity.help",
            kind: number(&HUD_OPACITY, 0.35, 1.0, 2, ""),
            apply: Some(hud_opacity_changed),
        },
        Entry {
            group: "Overlay",
            label_id: "settings.hud_show_graph.label",
            description_id: "settings.hud_show_graph.help",
            kind: Kind::Bool(&HUD_SHOW_GRAPH),
            apply: Some(hud_graph_changed),
        },
        Entry {
            group: "Overlay",
            label_id: "settings.hud_show_cpu_ram.label",
            description_id: "settings.hud_show_cpu_ram.help",
            kind: Kind::Bool(&HUD_SHOW_CPU_RAM),
            apply: Some(hud_cpu_ram_changed),
        },
        Entry {
            group: "Overlay",
            label_id: "settings.hud_show_dev.label",
            description_id: "settings.hud_show_dev.help",
            kind: Kind::Bool(&HUD_SHOW_DEV),
            apply: Some(hud_dev_changed),
        },
        Entry {
            group: "Overlay",
            label_id: "settings.startup_card.label",
            description_id: "settings.startup_card.help",
            kind: Kind::Bool(&STARTUP_CARD),
            apply: Some(startup_card_changed),
        },
        Entry {
            group: "Overlay",
            label_id: "settings.cheats.label",
            description_id: "settings.cheats.help",
            kind: Kind::Bool(&CHEATS),
            apply: Some(cheats_changed),
        },
        Entry {
            group: "Overlay",
            label_id: "settings.dev_mode.label",
            description_id: "settings.dev_mode.help",
            kind: Kind::Bool(&DEV_MODE),
            apply: Some(dev_mode_changed),
        },
        Entry {
            group: "Frame generation",
            label_id: "common.framegen.label",
            description_id: "settings.framegen.help",
            kind: Kind::Bool(&FRAMEGEN),
            apply: Some(framegen_changed),
        },
        Entry {
            group: "Post-processing",
            label_id: "settings.vignette.label",
            description_id: "settings.vignette.help",
            kind: Kind::Bool(&VIGNETTE),
            apply: Some(vignette_changed),
        },
        Entry {
            group: "Post-processing",
            label_id: "settings.dof.label",
            description_id: "settings.dof.help",
            kind: Kind::Bool(&DOF),
            apply: Some(dof_changed),
        },
    ];
    &ENTRIES
}

/// The `VICTORY_*` variables of the environment, which the menu shows as
/// they were at the start (the ones read once).
pub(crate) fn environment() -> &'static [(String, String)] {
    static ENV: std::sync::OnceLock<Vec<(String, String)>> = std::sync::OnceLock::new();
    ENV.get_or_init(|| {
        let mut all: Vec<(String, String)> = std::env::vars_os()
            .filter_map(|(k, v)| Some((k.into_string().ok()?, v.to_string_lossy().into_owned())))
            .filter(|(k, _)| k.starts_with("VICTORY_"))
            .collect();
        all.sort();
        all
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_switch_starts_from_its_variable_and_changes() {
        static B: LiveBool = LiveBool::new("TEST_B", || true);
        static F: LiveF32 = LiveF32::new("TEST_F", || 1.5);
        assert!(B.get());
        B.set(false);
        assert!(!B.get());
        assert!(B.start());
        assert_eq!(F.get(), 1.5);
        F.set(0.25);
        assert_eq!((F.get(), F.start()), (0.25, 1.5));
        F.set(F.start());
        assert_eq!(F.get(), 1.5);
    }

    #[test]
    fn entries_have_names() {
        for e in entries() {
            assert!(e.name().starts_with("VICTORY_"), "{}", e.name());
            assert!(!e.description_id.is_empty());
        }
    }
}
