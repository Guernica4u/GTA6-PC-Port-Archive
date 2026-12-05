//! HDR presentation (`VICTORY_HDR=1`): the display's luminance for the
//! title's `XDisplayTryEnableHdrMode`, and the swap chain's colour space
//! from the colour space of the scene plane the title presents.
//!
//! With HDR on, the title passes its interface as an SDR plane (colour space
//! 0) and the scene as an HDR10 plane (colour space 12); the queue shows the
//! scene under the interface, and the composer blends them in PQ.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::core::Interface;

use windows::Win32::Foundation::{HWND, LUID, POINT};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, HMONITOR, MONITOR_DEFAULTTOPRIMARY, MONITORINFO, MONITORINFOEXW, MonitorFromPoint, MonitorFromWindow,
};

use super::{Host, HostList, transition};

/// Whether HDR presentation is asked for (read once): `VICTORY_HDR` (`1`
/// on, `0` off), else what the menu saved (`hdr`), else off.
pub(crate) fn hdr_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| asked(std::env::var("VICTORY_HDR").ok().as_deref(), crate::overlay::saved("hdr").as_deref()))
}

fn asked(variable: Option<&str>, saved: Option<&str>) -> bool {
    match variable.map(str::trim) {
        Some(v) if !v.is_empty() => v != "0",
        _ => saved.is_some_and(|v| v.trim() == "1"),
    }
}

/// The swap chain shows an HDR colour space (PQ or scRGB).
static HDR_ACTIVE: AtomicBool = AtomicBool::new(false);

pub(crate) fn hdr_active() -> bool {
    HDR_ACTIVE.load(Ordering::Relaxed)
}

/// The swap chain shows HDR10 (PQ, BT.2020).
static PQ_ACTIVE: AtomicBool = AtomicBool::new(false);

pub(crate) fn pq_active() -> bool {
    PQ_ACTIVE.load(Ordering::Relaxed)
}

/// The format of the texture frame generation lays the overlay in over a
/// back buffer of `format`. On HDR10 a float one holding PQ values, as the
/// back buffer's 2 bits of alpha band translucent panels and text edges.
pub(crate) fn frame_gen_overlay_format(format: DXGI_FORMAT) -> DXGI_FORMAT {
    if pq_active() && format == DXGI_FORMAT_R10G10B10A2_UNORM {
        DXGI_FORMAT_R16G16B16A16_FLOAT
    } else {
        format
    }
}

/// [`paper_white`] as `f32` bits (0: not asked yet).
static PAPER_WHITE: AtomicU32 = AtomicU32::new(0);

/// How bright SDR content (the game's interface, the overlay) is shown on
/// an HDR output, in nits: Windows' SDR content brightness of the window's
/// display, kept up to date by [`watch_display`]; where Windows does not say,
/// 203 as ITU-R BT.2408 gives it.
pub(crate) fn paper_white() -> f32 {
    match PAPER_WHITE.load(Ordering::Relaxed) {
        0 => 203.0,
        bits => f32::from_bits(bits),
    }
}

/// Asks Windows' SDR content brightness of `monitor` for [`paper_white`].
fn follow_paper_white(monitor: HMONITOR) {
    let nits = sdr_white_level(monitor).and_then(white_level_nits).unwrap_or(203.0);
    if PAPER_WHITE.swap(nits.to_bits(), Ordering::Relaxed) != nits.to_bits() {
        tracing::info!(nits, "HDR: paper white (Windows' SDR content brightness of the display)");
    }
}

/// Nits of Windows' SDR white level, where 1000 is 80 nits.
fn white_level_nits(level: u32) -> Option<f32> {
    (level > 0).then(|| (level as f32 * 0.08).clamp(80.0, 500.0))
}

/// The colour space of the scene plane of the title's last PresentX
/// (`u32::MAX`: none given).
static PLANE_COLOR_SPACE: AtomicU32 = AtomicU32::new(u32::MAX);

pub(crate) fn set_plane_color_space(color_space: Option<u32>) {
    PLANE_COLOR_SPACE.store(color_space.unwrap_or(u32::MAX), Ordering::Relaxed);
}

/// The window the picture is shown in (0: none yet): HDR goes by the display
/// it is on.
static WINDOW: AtomicUsize = AtomicUsize::new(0);

pub(super) fn set_window(hwnd: HWND) {
    WINDOW.store(hwnd.0 as usize, Ordering::Relaxed);
}

/// The display the window is on, else (no window yet) the primary display.
fn window_monitor() -> HMONITOR {
    let hwnd = HWND(WINDOW.load(Ordering::Relaxed) as *mut std::ffi::c_void);
    // SAFETY: plain queries; a window that is gone gives the primary display.
    unsafe {
        if hwnd.is_invalid() {
            MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY)
        } else {
            MonitorFromWindow(hwnd, MONITOR_DEFAULTTOPRIMARY)
        }
    }
}

/// What the window's display says about HDR, as last asked (`None` before
/// the first time); kept up to date by [`watch_display`].
static DISPLAY: std::sync::Mutex<Option<Option<[f32; 3]>>> = std::sync::Mutex::new(None);

/// Host display HDR luminance `[min, max, max_full_frame]` in nits when
/// `VICTORY_HDR=1` and Windows HDR is on for the display the window is on
/// (`IDXGIOutput6::GetDesc1`), with fallbacks. Asked here the first time;
/// after that a thread of its own sees Windows HDR switched or the window
/// moved to another display ([`watch_display`]), and this reads what it found.
pub(crate) fn hdr_display_info() -> Option<[f32; 3]> {
    if !hdr_enabled() {
        return None;
    }
    let mut display = DISPLAY.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(info) = *display {
        return info;
    }
    // SAFETY: a plain factory for asking about displays.
    let info = unsafe { CreateDXGIFactory1::<IDXGIFactory1>() }
        .ok()
        .and_then(|factory| display_info(&factory, window_monitor()));
    *display = Some(info);
    drop(display);
    if info.is_some() {
        follow_paper_white(window_monitor());
    }
    watch_display(info);
    info
}

/// [`hdr_display_info`] from `factory`'s outputs, for the display `monitor`.
fn display_info(factory: &IDXGIFactory1, monitor: HMONITOR) -> Option<[f32; 3]> {
    let Some(d) = output_desc(factory, monitor) else {
        tracing::warn!("HDR: the display could not be asked about HDR; the game renders SDR");
        return None;
    };
    tracing::info!(
        color_space = d.ColorSpace.0,
        min_nits = d.MinLuminance,
        max_nits = d.MaxLuminance,
        max_full_nits = d.MaxFullFrameLuminance,
        on_window = d.Monitor == monitor,
        "HDR display output queried via DXGI"
    );
    if d.ColorSpace != DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020 {
        tracing::warn!(
            color_space = d.ColorSpace.0,
            "HDR: the display is not in HDR (turn on HDR in Windows for it); the game renders SDR"
        );
        return None;
    }
    Some(luminance([d.MinLuminance, d.MaxLuminance, d.MaxFullFrameLuminance]))
}

/// Starts, once, a thread that looks every second whether Windows HDR was
/// switched or the display changed (the factory is no longer current: DXGI
/// keeps what it first saw of the outputs) or the window moved to another
/// display, and then asks again ([`display_info`]). `first` is what was found
/// before it. With the display in HDR it also asks its SDR content brightness
/// ([`follow_paper_white`]), which changes neither. The frame never waits.
fn watch_display(first: Option<[f32; 3]>) {
    static STARTED: AtomicBool = AtomicBool::new(false);
    if STARTED.swap(true, Ordering::Relaxed) {
        return;
    }
    let watched = std::thread::Builder::new().name("hdr display watch".into()).spawn(move || {
        let mut info = first;
        let mut seen: Option<(IDXGIFactory1, usize)> = None;
        loop {
            std::thread::sleep(std::time::Duration::from_secs(1));
            let monitor = window_monitor();
            let same = seen.as_ref().is_some_and(|(factory, on)| {
                // SAFETY: our own factory.
                unsafe { factory.IsCurrent() }.as_bool() && *on == monitor.0 as usize
            });
            if !same {
                // SAFETY: as in `hdr_display_info`.
                let Ok(factory) = (unsafe { CreateDXGIFactory1::<IDXGIFactory1>() }) else { continue };
                let found = display_info(&factory, monitor);
                if found != info {
                    tracing::info!(before = ?info, now = ?found, "HDR: the display changed (Windows HDR switched or the window moved)");
                    info = found;
                    *DISPLAY.lock().unwrap_or_else(|e| e.into_inner()) = Some(found);
                }
                seen = Some((factory, monitor.0 as usize));
            }
            if info.is_some() {
                follow_paper_white(monitor);
            }
        }
    });
    if let Err(e) = watched {
        tracing::warn!(error = %e, "HDR: no thread to watch the display; a change in Windows applies on the next start");
    }
}

/// The swap chain refused HDR10 (PQ) once this run.
static PQ_REFUSED: AtomicBool = AtomicBool::new(false);

/// Whether the swap chain refused HDR10 (and has not taken it since).
pub(crate) fn pq_refused() -> bool {
    PQ_REFUSED.load(Ordering::Relaxed)
}

/// What the title is told for `XDisplayTryEnableHdrMode`: the display's
/// luminance ([`hdr_display_info`]) while HDR can be shown, `None` once the
/// swap chain refused HDR10.
pub fn hdr_mode() -> Option<[f32; 3]> {
    hdr_display_info().filter(|_| !PQ_REFUSED.load(Ordering::Relaxed))
}

/// `[min, max, max_full_frame]` as the display reports them, with values it
/// leaves out or gets wrong replaced.
fn luminance([min, max, max_full]: [f32; 3]) -> [f32; 3] {
    let min = if min > 0.0 && min.is_finite() { min } else { 0.001 };
    let max = if max > 100.0 && max.is_finite() { max } else { 1000.0 };
    let max_full = if max_full > 100.0 && max_full.is_finite() { max_full } else { max };
    [min, max, max_full]
}

/// The DXGI description of the display `monitor` (the window's), among the
/// outputs of every card: the monitor may be on the CPU's graphics while the
/// card draws, or on a laptop's other card. Where none is it, the first in
/// HDR, else the first ([`pick_output`]).
fn output_desc(factory: &IDXGIFactory1, monitor: HMONITOR) -> Option<DXGI_OUTPUT_DESC1> {
    let mut all = Vec::new();
    // SAFETY: DXGI calls on interfaces we own.
    unsafe {
        for a in 0.. {
            let Ok(adapter) = factory.EnumAdapters1(a) else { break };
            for o in 0.. {
                let Ok(output) = adapter.EnumOutputs(o) else { break };
                all.extend(desc1(&output));
            }
        }
    }
    let picked = pick_output(&all, |d| d.Monitor == monitor, |d| d.ColorSpace == DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020)?;
    Some(all[picked])
}

/// `IDXGIOutput6::GetDesc1` of an output.
fn desc1(output: &IDXGIOutput) -> Option<DXGI_OUTPUT_DESC1> {
    // SAFETY: a live output.
    unsafe { output.cast::<IDXGIOutput6>().ok()?.GetDesc1().ok() }
}

/// Which of the displays to go by: the window's, else the first in HDR,
/// else the first.
fn pick_output<T>(all: &[T], on_window: impl Fn(&T) -> bool, hdr: impl Fn(&T) -> bool) -> Option<usize> {
    all.iter().position(on_window).or_else(|| all.iter().position(hdr)).or((!all.is_empty()).then_some(0))
}

/// What the display can do and does about HDR, for the overlay and the
/// launcher's settings.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DisplayHdr {
    /// Windows HDR is on for it; its peak in nits.
    On(u32),
    /// It can do HDR, but HDR is off in Windows.
    Off,
    /// It cannot do HDR.
    Unable,
    /// Windows did not say.
    Unknown,
}

/// What the window's display can do and does about HDR: Windows'
/// advanced colour state of the display (`DisplayConfigGetDeviceInfo`, live,
/// where DXGI's colour space keeps what it was when it was first asked), and
/// its peak from DXGI. What was last found: Windows is asked on a thread of
/// its own, again at most every 2 seconds, so a change in Windows shows while
/// the menu is open and the frame does not wait for it.
pub(crate) fn display_hdr() -> DisplayHdr {
    static LAST: std::sync::Mutex<(Option<std::time::Instant>, DisplayHdr)> =
        std::sync::Mutex::new((None, DisplayHdr::Unknown));
    static ASKING: AtomicBool = AtomicBool::new(false);
    let (at, state) = *LAST.lock().unwrap_or_else(|e| e.into_inner());
    let stale = at.is_none_or(|at| at.elapsed() >= std::time::Duration::from_secs(2));
    if stale && !ASKING.swap(true, Ordering::AcqRel) {
        let asked = std::thread::Builder::new().name("hdr display".into()).spawn(|| {
            let state = ask_display_hdr();
            *LAST.lock().unwrap_or_else(|e| e.into_inner()) = (Some(std::time::Instant::now()), state);
            ASKING.store(false, Ordering::Release);
        });
        if asked.is_err() {
            ASKING.store(false, Ordering::Release);
        }
    }
    state
}

/// [`display_hdr`] asked now, on the caller's thread: for the launcher's
/// settings, before the game has a window (the primary display).
pub fn display_hdr_now() -> DisplayHdr {
    ask_display_hdr()
}

fn ask_display_hdr() -> DisplayHdr {
    use windows::Win32::Devices::Display::*;
    // SAFETY: a plain factory for asking about displays.
    let Ok(factory) = (unsafe { CreateDXGIFactory1::<IDXGIFactory1>() }) else { return DisplayHdr::Unknown };
    let Some(desc) = output_desc(&factory, window_monitor()) else { return DisplayHdr::Unknown };
    let Some((adapter, id)) = display_target(&desc.DeviceName) else { return DisplayHdr::Unknown };
    let mut colour = DISPLAYCONFIG_GET_ADVANCED_COLOR_INFO::default();
    colour.header.r#type = DISPLAYCONFIG_DEVICE_INFO_GET_ADVANCED_COLOR_INFO;
    colour.header.size = size_of::<DISPLAYCONFIG_GET_ADVANCED_COLOR_INFO>() as u32;
    colour.header.adapterId = adapter;
    colour.header.id = id;
    // SAFETY: a request of its own size.
    if unsafe { DisplayConfigGetDeviceInfo(&mut colour.header) } != 0 {
        return DisplayHdr::Unknown;
    }
    // SAFETY: the union's only member.
    let bits = unsafe { colour.Anonymous.Anonymous._bitfield };
    advanced_colour(bits, desc.MaxLuminance)
}

/// Windows' SDR white level of `monitor` (`DisplayConfigGetDeviceInfo`,
/// live): the SDR content brightness slider, where 1000 is 80 nits.
fn sdr_white_level(monitor: HMONITOR) -> Option<u32> {
    use windows::Win32::Devices::Display::*;
    let mut info = MONITORINFOEXW::default();
    info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
    // SAFETY: a structure of the size it says.
    if !unsafe { GetMonitorInfoW(monitor, (&raw mut info).cast::<MONITORINFO>()) }.as_bool() {
        return None;
    }
    let (adapter, id) = display_target(&info.szDevice)?;
    let mut white = DISPLAYCONFIG_SDR_WHITE_LEVEL::default();
    white.header.r#type = DISPLAYCONFIG_DEVICE_INFO_GET_SDR_WHITE_LEVEL;
    white.header.size = size_of::<DISPLAYCONFIG_SDR_WHITE_LEVEL>() as u32;
    white.header.adapterId = adapter;
    white.header.id = id;
    // SAFETY: a request of its own size.
    (unsafe { DisplayConfigGetDeviceInfo(&mut white.header) } == 0).then_some(white.SDRWhiteLevel)
}

/// The display config target (adapter, id) of the active display with GDI
/// name `device` (`\\.\DISPLAY1`).
fn display_target(device: &[u16]) -> Option<(LUID, u32)> {
    use windows::Win32::Devices::Display::*;
    let name = |n: &[u16]| n[..n.iter().position(|&c| c == 0).unwrap_or(n.len())].to_vec();
    let wanted = name(device);
    let (mut paths, mut modes) = (0u32, 0u32);
    // SAFETY: counts into our own integers.
    unsafe { GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut paths, &mut modes) }.ok().ok()?;
    let mut path = vec![DISPLAYCONFIG_PATH_INFO::default(); paths as usize];
    let mut mode = vec![DISPLAYCONFIG_MODE_INFO::default(); modes as usize];
    // SAFETY: arrays of the sizes asked for, and their lengths.
    unsafe { QueryDisplayConfig(QDC_ONLY_ACTIVE_PATHS, &mut paths, path.as_mut_ptr(), &mut modes, mode.as_mut_ptr(), None) }
        .ok()
        .ok()?;
    path[..paths as usize].iter().find_map(|p| {
        let mut source = DISPLAYCONFIG_SOURCE_DEVICE_NAME::default();
        source.header.r#type = DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME;
        source.header.size = size_of::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>() as u32;
        source.header.adapterId = p.sourceInfo.adapterId;
        source.header.id = p.sourceInfo.id;
        // SAFETY: a request of its own size.
        let found = unsafe { DisplayConfigGetDeviceInfo(&mut source.header) } == 0 && name(&source.viewGdiDeviceName) == wanted;
        found.then_some((p.targetInfo.adapterId, p.targetInfo.id))
    })
}

/// [`DisplayHdr`] from the advanced colour bits: bit 0 supported, 1
/// enabled, 2 wide colour enforced (Windows' colour management on an SDR
/// display, not HDR).
fn advanced_colour(bits: u32, peak: f32) -> DisplayHdr {
    let (supported, enabled, wide_only) = (bits & 1 != 0, bits & 2 != 0, bits & 4 != 0);
    match (supported, enabled && !wide_only) {
        (_, true) => DisplayHdr::On(peak.max(0.0).round() as u32),
        (true, false) => DisplayHdr::Off,
        (false, false) => DisplayHdr::Unable,
    }
}

/// The colour space for a swap chain of `format` showing a plane in
/// `plane_color_space`: HDR10 (PQ, BT.2020) or scRGB only with
/// `VICTORY_HDR=1` on a display in HDR.
fn target_color_space(format: DXGI_FORMAT, plane_color_space: Option<u32>) -> DXGI_COLOR_SPACE_TYPE {
    if hdr_display_info().is_none() {
        return DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709;
    }
    static LAST: AtomicU64 = AtomicU64::new(u64::MAX);
    let key = ((format.0 as u64) << 32) | u64::from(plane_color_space.unwrap_or(u32::MAX));
    if LAST.swap(key, Ordering::Relaxed) != key {
        tracing::info!(format = format.0, plane_color_space = ?plane_color_space, "HDR present color space observation");
    }
    color_space_for(format, plane_color_space)
}

/// [`target_color_space`] on a display in HDR.
fn color_space_for(format: DXGI_FORMAT, plane_color_space: Option<u32>) -> DXGI_COLOR_SPACE_TYPE {
    if plane_color_space == Some(DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020.0 as u32)
        || (format == DXGI_FORMAT_R10G10B10A2_UNORM && plane_color_space != Some(0))
    {
        DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020
    } else if plane_color_space == Some(DXGI_COLOR_SPACE_RGB_FULL_G10_NONE_P709.0 as u32)
        || (format == DXGI_FORMAT_R16G16B16A16_FLOAT && plane_color_space != Some(0))
    {
        DXGI_COLOR_SPACE_RGB_FULL_G10_NONE_P709
    } else {
        DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709
    }
}

/// Whether a plane's colour space is HDR: PQ (12, G2084 BT.2020) or scRGB
/// (1, G10 BT.709).
pub(crate) fn is_hdr_color_space(color_space: Option<u32>) -> bool {
    matches!(color_space, Some(12 | 1))
}

/// The swap chain format for a scene of `format` with the interface plane
/// composed over it: HDR10 for a 10-bit scene on an HDR output, else 8-bit.
pub(crate) fn composed_format(format: DXGI_FORMAT) -> DXGI_FORMAT {
    let plane_color_space = Some(PLANE_COLOR_SPACE.load(Ordering::Relaxed)).filter(|&c| c != u32::MAX);
    if format == DXGI_FORMAT_R10G10B10A2_UNORM
        && target_color_space(format, plane_color_space) == DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020
    {
        DXGI_FORMAT_R10G10B10A2_UNORM
    } else {
        DXGI_FORMAT_R8G8B8A8_UNORM
    }
}

/// The composer's output mode for a back buffer of `format`: 1 for HDR10
/// (PQ), 2 for a PQ scene on an output that does not show HDR (tone mapped
/// to SDR), else 0.
pub(crate) fn compose_mode(format: DXGI_FORMAT) -> u32 {
    let scene_pq = PLANE_COLOR_SPACE.load(Ordering::Relaxed) == DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020.0 as u32;
    match (hdr_active(), format == DXGI_FORMAT_R10G10B10A2_UNORM, scene_pq) {
        (true, true, _) => 1,
        (false, _, true) => 2,
        _ => 0,
    }
}

/// The colour space set on a swap chain, and one it refused (not asked
/// again until it wants another).
#[derive(Clone, Copy, Debug)]
pub(super) struct SwapColor {
    set: DXGI_COLOR_SPACE_TYPE,
    refused: Option<DXGI_COLOR_SPACE_TYPE>,
}

/// The colour space a new swap chain is in (SDR), and no HDR shown until one
/// is set on it.
pub(super) fn new_swap_chain() -> SwapColor {
    HDR_ACTIVE.store(false, Ordering::Relaxed);
    PQ_ACTIVE.store(false, Ordering::Relaxed);
    SwapColor { set: DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709, refused: None }
}

/// Sets the colour space of `swap_chain` (of `format`, now in `color`) for
/// the scene plane last presented, when it differs. One the swap chain
/// cannot present, or refuses, is not asked for again until another is
/// wanted; the picture stays as it is (a PQ scene composed is tone mapped to
/// SDR, [`compose_mode`]).
pub(super) fn show_color_space(swap_chain: &IDXGISwapChain3, color: &mut SwapColor, format: DXGI_FORMAT, frame: u64) {
    let plane_color_space = Some(PLANE_COLOR_SPACE.load(Ordering::Relaxed)).filter(|&c| c != u32::MAX);
    let want = target_color_space(format, plane_color_space);
    if color.set == want || color.refused == Some(want) {
        return;
    }
    // SAFETY: our live swap chain.
    let support = unsafe { swap_chain.CheckColorSpaceSupport(want) }.unwrap_or(0);
    let refused = if support & DXGI_SWAP_CHAIN_COLOR_SPACE_SUPPORT_FLAG_PRESENT.0 as u32 == 0 {
        Some("the swap chain cannot present it".to_owned())
    } else {
        // SAFETY: as above.
        unsafe { swap_chain.SetColorSpace1(want) }.err().map(|e| e.to_string())
    };
    if let Some(why) = refused {
        tracing::warn!(
            why,
            color_space = want.0,
            format = format.0,
            support,
            frame,
            "swap chain color space not set; not asked again until another is wanted"
        );
        color.refused = Some(want);
        if want == DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020 {
            PQ_REFUSED.store(true, Ordering::Relaxed);
        }
        return;
    }
    HDR_ACTIVE.store(
        want == DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020 || want == DXGI_COLOR_SPACE_RGB_FULL_G10_NONE_P709,
        Ordering::Relaxed,
    );
    PQ_ACTIVE.store(want == DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020, Ordering::Relaxed);
    if want == DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020 {
        PQ_REFUSED.store(false, Ordering::Relaxed);
    }
    tracing::info!(color_space = want.0, format = format.0, support, frame, "swap chain color space set");
    *color = SwapColor { set: want, refused: None };
}

/// The overlay on an HDR10 back buffer, blended in linear light as the
/// title's interface is ([`crate::compose`]): drawn into a texture of its
/// own, then composed over a copy of the back buffer.
#[derive(Default)]
pub(super) struct Overlay {
    size: (u32, u32),
    ui: Option<ID3D12Resource>,
    scene: Option<ID3D12Resource>,
    composer: Option<crate::compose::Composer>,
    failed: bool,
}

const OVERLAY_FORMAT: DXGI_FORMAT = DXGI_FORMAT_R8G8B8A8_UNORM;
const READ: D3D12_RESOURCE_STATES = D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE;

impl Overlay {
    /// Draws the overlay onto `back` (HDR10, of `size`, in the copy
    /// destination state and left in it), in `list` of presenter slot
    /// `slot`. `draw` records the overlay onto a texture (of that format, in
    /// that state and left in it, cleared first) and says whether anything
    /// was drawn. False where this cannot be done: the overlay is then to be
    /// drawn onto `back` as it is.
    pub(super) fn draw(
        &mut self,
        host: &Host,
        slot: usize,
        list: &HostList,
        back: &ID3D12Resource,
        size: (u32, u32),
        draw: impl FnOnce(&ID3D12Resource, DXGI_FORMAT, D3D12_RESOURCE_STATES) -> bool,
    ) -> bool {
        if self.failed {
            return false;
        }
        if let Err(e) = self.make(host, size) {
            tracing::warn!(error = %e, "HDR: the overlay's textures not made; it is drawn onto the picture as it is");
            self.failed = true;
            return false;
        }
        let (Some(ui), Some(scene), Some(composer)) = (&self.ui, &self.scene, self.composer.as_mut()) else {
            return false;
        };
        list.keep(ui);
        list.keep(scene);
        if !draw(ui, OVERLAY_FORMAT, READ) {
            return true;
        }
        let l = &list.list;
        // SAFETY: an open list; `back` is in the copy destination state, our
        // textures in READ, and each goes back to it.
        unsafe {
            l.ResourceBarrier(&[
                transition(back, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_COPY_SOURCE),
                transition(scene, READ, D3D12_RESOURCE_STATE_COPY_DEST),
            ]);
            l.CopyResource(scene, back);
            l.ResourceBarrier(&[
                transition(scene, D3D12_RESOURCE_STATE_COPY_DEST, READ),
                transition(back, D3D12_RESOURCE_STATE_COPY_SOURCE, D3D12_RESOURCE_STATE_RENDER_TARGET),
            ]);
        }
        let composed =
            composer.record(host, slot, l, [(scene, DXGI_FORMAT_R10G10B10A2_UNORM), (ui, OVERLAY_FORMAT)], back, size);
        // SAFETY: as above.
        unsafe {
            l.ResourceBarrier(&[transition(back, D3D12_RESOURCE_STATE_RENDER_TARGET, D3D12_RESOURCE_STATE_COPY_DEST)]);
        }
        if let Err(e) = composed {
            tracing::warn!(error = %e, "HDR: the overlay not composed; it is drawn onto the picture as it is from now on");
            self.failed = true;
        }
        true
    }

    /// The textures for `size` and the composer, made where missing.
    fn make(&mut self, host: &Host, size: (u32, u32)) -> windows::core::Result<()> {
        if self.size != size {
            (self.ui, self.scene, self.size) = (None, None, size);
        }
        if self.ui.is_none() {
            self.ui = Some(texture(host, size, OVERLAY_FORMAT, D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET)?);
        }
        if self.scene.is_none() {
            self.scene = Some(texture(host, size, DXGI_FORMAT_R10G10B10A2_UNORM, D3D12_RESOURCE_FLAG_NONE)?);
        }
        if self.composer.is_none() {
            self.composer = Some(crate::compose::Composer::new(host, DXGI_FORMAT_R10G10B10A2_UNORM)?);
        }
        Ok(())
    }
}

/// A texture of ours of that size and format, in READ.
fn texture(
    host: &Host,
    (width, height): (u32, u32),
    format: DXGI_FORMAT,
    flags: D3D12_RESOURCE_FLAGS,
) -> windows::core::Result<ID3D12Resource> {
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
        Width: u64::from(width),
        Height: height,
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: format,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Flags: flags,
        ..Default::default()
    };
    let mut made: Option<ID3D12Resource> = None;
    // SAFETY: a valid device and texture description; the out pointer is ours.
    unsafe {
        host.device.CreateCommittedResource(
            &D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() },
            D3D12_HEAP_FLAG_NONE,
            &desc,
            READ,
            None,
            &mut made,
        )?;
    }
    made.ok_or_else(windows::core::Error::empty)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A half transparent black overlay over paper white on an HDR10 back
    /// buffer halves the light (about 101 nits, code 521), where a blend of
    /// the PQ signal would halve the code (297).
    #[cfg(feature = "diagnostics")]
    #[test]
    fn the_overlay_is_blended_in_linear_light_on_the_card() {
        let Some(host) = crate::host::host() else {
            eprintln!("skipping the HDR overlay readback: no D3D12 device");
            return;
        };
        let format = DXGI_FORMAT_R10G10B10A2_UNORM;
        let back = texture(host, (2, 1), format, D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET).unwrap();
        let list = host.new_list().unwrap();
        let cmds = &list.list;
        let white = 594.0 / 1023.0;
        // SAFETY: an open list and our own textures in the states named.
        unsafe {
            cmds.ResourceBarrier(&[transition(&back, READ, D3D12_RESOURCE_STATE_RENDER_TARGET)]);
            cmds.ClearRenderTargetView(host.rtv(Some(&back), None), &[white, white, white, 1.0], None);
            cmds.ResourceBarrier(&[transition(&back, D3D12_RESOURCE_STATE_RENDER_TARGET, D3D12_RESOURCE_STATE_COPY_DEST)]);
        }
        HDR_ACTIVE.store(true, Ordering::Relaxed);
        let mut overlay = Overlay::default();
        let drawn = overlay.draw(host, 0, &list, &back, (2, 1), |ui, _, held| {
            // SAFETY: as above.
            unsafe {
                cmds.ResourceBarrier(&[transition(ui, held, D3D12_RESOURCE_STATE_RENDER_TARGET)]);
                cmds.ClearRenderTargetView(host.rtv(Some(ui), None), &[0.0, 0.0, 0.0, 0.5], None);
                cmds.ResourceBarrier(&[transition(ui, D3D12_RESOURCE_STATE_RENDER_TARGET, held)]);
            }
            true
        });
        HDR_ACTIVE.store(false, Ordering::Relaxed);
        assert!(drawn);
        // SAFETY: as above; the readback buffer is mapped after the list ran.
        unsafe {
            cmds.ResourceBarrier(&[transition(&back, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_COPY_SOURCE)]);
            let (buffer, footprint) = crate::capture::read_back(&host.device, cmds, &back).unwrap();
            list.close();
            host.execute(&[&list]);
            host.device.GetDeviceRemovedReason().unwrap();
            let mut mapped = std::ptr::null_mut();
            buffer.Map(0, None, Some(&mut mapped)).unwrap();
            let word = mapped.cast::<u8>().add(footprint.Offset as usize).cast::<u32>().read_unaligned();
            buffer.Unmap(0, None);
            let expected = (pq_encode(203.0 / 2.0) * 1023.0).round() as u32;
            for channel in [word & 1023, (word >> 10) & 1023, (word >> 20) & 1023] {
                assert!(channel.abs_diff(expected) <= 2, "channel {channel}, expected about {expected} ({word:#x})");
            }
        }
    }

    #[test]
    fn the_windows_display_is_picked_then_one_in_hdr_then_the_first() {
        // (Whether on the window's display, whether in HDR.)
        let pick = |all: &[(bool, bool)]| pick_output(all, |d| d.0, |d| d.1);
        assert_eq!(pick(&[(false, true), (true, false)]), Some(1));
        assert_eq!(pick(&[(false, false), (false, true), (false, true)]), Some(1));
        assert_eq!(pick(&[(false, false), (false, false)]), Some(0));
        assert_eq!(pick(&[]), None);
    }

    #[test]
    fn windows_advanced_colour_bits_say_what_the_display_does() {
        assert_eq!(advanced_colour(0b011, 999.6), DisplayHdr::On(1000));
        assert_eq!(advanced_colour(0b001, 1000.0), DisplayHdr::Off);
        assert_eq!(advanced_colour(0b111, 1000.0), DisplayHdr::Off);
        assert_eq!(advanced_colour(0b110, 1000.0), DisplayHdr::Unable);
        assert_eq!(advanced_colour(0, 1000.0), DisplayHdr::Unable);
    }

    #[test]
    fn the_variable_goes_before_what_the_menu_saved() {
        assert!(asked(Some("1"), None));
        assert!(!asked(Some("0"), Some("1")));
        assert!(asked(None, Some("1")));
        assert!(asked(Some(""), Some("1")));
        assert!(!asked(None, Some("0")));
        assert!(!asked(None, None));
    }

    #[test]
    fn the_windows_white_level_is_80_nits_a_thousand() {
        assert_eq!(white_level_nits(1000), Some(80.0));
        assert_eq!(white_level_nits(2500), Some(200.0));
        assert_eq!(white_level_nits(6000), Some(480.0));
        assert_eq!(white_level_nits(9000), Some(500.0));
        assert_eq!(white_level_nits(0), None);
    }

    #[test]
    fn missing_luminance_gets_a_fallback() {
        assert_eq!(luminance([0.0, 0.0, f32::NAN]), [0.001, 1000.0, 1000.0]);
        assert_eq!(luminance([0.05, 800.0, 400.0]), [0.05, 800.0, 400.0]);
    }

    #[test]
    fn the_scene_plane_picks_the_colour_space() {
        let pq = DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020;
        let sdr = DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709;
        assert_eq!(color_space_for(DXGI_FORMAT_R10G10B10A2_UNORM, Some(12)), pq);
        assert_eq!(color_space_for(DXGI_FORMAT_R10G10B10A2_UNORM, None), pq);
        assert_eq!(color_space_for(DXGI_FORMAT_R10G10B10A2_UNORM, Some(0)), sdr);
        assert_eq!(color_space_for(DXGI_FORMAT_R8G8B8A8_UNORM, Some(0)), sdr);
        assert_eq!(color_space_for(DXGI_FORMAT_R16G16B16A16_FLOAT, None), DXGI_COLOR_SPACE_RGB_FULL_G10_NONE_P709);
        assert!(is_hdr_color_space(Some(12)) && is_hdr_color_space(Some(1)));
        assert!(!is_hdr_color_space(Some(0)) && !is_hdr_color_space(None));
    }

    /// SMPTE ST 2084's constants, written as the standard writes them.
    const PQ_M1: f64 = 2610.0 / 16384.0;
    const PQ_M2: f64 = 2523.0 / 4096.0 * 128.0;
    const PQ_C1: f64 = 3424.0 / 4096.0;
    const PQ_C2: f64 = 2413.0 / 4096.0 * 32.0;
    const PQ_C3: f64 = 2392.0 / 4096.0 * 32.0;

    /// Linear BT.709 to linear BT.2020, rows applied to a column (r, g, b);
    /// the shaders carry the same seven digits.
    const P709_TO_P2020: [[f64; 3]; 3] = [
        [0.6274039, 0.3292830, 0.0433131],
        [0.0690973, 0.9195404, 0.0113623],
        [0.0163914, 0.0880133, 0.8955953],
    ];

    /// Linear BT.2020 to linear BT.709, the inverse of [`P709_TO_P2020`].
    const P2020_TO_P709: [[f64; 3]; 3] = [
        [1.6604910, -0.5876411, -0.0728499],
        [-0.1245505, 1.1328999, -0.0083494],
        [-0.0181508, -0.1005789, 1.1187297],
    ];

    /// SMPTE ST 2084 inverse EOTF: nits (0 to 10000) to the 0 to 1 PQ signal.
    fn pq_encode(nits: f64) -> f64 {
        let y = if nits.is_finite() { nits.clamp(0.0, 10000.0) / 10000.0 } else { 0.0 };
        let p = y.powf(PQ_M1);
        ((PQ_C1 + PQ_C2 * p) / (1.0 + PQ_C3 * p)).powf(PQ_M2)
    }

    /// SMPTE ST 2084, table values: nits and the 10-bit full range code.
    #[test]
    fn pq_matches_st_2084() {
        for (nits, code) in [(80.0, 497), (100.0, 520), (203.0, 594), (400.0, 668), (1000.0, 769), (10000.0, 1023)] {
            assert_eq!((pq_encode(nits) * 1023.0).round() as u32, code, "{nits} nits");
        }
        assert!((pq_encode(100.0) - 0.508078).abs() < 2e-6);
        assert!((pq_encode(1000.0) - 0.751827).abs() < 2e-6);
        assert!(pq_encode(0.0) < 1e-5);
    }

    /// CIE xy of the primaries (red, green, blue) as BT.709 and BT.2020 give
    /// them, and of D65.
    const XY_709: [[f64; 2]; 3] = [[0.64, 0.33], [0.30, 0.60], [0.15, 0.06]];
    const XY_2020: [[f64; 2]; 3] = [[0.708, 0.292], [0.170, 0.797], [0.131, 0.046]];
    const XY_D65: [f64; 2] = [0.3127, 0.3290];

    type M3 = [[f64; 3]; 3];

    fn mul(a: &M3, b: &M3) -> M3 {
        std::array::from_fn(|r| std::array::from_fn(|c| (0..3).map(|k| a[r][k] * b[k][c]).sum()))
    }

    fn inverse(m: &M3) -> M3 {
        let [[a, b, c], [d, e, f], [g, h, i]] = *m;
        let det = a * (e * i - f * h) - b * (d * i - f * g) + c * (d * h - e * g);
        [
            [(e * i - f * h) / det, (c * h - b * i) / det, (b * f - c * e) / det],
            [(f * g - d * i) / det, (a * i - c * g) / det, (c * d - a * f) / det],
            [(d * h - e * g) / det, (b * g - a * h) / det, (a * e - b * d) / det],
        ]
    }

    /// Linear RGB of the given primaries to CIE XYZ, white at D65 with Y = 1.
    fn to_xyz(primaries: &[[f64; 2]; 3]) -> M3 {
        let xyz = |[x, y]: [f64; 2]| [x / y, 1.0, (1.0 - x - y) / y];
        let columns = primaries.map(xyz);
        let unscaled: M3 = std::array::from_fn(|r| std::array::from_fn(|c| columns[c][r]));
        let white = xyz(XY_D65);
        let inv = inverse(&unscaled);
        let scale: [f64; 3] = std::array::from_fn(|r| (0..3).map(|c| inv[r][c] * white[c]).sum());
        std::array::from_fn(|r| std::array::from_fn(|c| unscaled[r][c] * scale[c]))
    }

    #[test]
    fn the_gamut_matrix_follows_from_the_primaries() {
        let up = mul(&inverse(&to_xyz(&XY_2020)), &to_xyz(&XY_709));
        for r in 0..3 {
            for c in 0..3 {
                assert!((up[r][c] - P709_TO_P2020[r][c]).abs() < 5e-7, "[{r}][{c}]");
            }
            assert!((P709_TO_P2020[r].iter().sum::<f64>() - 1.0).abs() < 1e-6, "white stays white");
        }
        let down = mul(&inverse(&to_xyz(&XY_709)), &to_xyz(&XY_2020));
        for r in 0..3 {
            for c in 0..3 {
                assert!((down[r][c] - P2020_TO_P709[r][c]).abs() < 5e-7, "down [{r}][{c}]");
            }
        }
    }

    /// The shaders carry the matrix's seven digits and the curve's constants.
    #[test]
    fn the_shaders_carry_the_same_numbers() {
        let rows = P709_TO_P2020.map(|row| row.map(|v| format!("{v:.7}")).join(", "));
        let down = P2020_TO_P709.map(|row| row.map(|v| format!("{v:.7}")).join(", "));
        for row in &down {
            assert!(crate::compose::SOURCE.contains(row.as_str()), "compose lost the matrix row {row}");
        }
        for (name, source) in [("compose", crate::compose::SOURCE), ("overlay", crate::overlay::paint::SOURCE)] {
            for row in &rows {
                assert!(source.contains(row.as_str()), "{name} lost the matrix row {row}");
            }
            for (constant, value) in [("PQ_M1", PQ_M1), ("PQ_M2", PQ_M2), ("PQ_C1", PQ_C1), ("PQ_C2", PQ_C2), ("PQ_C3", PQ_C3)] {
                assert!(source.contains(&format!("{constant} = {value}")), "{name} lost {constant} = {value}");
            }
        }
    }
}
