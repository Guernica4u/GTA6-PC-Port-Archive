//! HDR presentation (`VICTORY_HDR=1`): the display's luminance for the
//! title's `XDisplayTryEnableHdrMode`, and the swap chain's colour space
//! from the colour space of the scene plane the title presents.
//!
//! With HDR on, the title passes its interface as an SDR plane (colour space
//! 0) and the scene as an HDR10 plane (colour space 12); the queue shows the
//! scene under the interface.

use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::core::Interface;

use super::host;

/// Whether HDR presentation is asked for (`VICTORY_HDR=1`).
pub(crate) fn hdr_enabled() -> bool {
    crate::switch::on("VICTORY_HDR")
}

/// The colour space of the scene plane of the title's last PresentX
/// (`u32::MAX`: none given).
static PLANE_COLOR_SPACE: AtomicU32 = AtomicU32::new(u32::MAX);

pub(crate) fn set_plane_color_space(color_space: Option<u32>) {
    PLANE_COLOR_SPACE.store(color_space.unwrap_or(u32::MAX), Ordering::Relaxed);
}

/// Host display HDR luminance `[min, max, max_full_frame]` in nits when
/// `VICTORY_HDR=1` and Windows HDR is on for the display
/// (`IDXGIOutput6::GetDesc1`), with fallbacks and an optional
/// `VICTORY_HDR_MAX_NITS` override.
pub fn hdr_display_info() -> Option<[f32; 3]> {
    static INFO: std::sync::OnceLock<Option<[f32; 3]>> = std::sync::OnceLock::new();
    *INFO.get_or_init(|| {
        if !hdr_enabled() {
            return None;
        }
        let Some(d) = output_desc() else {
            tracing::warn!("HDR: the display could not be asked about HDR; the game renders SDR");
            return None;
        };
        tracing::info!(
            color_space = d.ColorSpace.0,
            min_nits = d.MinLuminance,
            max_nits = d.MaxLuminance,
            max_full_nits = d.MaxFullFrameLuminance,
            "HDR display output queried via DXGI"
        );
        if d.ColorSpace != DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020 {
            tracing::warn!(
                color_space = d.ColorSpace.0,
                "HDR: the display is not in HDR (turn on HDR in Windows for it); the game renders SDR"
            );
            return None;
        }
        let override_max = std::env::var("VICTORY_HDR_MAX_NITS")
            .ok()
            .and_then(|v| v.trim().parse::<f32>().ok())
            .map(|n| n.clamp(200.0, 10_000.0));
        Some(luminance([d.MinLuminance, d.MaxLuminance, d.MaxFullFrameLuminance], override_max))
    })
}

/// `[min, max, max_full_frame]` as the display reports them, with values it
/// leaves out or gets wrong replaced, and `override_max` over its peak.
fn luminance([min, max, max_full]: [f32; 3], override_max: Option<f32>) -> [f32; 3] {
    let min = if min > 0.0 && min.is_finite() { min } else { 0.001 };
    let mut max = if max > 100.0 && max.is_finite() { max } else { 1000.0 };
    let mut max_full = if max_full > 100.0 && max_full.is_finite() { max_full } else { max };
    if let Some(n) = override_max {
        max = n;
        max_full = max_full.min(n);
    }
    [min, max, max_full]
}

/// The first output's DXGI description: of the card we run on, or before
/// there is one, of the first card. A card with no display of its own (the
/// monitor on the CPU's graphics while the card draws, or a laptop's hybrid
/// graphics) asks the displays of every card, one in HDR first
/// ([`pick_output`]).
fn output_desc() -> Option<DXGI_OUTPUT_DESC1> {
    // SAFETY: DXGI calls on interfaces we own.
    unsafe {
        let own = host().and_then(|h| h.adapter.as_ref()).map(|adapter| adapter.EnumOutputs(0));
        if let Some(Ok(output)) = &own
            && let Some(d) = desc1(output)
        {
            return Some(d);
        }
        let factory: IDXGIFactory1 = CreateDXGIFactory1().ok()?;
        let mut all = Vec::new();
        for a in 0.. {
            let Ok(adapter) = factory.EnumAdapters1(a) else { break };
            for o in 0.. {
                let Ok(output) = adapter.EnumOutputs(o) else { break };
                all.extend(desc1(&output));
            }
        }
        let picked = pick_output(&all, |d| d.ColorSpace == DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020)?;
        if own.is_some() {
            tracing::info!(displays = all.len(), "HDR: the card we draw on has no display of its own; asked the displays of every card");
        }
        Some(all[picked])
    }
}

/// `IDXGIOutput6::GetDesc1` of an output.
fn desc1(output: &IDXGIOutput) -> Option<DXGI_OUTPUT_DESC1> {
    // SAFETY: a live output.
    unsafe { output.cast::<IDXGIOutput6>().ok()?.GetDesc1().ok() }
}

/// Which of the displays to go by: the first in HDR, else the first.
fn pick_output<T>(all: &[T], hdr: impl Fn(&T) -> bool) -> Option<usize> {
    all.iter().position(hdr).or((!all.is_empty()).then_some(0))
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

/// The colour space a new swap chain is in (SDR).
pub(super) fn new_swap_chain() -> DXGI_COLOR_SPACE_TYPE {
    DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709
}

/// Sets the colour space of `swap_chain` (of `format`, now in `color_space`)
/// for the scene plane last presented, when it differs.
pub(super) fn show_color_space(swap_chain: &IDXGISwapChain3, color_space: &mut DXGI_COLOR_SPACE_TYPE, format: DXGI_FORMAT, frame: u64) {
    let plane_color_space = Some(PLANE_COLOR_SPACE.load(Ordering::Relaxed)).filter(|&c| c != u32::MAX);
    let want = target_color_space(format, plane_color_space);
    if *color_space == want {
        return;
    }
    // SAFETY: our live swap chain.
    let support = unsafe { swap_chain.CheckColorSpaceSupport(want) }.unwrap_or(0);
    // SAFETY: as above.
    if let Err(e) = unsafe { swap_chain.SetColorSpace1(want) } {
        static WARNED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        if !WARNED.swap(true, Ordering::Relaxed) {
            tracing::warn!(
                error = %e,
                color_space = want.0,
                format = format.0,
                support,
                frame,
                "swap chain color space not set (asked again each present, said once)"
            );
        }
        return;
    }
    tracing::info!(color_space = want.0, format = format.0, support, frame, "swap chain color space set");
    *color_space = want;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_display_in_hdr_is_picked_before_the_first() {
        assert_eq!(pick_output(&[false, true, true], |&h| h), Some(1));
        assert_eq!(pick_output(&[false, false], |&h| h), Some(0));
        assert_eq!(pick_output::<bool>(&[], |&h| h), None);
    }

    #[test]
    fn missing_luminance_gets_a_fallback_and_the_override_caps_it() {
        assert_eq!(luminance([0.0, 0.0, f32::NAN], None), [0.001, 1000.0, 1000.0]);
        assert_eq!(luminance([0.05, 800.0, 400.0], None), [0.05, 800.0, 400.0]);
        assert_eq!(luminance([0.05, 800.0, 600.0], Some(500.0)), [0.05, 500.0, 500.0]);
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
}
