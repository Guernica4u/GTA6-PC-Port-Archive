//! HDR10 presentation (`VICTORY_HDR10=1`): queries the host display's HDR
//! luminance via `IDXGIOutput6::GetDesc1` for `XDisplayTryEnableHdrMode` and
//! configures the swap chain color space (`DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020`).
//!
//! Opt-in and conservative: with `VICTORY_HDR10` unset (the default) nothing
//! here runs, no color space is ever set, and presentation stays exactly as
//! it was. With it on, HDR10 needs **both** a Windows display in HDR mode
//! (DXGI reports the PQ / BT.2020 color space) and a 10-bit back buffer
//! (`DXGI_FORMAT_R10G10B10A2_UNORM`); where either is missing the output
//! falls back to SDR with a warning and the swap chain is left alone.
//!
//! `VICTORY_HDR_FOLLOW_DISPLAY=1` (off by default) makes the start query read
//! the display the title's window is on instead of the first HDR output, and
//! re-reads that display at most once a second from the presenting thread:
//! its HDR mode, luminance and Windows SDR white level (one line per change,
//! and the paper white our overlay is drawn at follows it). The back buffer's
//! format, the swap chain's color space and the title's HDR mode stay those
//! decided at start: a correct mid-run HDR/SDR switch would have to tell the
//! title again (`XDisplayTryEnableHdrMode` is asked once) and tone-map its PQ
//! image on a display that is not in HDR mode, which this build has no path
//! for. Such a move is logged, and the next start goes by the new display.
//!
//! Ported from gamingwithhomie/larp `dfb445b` (`crates/larp-gpu/src/hdr.rs`,
//! originally Darner `host/hdr.rs`) (GPL-3.0-or-later).

use std::sync::Mutex;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::ERROR_SUCCESS;
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709, DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020,
    DXGI_FORMAT, DXGI_FORMAT_R10G10B10A2_UNORM,
};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, DXGI_OUTPUT_DESC1, IDXGIFactory1, IDXGIOutput6, IDXGISwapChain3,
};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow,
};
use windows::core::Interface;

/// Whether the swap chain is currently presenting in HDR10 (PQ / BT.2020).
static HDR_ACTIVE: AtomicBool = AtomicBool::new(false);

/// The paper white of the display being presented on, in nits (0: use the
/// configured value, [`paper_white_for`]).
static PAPER_WHITE: AtomicU32 = AtomicU32::new(0);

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

/// Parses `VICTORY_HDR_FOLLOW_DISPLAY`: `0` / `off` / `false` / `no` / an
/// empty value follow the display only at start; anything else also follows
/// it while playing. Pure, for the test.
fn parse_follow(text: &str) -> bool {
    !matches!(
        text.trim().to_ascii_lowercase().as_str(),
        "" | "0" | "off" | "false" | "no"
    )
}

/// Whether the window's display is re-read while playing
/// (`VICTORY_HDR_FOLLOW_DISPLAY`; off by default, so an SDR run and the
/// start-only query are as before).
pub fn follow_display() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var("VICTORY_HDR_FOLLOW_DISPLAY").is_ok_and(|v| parse_follow(&v)))
}

/// Parses `VICTORY_HDR_PAPER_WHITE` (nits, 80..=500; default 150): where the
/// interface's SDR white would be on the HDR output. Pure, for the test.
fn parse_paper_white(text: &str) -> Option<f32> {
    text.trim()
        .parse::<f32>()
        .ok()
        .filter(|v| v.is_finite())
        .map(|v| v.clamp(80.0, 500.0))
}

/// The configured paper white, if `VICTORY_HDR_PAPER_WHITE` is set and sane.
fn configured_paper_white() -> Option<f32> {
    static CONFIGURED: OnceLock<Option<f32>> = OnceLock::new();
    *CONFIGURED.get_or_init(|| {
        std::env::var("VICTORY_HDR_PAPER_WHITE")
            .ok()
            .and_then(|s| parse_paper_white(&s))
    })
}

/// SDR UI paper white brightness in nits on an HDR10 output: the configured
/// value, else the window display's Windows SDR white when following it,
/// else 150 nits.
pub fn paper_white() -> f32 {
    let bits = PAPER_WHITE.load(Ordering::Relaxed);
    if bits != 0 {
        f32::from_bits(bits)
    } else {
        configured_paper_white().unwrap_or(150.0)
    }
}

/// Picks the paper white for one display: the configured value wins, then
/// Windows' SDR content brightness for that display, then 150 nits. Pure,
/// for the test.
fn paper_white_for(configured: Option<f32>, sdr_white: Option<f32>) -> f32 {
    configured
        .or_else(|| sdr_white.map(|n| n.clamp(80.0, 500.0)))
        .unwrap_or(150.0)
}

/// Records the paper white of the display being presented on (following
/// `VICTORY_HDR_FOLLOW_DISPLAY`); a configured value still wins.
fn set_paper_white(nits: f32) {
    if configured_paper_white().is_none() {
        PAPER_WHITE.store(nits.to_bits(), Ordering::Relaxed);
    }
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

/// The configured peak override (`VICTORY_HDR_MAX_NITS`).
fn max_override() -> Option<f32> {
    std::env::var("VICTORY_HDR_MAX_NITS")
        .ok()
        .and_then(|s| parse_max_nits(&s))
}

/// One display's HDR numbers as DXGI reports them.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Reading {
    hdr: bool,
    min_nits: f32,
    max_nits: f32,
    max_full_nits: f32,
}

impl Reading {
    /// An output is in HDR mode when DXGI reports the PQ / BT.2020 color
    /// space for it.
    fn of(desc: &DXGI_OUTPUT_DESC1) -> Self {
        Reading {
            hdr: desc.ColorSpace == DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020,
            min_nits: desc.MinLuminance,
            max_nits: desc.MaxLuminance,
            max_full_nits: desc.MaxFullFrameLuminance,
        }
    }
}

/// What one display should present. Pure, so the per-display decision (HDR
/// on or off, nits, paper white) is tested without a display.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Decision {
    hdr: bool,
    min_nits: f32,
    max_nits: f32,
    max_full_nits: f32,
    paper_white: f32,
}

/// Decides one display's presentation: SDR when the display is not in HDR
/// mode, else HDR10 at the display's luminance and paper white. Junk
/// luminance falls back to sane values, and the configured peak still wins.
/// Pure, for the test.
fn decide(reading: Reading, paper_white: f32, max_override: Option<f32>) -> Decision {
    if !reading.hdr {
        return Decision {
            hdr: false,
            min_nits: 0.0,
            max_nits: 0.0,
            max_full_nits: 0.0,
            paper_white,
        };
    }
    let min_nits = if reading.min_nits > 0.0 && reading.min_nits.is_finite() {
        reading.min_nits
    } else {
        0.001
    };
    let mut max_nits = if reading.max_nits > 100.0 && reading.max_nits.is_finite() {
        reading.max_nits
    } else {
        1000.0
    };
    let mut max_full_nits = if reading.max_full_nits > 100.0 && reading.max_full_nits.is_finite() {
        reading.max_full_nits
    } else {
        max_nits
    };
    if let Some(max) = max_override {
        max_nits = max;
        max_full_nits = max_full_nits.min(max);
    }
    Decision {
        hdr: true,
        min_nits,
        max_nits,
        max_full_nits,
        paper_white,
    }
}

/// The host display's HDR luminance `[min, max, max_full_frame]` in nits when
/// `VICTORY_HDR10` is on and the Windows display is in HDR mode.
///
/// With `VICTORY_HDR_FOLLOW_DISPLAY=1` the display is the one the title's
/// window is on (the highest-peak HDR output before the window exists);
/// without it, the first HDR output, as before. Read once: the back buffer
/// and the title's HDR mode are decided from it at start.
pub fn display_info() -> Option<[f32; 3]> {
    static INFO: OnceLock<Option<[f32; 3]>> = OnceLock::new();
    *INFO.get_or_init(|| {
        if !hdr_requested() {
            return None;
        }
        let desc = if follow_display() {
            window_output().or_else(best_output)
        } else {
            output_desc()
        };
        let Some(desc) = desc else {
            static ONCE: AtomicBool = AtomicBool::new(false);
            if !ONCE.swap(true, Ordering::Relaxed) {
                tracing::warn!("HDR10: could not query the DXGI output; presenting SDR");
            }
            return None;
        };
        read_output(&desc)
    })
}

/// Like [`display_info`], but with `VICTORY_HDR_FOLLOW_DISPLAY=1` it reads
/// the window's display again (at most once a second), so a title that asks
/// on a display change gets that display's numbers; with the follow switch
/// off this is exactly [`display_info`].
pub fn display_info_now() -> Option<[f32; 3]> {
    if !follow_display() {
        return display_info();
    }
    static LAST: Mutex<Option<(Instant, Option<[f32; 3]>)>> = Mutex::new(None);
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((at, info)) = *last
        && at.elapsed() < Duration::from_secs(1)
    {
        return info;
    }
    let info = window_output()
        .or_else(best_output)
        .and_then(|d| read_output(&d));
    *last = Some((Instant::now(), info));
    info
}

/// Reads one DXGI output: the per-display decision, the paper white update
/// (when following) and one log line when the display changed. `None` when
/// the display is not in HDR mode.
fn read_output(desc: &DXGI_OUTPUT_DESC1) -> Option<[f32; 3]> {
    let name = output_name(desc);
    let reading = Reading::of(desc);
    let sdr = if follow_display() {
        sdr_white_nits(&name)
    } else {
        None
    };
    let decision = decide(
        reading,
        paper_white_for(configured_paper_white(), sdr),
        max_override(),
    );
    if follow_display() {
        set_paper_white(decision.paper_white);
    }
    if observe(&name, reading, decision.paper_white) {
        if decision.hdr {
            tracing::info!(
                device = %name,
                color_space = desc.ColorSpace.0,
                min_nits = decision.min_nits,
                max_nits = decision.max_nits,
                max_full_nits = decision.max_full_nits,
                paper_white_nits = decision.paper_white,
                "HDR10: display output queried via DXGI"
            );
        } else {
            tracing::warn!(
                device = %name,
                "HDR10: Windows is not presenting this display in HDR mode; presenting SDR \
                 (turn HDR on in Windows display settings, or unset VICTORY_HDR10)"
            );
        }
    }
    decision
        .hdr
        .then_some([decision.min_nits, decision.max_nits, decision.max_full_nits])
}

/// The last display reported, so a display change is logged once.
#[derive(Clone, PartialEq)]
struct Seen {
    name: String,
    hdr: bool,
    min_bits: u32,
    max_bits: u32,
    full_bits: u32,
    paper_bits: u32,
}

/// Records the display being presented on; `true` when it (or its HDR mode,
/// nits or paper white) changed since the last call.
fn observe(name: &str, reading: Reading, paper_white: f32) -> bool {
    static SEEN: Mutex<Option<Seen>> = Mutex::new(None);
    let next = Seen {
        name: name.to_owned(),
        hdr: reading.hdr,
        min_bits: reading.min_nits.to_bits(),
        max_bits: reading.max_nits.to_bits(),
        full_bits: reading.max_full_nits.to_bits(),
        paper_bits: paper_white.to_bits(),
    };
    let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
    if seen.as_ref() == Some(&next) {
        return false;
    }
    *seen = Some(next);
    true
}

/// Whether a second has passed since the last display re-read.
fn due() -> bool {
    static LAST: Mutex<Option<Instant>> = Mutex::new(None);
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    let now = Instant::now();
    if last.is_some_and(|at| now.duration_since(at) < Duration::from_secs(1)) {
        return false;
    }
    *last = Some(now);
    true
}

/// Follows the window's display while playing (`VICTORY_HDR_FOLLOW_DISPLAY=1`):
/// at most once a second, re-reads the monitor hosting `swap_chain` and, when
/// it changed (another display, or its HDR mode, nits or Windows SDR white),
/// logs one line and updates the paper white our overlay is drawn at. The
/// swap chain's color space and the title's HDR mode are left as they were set
/// at start: a correct mid-run HDR/SDR switch would have to tell the title
/// again and tone-map its PQ image on an SDR display, which this build has no
/// path for. A no-op without `VICTORY_HDR10` or the follow switch.
pub(crate) fn follow(swap_chain: &IDXGISwapChain3) {
    if !hdr_requested() || !follow_display() || !due() {
        return;
    }
    let Some(desc) = containing_output_desc(swap_chain) else {
        return;
    };
    let name = output_name(&desc);
    let reading = Reading::of(&desc);
    let paper = paper_white_for(configured_paper_white(), sdr_white_nits(&name));
    let changed = observe(&name, reading, paper);
    set_paper_white(paper);
    if changed {
        tracing::info!(
            device = %name,
            hdr = reading.hdr,
            min_nits = reading.min_nits,
            max_nits = reading.max_nits,
            max_full_nits = reading.max_full_nits,
            paper_white_nits = paper,
            "HDR10: the window's display changed; its HDR numbers and paper white re-read"
        );
    }
}

/// The DXGI output's GDI device name (`\\.\DISPLAY1`).
fn output_name(desc: &DXGI_OUTPUT_DESC1) -> String {
    let end = desc
        .DeviceName
        .iter()
        .position(|&c| c == 0)
        .unwrap_or(desc.DeviceName.len());
    String::from_utf16_lossy(&desc.DeviceName[..end])
}

/// The first HDR output, else the first output (the pre-follow choice).
fn output_desc() -> Option<DXGI_OUTPUT_DESC1> {
    // SAFETY: plain DXGI object creation and queries; every object lives
    // through the calls and none is handed out.
    unsafe {
        let factory: IDXGIFactory1 = CreateDXGIFactory1().ok()?;
        let mut first: Option<DXGI_OUTPUT_DESC1> = None;
        let mut ai = 0u32;
        while let Ok(adapter) = factory.EnumAdapters1(ai) {
            ai += 1;
            let mut oi = 0u32;
            while let Ok(output) = adapter.EnumOutputs(oi) {
                oi += 1;
                if let Ok(output6) = output.cast::<IDXGIOutput6>()
                    && let Ok(desc) = output6.GetDesc1()
                {
                    if desc.ColorSpace == DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020 {
                        return Some(desc);
                    }
                    if first.is_none() {
                        first = Some(desc);
                    }
                }
            }
        }
        first
    }
}

/// The HDR output with the highest peak across every adapter and output
/// (the fallback when the window's display is not known yet), else the first
/// output. Adapter 0 is the integrated GPU on some desktops, so the first
/// output need not be the card's display (larp-amd #235).
fn best_output() -> Option<DXGI_OUTPUT_DESC1> {
    // SAFETY: plain DXGI object creation and queries; every object lives
    // through the calls and none is handed out.
    unsafe {
        let factory: IDXGIFactory1 = CreateDXGIFactory1().ok()?;
        let mut best: Option<(bool, f32, DXGI_OUTPUT_DESC1)> = None;
        let mut ai = 0u32;
        while let Ok(adapter) = factory.EnumAdapters1(ai) {
            ai += 1;
            let mut oi = 0u32;
            while let Ok(output) = adapter.EnumOutputs(oi) {
                oi += 1;
                if let Ok(output6) = output.cast::<IDXGIOutput6>()
                    && let Ok(desc) = output6.GetDesc1()
                {
                    let hdr = desc.ColorSpace == DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020;
                    let replace = best.as_ref().is_none_or(|(best_hdr, best_max, _)| {
                        (hdr && !*best_hdr) || (hdr == *best_hdr && desc.MaxLuminance > *best_max)
                    });
                    if replace {
                        best = Some((hdr, desc.MaxLuminance, desc));
                    }
                }
            }
        }
        best.map(|(_, _, desc)| desc)
    }
}

/// The DXGI output whose desktop rectangle is the monitor the title's window
/// is on.
fn window_output() -> Option<DXGI_OUTPUT_DESC1> {
    let hwnd = crate::host::title_window()?;
    // SAFETY: plain queries of a window of this process and the desktop's
    // adapters/outputs; every object lives through the calls.
    unsafe {
        let monitor = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        if monitor.is_invalid() {
            return None;
        }
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if !GetMonitorInfoW(monitor, &mut info).as_bool() {
            return None;
        }
        let want = info.rcMonitor;
        let factory: IDXGIFactory1 = CreateDXGIFactory1().ok()?;
        let mut ai = 0u32;
        while let Ok(adapter) = factory.EnumAdapters1(ai) {
            ai += 1;
            let mut oi = 0u32;
            while let Ok(output) = adapter.EnumOutputs(oi) {
                oi += 1;
                let Ok(output6) = output.cast::<IDXGIOutput6>() else {
                    continue;
                };
                let Ok(desc) = output6.GetDesc1() else {
                    continue;
                };
                let at = desc.DesktopCoordinates;
                if at.left == want.left
                    && at.top == want.top
                    && at.right == want.right
                    && at.bottom == want.bottom
                {
                    return Some(desc);
                }
            }
        }
        None
    }
}

/// The DXGI output the swap chain's window is on now.
fn containing_output_desc(swap_chain: &IDXGISwapChain3) -> Option<DXGI_OUTPUT_DESC1> {
    // SAFETY: a live swap chain of ours; `GetContainingOutput` returns the
    // monitor currently hosting the swap chain window.
    unsafe {
        let output = swap_chain.GetContainingOutput().ok()?;
        let output6: IDXGIOutput6 = output.cast().ok()?;
        output6.GetDesc1().ok()
    }
}

fn containing_output_is_hdr(swap_chain: &IDXGISwapChain3) -> Option<bool> {
    containing_output_desc(swap_chain).map(|d| Reading::of(&d).hdr)
}

/// Windows' SDR content brightness for the output whose GDI device name is
/// `gdi_name`, in nits.
fn sdr_white_nits(gdi_name: &str) -> Option<f32> {
    use windows::Win32::Devices::Display::{
        DISPLAYCONFIG_DEVICE_INFO_GET_SDR_WHITE_LEVEL, DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME,
        DISPLAYCONFIG_DEVICE_INFO_HEADER, DISPLAYCONFIG_MODE_INFO, DISPLAYCONFIG_PATH_INFO,
        DISPLAYCONFIG_SDR_WHITE_LEVEL, DISPLAYCONFIG_SOURCE_DEVICE_NAME,
        DisplayConfigGetDeviceInfo, GetDisplayConfigBufferSizes, QDC_ONLY_ACTIVE_PATHS,
        QueryDisplayConfig,
    };
    // SAFETY: plain DisplayConfig queries; every buffer outlives the calls
    // and the request structs are sized as the API expects.
    unsafe {
        let mut paths = 0u32;
        let mut modes = 0u32;
        if GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut paths, &mut modes)
            != ERROR_SUCCESS
        {
            return None;
        }
        let mut path_buf = vec![DISPLAYCONFIG_PATH_INFO::default(); paths as usize];
        let mut mode_buf = vec![DISPLAYCONFIG_MODE_INFO::default(); modes as usize];
        if QueryDisplayConfig(
            QDC_ONLY_ACTIVE_PATHS,
            &mut paths,
            path_buf.as_mut_ptr(),
            &mut modes,
            mode_buf.as_mut_ptr(),
            None,
        ) != ERROR_SUCCESS
        {
            return None;
        }
        for path in path_buf.iter().take(paths as usize) {
            let mut source = DISPLAYCONFIG_SOURCE_DEVICE_NAME {
                header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
                    r#type: DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME,
                    size: std::mem::size_of::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>() as u32,
                    adapterId: path.sourceInfo.adapterId,
                    id: path.sourceInfo.id,
                },
                ..Default::default()
            };
            if DisplayConfigGetDeviceInfo(&mut source.header) != 0 {
                continue;
            }
            let end = source
                .viewGdiDeviceName
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(32);
            let name = String::from_utf16_lossy(&source.viewGdiDeviceName[..end]);
            if !name.eq_ignore_ascii_case(gdi_name) {
                continue;
            }
            let mut white = DISPLAYCONFIG_SDR_WHITE_LEVEL {
                header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
                    r#type: DISPLAYCONFIG_DEVICE_INFO_GET_SDR_WHITE_LEVEL,
                    size: std::mem::size_of::<DISPLAYCONFIG_SDR_WHITE_LEVEL>() as u32,
                    adapterId: path.targetInfo.adapterId,
                    id: path.targetInfo.id,
                },
                ..Default::default()
            };
            if DisplayConfigGetDeviceInfo(&mut white.header) != 0 {
                continue;
            }
            return sdr_white_from_raw(white.SDRWhiteLevel);
        }
        None
    }
}

/// Converts `DISPLAYCONFIG_SDR_WHITE_LEVEL::SDRWhiteLevel` (a multiplier of
/// 80 nits, times 1000) to nits, clamped to the paper white range. Pure, for
/// the test.
fn sdr_white_from_raw(raw: u32) -> Option<f32> {
    (raw > 0).then(|| ((raw as f32) / 1000.0 * 80.0).clamp(80.0, 500.0))
}

/// Configures the swap chain color space for HDR10 when `VICTORY_HDR10` is on
/// and the back buffer is 10-bit (`DXGI_FORMAT_R10G10B10A2_UNORM`).
///
/// Without HDR10 this does nothing at all: the swap chain keeps Windows'
/// default SDR color space, so an SDR run is byte-for-byte as before.
pub(crate) fn apply_swap_chain(swap_chain: &IDXGISwapChain3, format: DXGI_FORMAT) {
    if !hdr_requested() {
        HDR_ACTIVE.store(false, Ordering::Relaxed);
        return;
    }
    let output_hdr =
        containing_output_is_hdr(swap_chain).unwrap_or_else(|| display_info().is_some());
    if !output_hdr {
        if HDR_ACTIVE.swap(false, Ordering::Relaxed) {
            // SAFETY: a live swap chain of ours; return to SDR when moved to an SDR monitor.
            let _ = unsafe { swap_chain.SetColorSpace1(DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709) };
            tracing::warn!("HDR10: containing monitor is not in HDR mode; presenting SDR");
        }
        return;
    }
    if format != DXGI_FORMAT_R10G10B10A2_UNORM {
        let was = HDR_ACTIVE.swap(false, Ordering::Relaxed);
        if was {
            // The buffers were made again in a format HDR10 cannot present:
            // put the swap chain back to the SDR color space rather than
            // leave the PQ color space on SDR content.
            // SAFETY: a live swap chain of ours; the SDR color space DXGI
            // defines for 8-bit buffers.
            let _ = unsafe { swap_chain.SetColorSpace1(DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709) };
            tracing::warn!("HDR10: the back buffer is no longer R10G10B10A2; presenting SDR again");
            return;
        }
        static ONCE: AtomicBool = AtomicBool::new(false);
        if !ONCE.swap(true, Ordering::Relaxed) {
            tracing::warn!(
                format = format.0,
                "HDR10: the back buffer is not R10G10B10A2; presenting SDR"
            );
        }
        return;
    }
    // SAFETY: a live swap chain of ours; the color space value is one DXGI
    // defines for 10-bit PQ presentation.
    let ok =
        unsafe { swap_chain.SetColorSpace1(DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020) }.is_ok();
    HDR_ACTIVE.store(ok, Ordering::Relaxed);
    if ok {
        tracing::info!(
            paper_white_nits = paper_white(),
            "swap chain: HDR10 (DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020) active"
        );
    } else {
        tracing::warn!(
            "HDR10: SetColorSpace1(HDR10) failed; presenting SDR (the title may still render PQ)"
        );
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
    fn follow_switch_parsing() {
        for off in ["", "0", "off", "OFF", "false", "no", " off "] {
            assert!(!parse_follow(off), "{off:?}");
        }
        for on in ["1", "on", "true", "yes", "2", "banana"] {
            assert!(parse_follow(on), "{on:?}");
        }
    }

    fn hdr_reading() -> Reading {
        Reading {
            hdr: true,
            min_nits: 0.0005,
            max_nits: 1000.0,
            max_full_nits: 600.0,
        }
    }

    #[test]
    fn a_display_in_hdr_mode_keeps_its_nits_and_paper_white() {
        let d = decide(hdr_reading(), 200.0, None);
        assert!(d.hdr);
        assert_eq!(d.min_nits, 0.0005);
        assert_eq!(d.max_nits, 1000.0);
        assert_eq!(d.max_full_nits, 600.0);
        assert_eq!(d.paper_white, 200.0);
    }

    #[test]
    fn a_display_with_hdr_off_falls_back_to_sdr() {
        let d = decide(
            Reading {
                hdr: false,
                ..hdr_reading()
            },
            200.0,
            None,
        );
        assert!(!d.hdr);
        assert_eq!([d.min_nits, d.max_nits, d.max_full_nits], [0.0, 0.0, 0.0]);
    }

    #[test]
    fn junk_luminance_falls_back_and_the_peak_override_still_wins() {
        let junk = Reading {
            hdr: true,
            min_nits: 0.0,
            max_nits: f32::NAN,
            max_full_nits: f32::INFINITY,
        };
        let d = decide(junk, 150.0, None);
        assert_eq!(d.min_nits, 0.001);
        assert_eq!(d.max_nits, 1000.0);
        assert_eq!(d.max_full_nits, 1000.0);
        let over = decide(hdr_reading(), 150.0, Some(2000.0));
        assert_eq!(over.max_nits, 2000.0);
        assert_eq!(over.max_full_nits, 600.0);
    }

    #[test]
    fn paper_white_is_the_configured_value_then_windows_then_the_default() {
        assert_eq!(paper_white_for(Some(250.0), Some(120.0)), 250.0);
        assert_eq!(paper_white_for(None, Some(120.0)), 120.0);
        assert_eq!(paper_white_for(None, Some(10.0)), 80.0);
        assert_eq!(paper_white_for(None, Some(9000.0)), 500.0);
        assert_eq!(paper_white_for(None, None), 150.0);
    }

    #[test]
    fn windows_sdr_white_level_is_a_multiplier_of_80_nits() {
        assert_eq!(sdr_white_from_raw(1000), Some(80.0));
        assert_eq!(sdr_white_from_raw(2000), Some(160.0));
        assert_eq!(sdr_white_from_raw(2500), Some(200.0));
        assert_eq!(sdr_white_from_raw(0), None);
        assert_eq!(sdr_white_from_raw(100_000), Some(500.0));
    }

    #[test]
    fn a_display_change_is_seen_once() {
        let a = Reading {
            hdr: true,
            min_nits: 0.001,
            max_nits: 1000.0,
            max_full_nits: 600.0,
        };
        assert!(observe("test-display-a", a, 200.0));
        assert!(!observe("test-display-a", a, 200.0));
        assert!(observe("test-display-b", a, 200.0));
        assert!(!observe("test-display-b", a, 200.0));
        assert!(observe("test-display-b", a, 150.0));
        assert!(observe(
            "test-display-b",
            Reading { hdr: false, ..a },
            150.0
        ));
    }

    /// Not a test of the code but of the machine: prints every output and the
    /// numbers the per-display query reads (`cargo test -p victory-gpu --lib
    /// displays -- --ignored --nocapture`).
    #[test]
    #[ignore = "reads the machine's displays"]
    fn displays_on_this_machine() {
        // SAFETY: plain DXGI queries; every object lives through the calls.
        unsafe {
            let Ok(factory) = CreateDXGIFactory1::<IDXGIFactory1>() else {
                return;
            };
            let mut ai = 0u32;
            while let Ok(adapter) = factory.EnumAdapters1(ai) {
                ai += 1;
                let mut oi = 0u32;
                while let Ok(output) = adapter.EnumOutputs(oi) {
                    oi += 1;
                    let Ok(output6) = output.cast::<IDXGIOutput6>() else {
                        continue;
                    };
                    let Ok(desc) = output6.GetDesc1() else {
                        continue;
                    };
                    let name = output_name(&desc);
                    let reading = Reading::of(&desc);
                    println!(
                        "{name}: hdr={} color_space={} min={} max={} max_full={} sdr_white={:?}",
                        reading.hdr,
                        desc.ColorSpace.0,
                        desc.MinLuminance,
                        desc.MaxLuminance,
                        desc.MaxFullFrameLuminance,
                        sdr_white_nits(&name)
                    );
                }
            }
        }
    }
}
