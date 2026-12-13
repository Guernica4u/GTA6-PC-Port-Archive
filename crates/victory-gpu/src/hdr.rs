//! HDR10 presentation (`VICTORY_HDR10`).
//!
//! How a frame gets to an HDR monitor:
//!
//! 1. The title asks for HDR mode (`XDisplayTryEnableHdrMode`, `victory-hle`'s
//!    `display` module). With `VICTORY_HDR10` on and the monitor the game is
//!    shown on (the primary one, where its window opens) in Windows HDR mode,
//!    it is told yes, with that monitor's luminance ([`display_info`]), and
//!    renders HDR10: PQ / BT.2020 in a 10-bit plane.
//! 2. Every `PresentX` names the colour space of each plane it presents. The
//!    latest is kept ([`note_planes`]), so the presenter follows what the
//!    title actually shows, its own in-game HDR switch included; without it
//!    a 10-bit picture is taken as PQ when the title was told HDR mode.
//! 3. Each present ([`Output::update`]) gives the swap chain the colour space
//!    the picture needs on the monitor it is on *now*: HDR10
//!    (`DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020`, with HDR10 metadata from
//!    the monitor) for a PQ picture on a monitor in HDR mode, SDR otherwise.
//!    The monitor is looked at again every second and whenever the window
//!    moves to another one, so turning Windows HDR off or on while playing
//!    (Win+Alt+B) or moving the window to another monitor is followed. A PQ
//!    picture on a monitor that is not in HDR mode is tone-mapped to SDR by
//!    the composer ([`crate::compose`]) instead of shown washed out.
//!
//! With `VICTORY_HDR10` unset or `0` nothing here runs: no colour space is
//! ever set and an SDR run is presented exactly as before.
//!
//! Ported from gamingwithhomie/larp `dfb445b` (`crates/larp-gpu/src/hdr.rs`,
//! originally Darner `host/hdr.rs`) (GPL-3.0-or-later); output tracking, the
//! title's plane colour spaces, metadata and SDR tone mapping are this fork's.

use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HWND, POINT};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709, DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020,
    DXGI_COLOR_SPACE_TYPE, DXGI_FORMAT, DXGI_FORMAT_R10G10B10A2_UNORM,
};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, DXGI_HDR_METADATA_HDR10, DXGI_HDR_METADATA_TYPE_HDR10,
    DXGI_HDR_METADATA_TYPE_NONE, DXGI_OUTPUT_DESC1, IDXGIFactory1, IDXGIOutput6, IDXGISwapChain3,
    IDXGISwapChain4,
};
use windows::Win32::Graphics::Gdi::{
    HMONITOR, MONITOR_DEFAULTTONEAREST, MONITOR_DEFAULTTOPRIMARY, MonitorFromPoint,
    MonitorFromWindow,
};
use windows::core::Interface;

/// Whether the swap chain is currently presenting in HDR10 (PQ / BT.2020).
static HDR_ACTIVE: AtomicBool = AtomicBool::new(false);
/// Whether the presented PQ picture is tone-mapped to SDR (the monitor is not
/// in HDR mode).
static TONEMAP_ACTIVE: AtomicBool = AtomicBool::new(false);
/// Last monitor HDR state observed by [`Output::look`] or [`probe_after_present`]:
/// `0 = unprobed`, `1 = SDR`, `2 = HDR`.
static PROBED_MONITOR_HDR: AtomicU8 = AtomicU8::new(0);
static LAST_PROBE: Mutex<Option<Instant>> = Mutex::new(None);

#[inline]
fn record_probed_monitor_hdr(hdr: bool, at: Instant) {
    PROBED_MONITOR_HDR.store(if hdr { 2 } else { 1 }, Ordering::Release);
    if let Ok(mut last) = LAST_PROBE.try_lock() {
        *last = Some(at);
    }
}

/// Refreshes the monitor's Windows HDR state off `victory-submit`'s critical
/// path right after a deferred `Present` finishes, throttled to once every
/// `10s` (`1s` while HDR is active).
pub(crate) fn probe_after_present(swap_chain: &IDXGISwapChain3) {
    if !hdr_requested() {
        return;
    }
    let state = PROBED_MONITOR_HDR.load(Ordering::Acquire);
    let interval = if state == 2 { RECHECK } else { Duration::from_secs(10) };
    {
        let Ok(mut last) = LAST_PROBE.try_lock() else {
            return;
        };
        if last.is_some_and(|t| t.elapsed() < interval) {
            return;
        }
        *last = Some(Instant::now());
    }
    let _stall = crate::StallProbe::begin("hdr_probe", 0, 0);
    // SAFETY: live swap chain serialized by `present_stage` around `Present`.
    let desc = unsafe {
        swap_chain
            .GetContainingOutput()
            .ok()
            .and_then(|o| o.cast::<IDXGIOutput6>().ok())
            .and_then(|o| o.GetDesc1().ok())
    };
    if let Some(d) = desc {
        let hdr = d.ColorSpace == DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020;
        PROBED_MONITOR_HDR.store(if hdr { 2 } else { 1 }, Ordering::Release);
    }
}

/// What `VICTORY_HDR10` asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HdrMode {
    /// No HDR: presentation is SDR, exactly as without this module (default).
    Off,
    /// HDR10 when the Windows display is in HDR mode; SDR otherwise.
    On,
    /// The same as [`HdrMode::On`]: the display is always queried, and SDR
    /// whenever Windows is not in HDR mode. Accepted so a launcher can say
    /// `auto` for "only if the display is HDR".
    Auto,
}

/// Parses a `VICTORY_HDR10` value: `0` / `off` / `false` / an empty value
/// turn it off, `auto` asks for the display to be checked, and anything else
/// that is set (`1`, `on`, `true`, a typo) turns it on, as the other
/// `VICTORY_*` switches do. Pure, for the test.
fn parse_hdr10(text: &str) -> HdrMode {
    match text.trim().to_ascii_lowercase().as_str() {
        "" | "0" | "off" | "false" | "no" => HdrMode::Off,
        "auto" => HdrMode::Auto,
        _ => HdrMode::On,
    }
}

/// What `VICTORY_HDR10` asked for, read once. Unset: off.
pub fn hdr_mode() -> HdrMode {
    static MODE: OnceLock<HdrMode> = OnceLock::new();
    *MODE.get_or_init(|| std::env::var("VICTORY_HDR10").map_or(HdrMode::Off, |v| parse_hdr10(&v)))
}

/// Whether HDR10 presentation was opted in at all (before the display is
/// checked).
pub fn hdr_requested() -> bool {
    hdr_mode() != HdrMode::Off
}

/// Whether the swap chain is currently presenting in HDR10 (PQ / BT.2020).
pub fn hdr_active() -> bool {
    HDR_ACTIVE.load(Ordering::Relaxed)
}

/// Whether the title's PQ picture is being tone-mapped to SDR because the
/// monitor the game is on is not in HDR mode (any more).
pub fn tonemap_active() -> bool {
    TONEMAP_ACTIVE.load(Ordering::Relaxed)
}

/// The paper white's default: BT.2408's reference white for graphics in HDR.
pub const DEFAULT_PAPER_WHITE: f32 = 203.0;

/// Parses `VICTORY_HDR_PAPER_WHITE` (nits, 80..=500): where the interface's
/// SDR white sits on the HDR output. Pure, for the test.
pub(crate) fn parse_paper_white(text: &str) -> Option<f32> {
    text.trim()
        .parse::<f32>()
        .ok()
        .filter(|v| v.is_finite())
        .map(|v| v.clamp(80.0, 500.0))
}

/// SDR white in nits on an HDR10 output (`VICTORY_HDR_PAPER_WHITE`, 80..=500,
/// default [`DEFAULT_PAPER_WHITE`]; live in the F1 menu's HDR rows): where
/// the overlay, an SDR interface plane and a tone-mapped picture's white go.
pub fn paper_white() -> f32 {
    crate::live::HDR_PAPER_WHITE.get().clamp(80.0, 500.0)
}

/// Parses `VICTORY_HDR_MAX_NITS` (peak nits override, 200..=10_000): the
/// display's own peak is used when it is not given. Pure, for the test.
fn parse_max_nits(text: &str) -> Option<f32> {
    text.trim()
        .parse::<f32>()
        .ok()
        .filter(|v| v.is_finite())
        .map(|v| v.clamp(200.0, 10_000.0))
}

/// `VICTORY_HDR_MAX_NITS`, read once.
fn max_nits_override() -> Option<f32> {
    static NITS: OnceLock<Option<f32>> = OnceLock::new();
    *NITS.get_or_init(|| {
        std::env::var("VICTORY_HDR_MAX_NITS")
            .ok()
            .and_then(|s| parse_max_nits(&s))
    })
}

/// A monitor's HDR luminance `[min, max, max_full_frame]` in nits, with
/// values a monitor left out or got wrong replaced and the peak override
/// (`VICTORY_HDR_MAX_NITS`) applied. Pure, for the test.
fn sane_luminance(min: f32, max: f32, max_full: f32, override_max: Option<f32>) -> [f32; 3] {
    let min = if min > 0.0 && min.is_finite() && min < 5.0 { min } else { 0.001 };
    let mut max = if max > 100.0 && max.is_finite() { max } else { 1000.0 };
    let mut max_full = if max_full > 100.0 && max_full.is_finite() { max_full.min(max) } else { max };
    if let Some(m) = override_max {
        max = m;
        max_full = max_full.min(m);
    }
    [min, max, max_full]
}

fn luminance(d: &DXGI_OUTPUT_DESC1) -> [f32; 3] {
    sane_luminance(d.MinLuminance, d.MaxLuminance, d.MaxFullFrameLuminance, max_nits_override())
}

/// The luminance `[min, max, max_full_frame]` in nits the title was told
/// when it asked for HDR mode: `Some` when `VICTORY_HDR10` is on and the
/// monitor the game is shown on is in Windows HDR mode. Asked once: the
/// title picks HDR or SDR when it starts.
pub fn display_info() -> Option<[f32; 3]> {
    static INFO: OnceLock<Option<[f32; 3]>> = OnceLock::new();
    *INFO.get_or_init(|| {
        if !hdr_requested() {
            return None;
        }
        let Some(d) = game_output() else {
            tracing::warn!("HDR10: could not query the DXGI output; presenting SDR");
            return None;
        };
        tracing::info!(
            monitor = %monitor_name(&d),
            color_space = d.ColorSpace.0,
            min_nits = d.MinLuminance,
            max_nits = d.MaxLuminance,
            max_full_nits = d.MaxFullFrameLuminance,
            "HDR10: display output queried via DXGI"
        );
        if d.ColorSpace != DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020 {
            tracing::warn!(
                color_space = d.ColorSpace.0,
                "HDR10: Windows is not presenting this display in HDR mode; the title renders SDR \
                 (turn HDR on in Windows display settings before starting, or unset VICTORY_HDR10)"
            );
            return None;
        }
        let lum = luminance(&d);
        tracing::info!(
            min_nits = lum[0],
            peak_nits = lum[1],
            full_frame_nits = lum[2],
            peak_override = max_nits_override().is_some(),
            "HDR10: the title renders HDR for this display"
        );
        Some(lum)
    })
}

/// The name Windows gives a DXGI output (`\\.\DISPLAY1`).
fn monitor_name(d: &DXGI_OUTPUT_DESC1) -> String {
    let end = d.DeviceName.iter().position(|&c| c == 0).unwrap_or(d.DeviceName.len());
    String::from_utf16_lossy(&d.DeviceName[..end])
}

/// Every output of every adapter, as DXGI describes them.
fn outputs() -> Vec<DXGI_OUTPUT_DESC1> {
    let mut all = Vec::new();
    // SAFETY: plain DXGI object creation and queries; every object lives
    // through the calls and none is handed out.
    unsafe {
        let Ok(factory) = CreateDXGIFactory1::<IDXGIFactory1>() else {
            return all;
        };
        let mut ai = 0u32;
        while let Ok(adapter) = factory.EnumAdapters1(ai) {
            ai += 1;
            let mut oi = 0u32;
            while let Ok(output) = adapter.EnumOutputs(oi) {
                oi += 1;
                if let Ok(output6) = output.cast::<IDXGIOutput6>()
                    && let Ok(desc) = output6.GetDesc1()
                {
                    all.push(desc);
                }
            }
        }
    }
    all
}

/// The output of the primary monitor, where the game's window and borderless
/// mode open: another monitor in HDR mode is no reason to render HDR, since
/// what is shown on an SDR monitor would only be tone-mapped back. Without a
/// match (a monitor DXGI does not list), the first output in HDR mode, else
/// the first output.
fn game_output() -> Option<DXGI_OUTPUT_DESC1> {
    // SAFETY: no preconditions; the primary monitor always exists.
    let primary = unsafe { MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY) };
    pick_output(&outputs(), primary)
}

fn pick_output(all: &[DXGI_OUTPUT_DESC1], monitor: HMONITOR) -> Option<DXGI_OUTPUT_DESC1> {
    all.iter()
        .find(|d| d.Monitor == monitor)
        .or_else(|| all.iter().find(|d| d.ColorSpace == DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020))
        .or_else(|| all.first())
        .copied()
}

/// What the primary monitor can show, for the launcher: whether Windows has
/// it in HDR mode, and its luminance `[min, max, max_full_frame]`. Queried
/// whatever `VICTORY_HDR10` says.
pub fn probe_primary() -> Option<(bool, [f32; 3])> {
    let d = game_output()?;
    Some((
        d.ColorSpace == DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020,
        sane_luminance(d.MinLuminance, d.MaxLuminance, d.MaxFullFrameLuminance, None),
    ))
}

// --- The title's planes -----------------------------------------------------

/// How the pixels of a presented plane are encoded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Encoding {
    /// Gamma 2.2 / BT.709, white at 1.0.
    Sdr,
    /// HDR10: ST 2084 (PQ) / BT.2020, 1.0 = 10,000 nits.
    Pq,
}

/// Not declared (yet), or not a colour space this layer knows.
const UNDECLARED: u32 = u32::MAX;
/// The colour space the title's last `PresentX` declared for its first
/// (picture) and second (interface) plane.
static PLANE_SPACES: [AtomicU32; 2] = [AtomicU32::new(UNDECLARED), AtomicU32::new(UNDECLARED)];

/// A `DXGI_COLOR_SPACE_TYPE` an RGB display plane can be in, as an encoding;
/// `None` for one that is not (or not a colour space at all: an older
/// caller's present has no such field). Pure, for the test.
fn classify(space: u32) -> Option<Encoding> {
    match space {
        // RGB_FULL_G2084_NONE_P2020, RGB_STUDIO_G2084_NONE_P2020.
        12 | 14 => Some(Encoding::Pq),
        // RGB_FULL_G22_NONE_P709, RGB_STUDIO_G22_NONE_P709,
        // RGB_STUDIO_G22_NONE_P2020, RGB_FULL_G22_NONE_P2020.
        0 | 2 | 3 | 17 => Some(Encoding::Sdr),
        _ => None,
    }
}

/// Whether the colour spaces the title declares are believed
/// (`VICTORY_HDR_PLANE_SPACE=0` ignores them: a 10-bit picture is then PQ
/// whenever the title was told HDR mode).
fn trust_declared() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var("VICTORY_HDR_PLANE_SPACE").map_or(true, |v| v.trim() != "0"))
}

/// The colour spaces the title declared in a `PresentX` (`None`: that plane
/// was not presented, or its parameters could not be read). Kept for the
/// presenter; each change is logged once.
pub(crate) fn note_planes(spaces: [Option<u32>; 2]) {
    if !hdr_requested() || !trust_declared() {
        return;
    }
    for (plane, (slot, space)) in PLANE_SPACES.iter().zip(spaces).enumerate() {
        let Some(space) = space else { continue };
        let kept = if classify(space).is_some() { space } else { UNDECLARED };
        let was = slot.swap(kept, Ordering::Relaxed);
        if was != kept {
            match classify(space) {
                Some(encoding) => tracing::info!(
                    plane,
                    color_space = space,
                    ?encoding,
                    "HDR10: the title presents this plane in {}",
                    if encoding == Encoding::Pq { "HDR10 (PQ / BT.2020)" } else { "SDR" }
                ),
                None => tracing::info!(
                    plane,
                    value = space,
                    "HDR10: the title's present names no colour space this layer knows for this plane; \
                     its encoding is guessed from HDR mode"
                ),
            }
        }
    }
}

fn declared(plane: usize) -> Option<Encoding> {
    classify(PLANE_SPACES[plane].load(Ordering::Relaxed))
}

/// The encoding of the title's picture (its first plane), presented in
/// `format` (the swap-chain form of its format). SDR unless `VICTORY_HDR10`
/// is on and the picture is 10-bit; then what the title declared for the
/// plane, or PQ when it declared nothing and was told HDR mode.
pub(crate) fn picture_encoding(format: DXGI_FORMAT) -> Encoding {
    if !hdr_requested() || format != DXGI_FORMAT_R10G10B10A2_UNORM {
        return Encoding::Sdr;
    }
    declared(0).unwrap_or(if display_info().is_some() { Encoding::Pq } else { Encoding::Sdr })
}

/// The encoding of the title's interface plane (Series S): what it declared,
/// else SDR.
pub(crate) fn interface_encoding() -> Encoding {
    if !hdr_requested() {
        return Encoding::Sdr;
    }
    declared(1).unwrap_or(Encoding::Sdr)
}

// --- The swap chain ---------------------------------------------------------

/// How a frame is shown, as [`Output::update`] decided it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Plan {
    /// The swap chain is in HDR10 and the picture is PQ: SDR colours drawn on
    /// it (the overlay, an SDR interface plane) go at the paper white.
    pub(crate) hdr: bool,
    /// The picture is PQ but the swap chain is SDR: it is tone-mapped.
    pub(crate) tonemap: bool,
}

/// How often the monitor the window is on is looked at again.
const RECHECK: Duration = Duration::from_secs(1);

/// What one swap chain was set to, and what is known of the monitor it is on.
pub(crate) struct Output {
    /// The colour space last set (`None`: since its buffers were made).
    space: Option<DXGI_COLOR_SPACE_TYPE>,
    /// Whether a colour space was ever set on this swap chain.
    ever: bool,
    monitor: isize,
    checked: Option<Instant>,
    /// The monitor is in Windows HDR mode, and its luminance.
    monitor_hdr: bool,
    luminance: [f32; 3],
    /// `SetColorSpace1(HDR10)` failed for this monitor: not tried again until
    /// it is looked at again.
    refused: bool,
    last: Plan,
}

impl Output {
    pub(crate) fn new() -> Self {
        Output {
            space: None,
            ever: false,
            monitor: 0,
            checked: None,
            monitor_hdr: false,
            luminance: display_info().unwrap_or([0.001, 1000.0, 1000.0]),
            refused: false,
            last: Plan::default(),
        }
    }

    /// The swap chain's buffers were made again (another size or format):
    /// the colour space is set again at the next present.
    pub(crate) fn buffers_remade(&mut self) {
        self.space = None;
        self.refused = false;
    }

    /// Looks at the monitor `hwnd` is on when it is another one or a second
    /// has passed; `true` when what is known of it changed.
    fn look(&mut self, swap_chain: &IDXGISwapChain3, hwnd: HWND) -> bool {
        // SAFETY: a window of ours; NEAREST always gives a monitor.
        let monitor = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) }.0 as isize;
        let interval = if !self.monitor_hdr && !self.ever {
            Duration::from_secs(10)
        } else {
            RECHECK
        };
        if monitor == self.monitor && self.checked.is_some_and(|t| t.elapsed() < interval) {
            return false;
        }
        let first = self.checked.is_none();
        let moved = monitor != self.monitor && !first;
        let now = Instant::now();
        self.monitor = monitor;
        self.checked = Some(now);
        // SAFETY: a live swap chain of ours; `GetContainingOutput` gives the
        // monitor most of its window is on.
        let desc = unsafe {
            swap_chain
                .GetContainingOutput()
                .ok()
                .and_then(|o| o.cast::<IDXGIOutput6>().ok())
                .and_then(|o| o.GetDesc1().ok())
        };
        let (hdr, lum) = match desc {
            Some(d) => (d.ColorSpace == DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020, luminance(&d)),
            // (A minimized window has no containing output: what was known
            // stands; at the first look, what the title was told.)
            None if first => (display_info().is_some(), self.luminance),
            None => (self.monitor_hdr, self.luminance),
        };
        record_probed_monitor_hdr(hdr, now);
        let changed = hdr != self.monitor_hdr || lum != self.luminance;
        if changed || moved {
            if self.ever || hdr {
                tracing::info!(
                    monitor = %desc.as_ref().map(monitor_name).unwrap_or_default(),
                    hdr_mode = hdr,
                    peak_nits = lum[1],
                    moved,
                    "HDR10: the game's monitor {}",
                    if hdr { "is in HDR mode" } else { "is not in HDR mode" }
                );
            }
            self.refused = false;
        }
        self.monitor_hdr = hdr;
        self.luminance = lum;
        changed
    }

    /// Fast read-only plan lookup that never touches `IDXGISwapChain3` while an
    /// asynchronous `Present` may be in flight on another thread. Returns `None`
    /// only on the first check, when the window moves monitors, when
    /// [`probe_after_present`] sees Windows HDR mode change, or when the
    /// swap-chain colour space / plan changes.
    pub(crate) fn cached_plan(
        &self,
        hwnd: HWND,
        format: DXGI_FORMAT,
        picture: Encoding,
    ) -> Option<Plan> {
        if !hdr_requested() {
            return Some(Plan::default());
        }
        self.checked?;
        // SAFETY: a window of ours; NEAREST always gives a monitor.
        let monitor = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) }.0 as isize;
        if monitor != self.monitor {
            return None;
        }
        let probed = PROBED_MONITOR_HDR.load(Ordering::Acquire);
        if probed != 0 && (probed == 2) != self.monitor_hdr {
            return None;
        }
        let pq = picture == Encoding::Pq;
        let want_hdr = pq && self.monitor_hdr && format == DXGI_FORMAT_R10G10B10A2_UNORM && !self.refused;
        let target = if want_hdr {
            DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020
        } else {
            DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709
        };
        let needs_set = self.space != Some(target) && (self.ever || want_hdr);
        if needs_set {
            return None;
        }
        let hdr = self.space == Some(DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020);
        let plan = Plan { hdr: hdr && pq, tonemap: pq && !hdr };
        (plan == self.last).then_some(plan)
    }

    /// Sets the swap chain's colour space for a `picture` presented in
    /// `format` on the monitor `hwnd` is on now, and says how the frame is
    /// drawn. Without `VICTORY_HDR10` it does nothing at all.
    pub(crate) fn update(
        &mut self,
        swap_chain: &IDXGISwapChain3,
        hwnd: HWND,
        format: DXGI_FORMAT,
        picture: Encoding,
    ) -> Plan {
        if !hdr_requested() {
            HDR_ACTIVE.store(false, Ordering::Relaxed);
            return Plan::default();
        }
        let changed = self.look(swap_chain, hwnd);
        let pq = picture == Encoding::Pq;
        let want_hdr = pq && self.monitor_hdr && format == DXGI_FORMAT_R10G10B10A2_UNORM && !self.refused;
        let target = if want_hdr {
            DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020
        } else {
            DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709
        };
        // An SDR swap chain that was never set keeps Windows' own SDR
        // colour space untouched, as without this module.
        let needs_set = self.space != Some(target) && (self.ever || want_hdr);
        let mut hdr = self.space == Some(DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020);
        if needs_set || (want_hdr && changed) {
            hdr = self.set(swap_chain, target, want_hdr);
        }
        let plan = Plan { hdr: hdr && pq, tonemap: pq && !hdr };
        if plan != self.last {
            if plan.tonemap {
                tracing::warn!(
                    monitor_hdr = self.monitor_hdr,
                    format = format.0,
                    "HDR10: the title's HDR picture is tone-mapped to SDR for this monitor \
                     (turn Windows HDR on for this monitor to see it in HDR)"
                );
            } else if !plan.hdr && self.last.hdr {
                tracing::info!("HDR10: the title presents SDR; the swap chain is SDR");
            }
            self.last = plan;
        }
        HDR_ACTIVE.store(plan.hdr, Ordering::Relaxed);
        TONEMAP_ACTIVE.store(plan.tonemap, Ordering::Relaxed);
        plan
    }

    /// Sets `space` (HDR10 when `hdr`), with the monitor's HDR10 metadata
    /// or none; whether the swap chain is in HDR10 after it.
    fn set(&mut self, swap_chain: &IDXGISwapChain3, space: DXGI_COLOR_SPACE_TYPE, hdr: bool) -> bool {
        self.ever = true;
        // SAFETY: a live swap chain of ours; a colour space DXGI defines for
        // 10-bit buffers.
        if unsafe { swap_chain.SetColorSpace1(space) }.is_err() {
            if hdr {
                tracing::warn!("HDR10: SetColorSpace1(HDR10) failed; presenting SDR (tone-mapped)");
                self.refused = true;
                // SAFETY: as above.
                let back = unsafe { swap_chain.SetColorSpace1(DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709) };
                self.space = back.is_ok().then_some(DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709);
            } else {
                self.space = None;
            }
            set_metadata(swap_chain, None);
            return false;
        }
        self.space = Some(space);
        set_metadata(swap_chain, hdr.then_some(self.luminance));
        if hdr {
            tracing::info!(
                paper_white_nits = paper_white(),
                peak_nits = self.luminance[1],
                "swap chain: HDR10 (DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020) active"
            );
        }
        hdr
    }
}

/// Whether HDR10 metadata is sent with the swap chain (`VICTORY_HDR_METADATA=0`
/// sends none).
fn metadata_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var("VICTORY_HDR_METADATA").map_or(true, |v| v.trim() != "0"))
}

/// HDR10 static metadata saying the picture was mastered for this monitor
/// (`[min, max, max_full_frame]` nits): BT.2020 primaries, D65 white, its
/// peak as the brightest pixel and its full-frame peak as the brightest
/// frame average, so a monitor that tone-maps by the metadata leaves the
/// title's own tone mapping alone. Pure, for the test.
fn hdr10_metadata(lum: [f32; 3]) -> DXGI_HDR_METADATA_HDR10 {
    let xy = |x: f32, y: f32| [(x * 50_000.0).round() as u16, (y * 50_000.0).round() as u16];
    let nits16 = |v: f32| v.round().clamp(1.0, f32::from(u16::MAX)) as u16;
    DXGI_HDR_METADATA_HDR10 {
        RedPrimary: xy(0.708, 0.292),
        GreenPrimary: xy(0.170, 0.797),
        BluePrimary: xy(0.131, 0.046),
        WhitePoint: xy(0.3127, 0.3290),
        MaxMasteringLuminance: lum[1].round().max(1.0) as u32,
        MinMasteringLuminance: (lum[0] * 10_000.0).round().max(0.0) as u32,
        MaxContentLightLevel: nits16(lum[1]),
        MaxFrameAverageLightLevel: nits16(lum[2].min(lum[1])),
    }
}

fn set_metadata(swap_chain: &IDXGISwapChain3, lum: Option<[f32; 3]>) {
    if !metadata_on() {
        return;
    }
    let Ok(sc4) = swap_chain.cast::<IDXGISwapChain4>() else {
        return;
    };
    let result = match lum {
        Some(lum) => {
            let meta = hdr10_metadata(lum);
            // SAFETY: the struct is plain old data, alive through the call.
            let bytes = unsafe {
                std::slice::from_raw_parts(
                    (&raw const meta).cast::<u8>(),
                    size_of::<DXGI_HDR_METADATA_HDR10>(),
                )
            };
            // SAFETY: a live swap chain of ours and the HDR10 struct DXGI
            // expects for this type.
            unsafe { sc4.SetHDRMetaData(DXGI_HDR_METADATA_TYPE_HDR10, Some(bytes)) }
        }
        // SAFETY: as above; no metadata.
        None => unsafe { sc4.SetHDRMetaData(DXGI_HDR_METADATA_TYPE_NONE, None) },
    };
    if let Err(e) = result {
        static ONCE: AtomicBool = AtomicBool::new(false);
        if !ONCE.swap(true, Ordering::Relaxed) {
            tracing::debug!(error = %e, "HDR10: SetHDRMetaData not taken");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hdr10_switch_parsing() {
        for off in ["", "0", "off", "OFF", "false", "no", " off "] {
            assert_eq!(parse_hdr10(off), HdrMode::Off, "{off:?}");
        }
        for on in ["1", "on", "true", "yes", "2", "banana"] {
            assert_eq!(parse_hdr10(on), HdrMode::On, "{on:?}");
        }
        for auto in ["auto", "AUTO", " auto "] {
            assert_eq!(parse_hdr10(auto), HdrMode::Auto, "{auto:?}");
        }
    }

    #[test]
    fn paper_white_parsing_defaults_and_clamps() {
        assert_eq!(parse_paper_white("150"), Some(150.0));
        assert_eq!(parse_paper_white("80"), Some(80.0));
        assert_eq!(parse_paper_white("5000"), Some(500.0));
        assert_eq!(parse_paper_white("0"), Some(80.0));
        assert_eq!(parse_paper_white("nan"), None);
        assert_eq!(parse_paper_white("bright"), None);
    }

    #[test]
    fn max_nits_parsing_clamps() {
        assert_eq!(parse_max_nits("1000"), Some(1000.0));
        assert_eq!(parse_max_nits("10"), Some(200.0));
        assert_eq!(parse_max_nits("20000"), Some(10_000.0));
        assert_eq!(parse_max_nits("inf"), None);
    }

    #[test]
    fn luminance_is_made_sane() {
        // What the monitor says, when it says something believable.
        assert_eq!(sane_luminance(0.05, 800.0, 400.0, None), [0.05, 800.0, 400.0]);
        // Left out (zeros) or nonsense: 1000 nits and a tiny black.
        assert_eq!(sane_luminance(0.0, 0.0, 0.0, None), [0.001, 1000.0, 1000.0]);
        assert_eq!(sane_luminance(f32::NAN, 50.0, f32::INFINITY, None), [0.001, 1000.0, 1000.0]);
        // A full-frame peak above the peak is held to it.
        assert_eq!(sane_luminance(0.01, 600.0, 900.0, None), [0.01, 600.0, 600.0]);
        // The override replaces the peak and caps the full-frame peak.
        assert_eq!(sane_luminance(0.01, 1499.0, 1499.0, Some(1000.0)), [0.01, 1000.0, 1000.0]);
        assert_eq!(sane_luminance(0.01, 400.0, 300.0, Some(1000.0)), [0.01, 1000.0, 300.0]);
    }

    #[test]
    fn plane_colour_spaces() {
        assert_eq!(classify(12), Some(Encoding::Pq));
        assert_eq!(classify(14), Some(Encoding::Pq));
        for sdr in [0, 2, 3, 17] {
            assert_eq!(classify(sdr), Some(Encoding::Sdr), "{sdr}");
        }
        // scRGB, YCbCr and garbage (an older caller's stack) are not believed.
        for unknown in [1, 4, 5, 13, 16, 18, 0xdead_beef, UNDECLARED] {
            assert_eq!(classify(unknown), None, "{unknown}");
        }
    }

    #[test]
    fn metadata_says_mastered_for_the_monitor() {
        let m = hdr10_metadata([0.0005, 1015.4, 600.0]);
        assert_eq!(m.RedPrimary, [35_400, 14_600]);
        assert_eq!(m.GreenPrimary, [8_500, 39_850]);
        assert_eq!(m.BluePrimary, [6_550, 2_300]);
        assert_eq!(m.WhitePoint, [15_635, 16_450]);
        assert_eq!(m.MaxMasteringLuminance, 1015);
        assert_eq!(m.MinMasteringLuminance, 5);
        assert_eq!(m.MaxContentLightLevel, 1015);
        assert_eq!(m.MaxFrameAverageLightLevel, 600);
        // A 10,000-nit peak still fits the 16-bit light levels.
        let bright = hdr10_metadata([0.001, 10_000.0, 10_000.0]);
        assert_eq!((bright.MaxContentLightLevel, bright.MaxFrameAverageLightLevel), (10_000, 10_000));
    }
}
