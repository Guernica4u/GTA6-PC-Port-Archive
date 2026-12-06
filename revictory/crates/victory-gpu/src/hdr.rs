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
//! Ported from gamingwithhomie/larp `dfb445b` (`crates/larp-gpu/src/hdr.rs`,
//! originally Darner `host/hdr.rs`) (GPL-3.0-or-later).

use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};

use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020, DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709, DXGI_FORMAT,
    DXGI_FORMAT_R10G10B10A2_UNORM,
};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, DXGI_OUTPUT_DESC1, IDXGIFactory1, IDXGIOutput6, IDXGISwapChain3,
};
use windows::core::Interface;

/// Whether the swap chain is currently presenting in HDR10 (PQ / BT.2020).
static HDR_ACTIVE: AtomicBool = AtomicBool::new(false);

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

/// Parses `VICTORY_HDR_PAPER_WHITE` (nits, 80..=500; default 150): where the
/// interface's SDR white would be on the HDR output. Pure, for the test.
fn parse_paper_white(text: &str) -> Option<f32> {
    text.trim()
        .parse::<f32>()
        .ok()
        .filter(|v| v.is_finite())
        .map(|v| v.clamp(80.0, 500.0))
}

/// SDR UI paper white brightness in nits on an HDR10 output
/// (`VICTORY_HDR_PAPER_WHITE`, 80..=500, default 150).
pub fn paper_white() -> f32 {
    static NITS: OnceLock<f32> = OnceLock::new();
    *NITS.get_or_init(|| {
        std::env::var("VICTORY_HDR_PAPER_WHITE")
            .ok()
            .and_then(|s| parse_paper_white(&s))
            .unwrap_or(150.0)
    })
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

/// The host display's HDR luminance `[min, max, max_full_frame]` in nits when
/// `VICTORY_HDR10` is on and the Windows display is in HDR mode.
pub fn display_info() -> Option<[f32; 3]> {
    static INFO: OnceLock<Option<[f32; 3]>> = OnceLock::new();
    *INFO.get_or_init(|| {
        if !hdr_requested() {
            return None;
        }
        let Some(d) = output_desc() else {
            static ONCE: AtomicBool = AtomicBool::new(false);
            if !ONCE.swap(true, Ordering::Relaxed) {
                tracing::warn!("HDR10: could not query the DXGI output; presenting SDR");
            }
            return None;
        };
        tracing::info!(
            color_space = d.ColorSpace.0,
            min_nits = d.MinLuminance,
            max_nits = d.MaxLuminance,
            max_full_nits = d.MaxFullFrameLuminance,
            "HDR10: display output queried via DXGI"
        );
        if d.ColorSpace != DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020 {
            tracing::warn!(
                color_space = d.ColorSpace.0,
                "HDR10: Windows is not presenting this display in HDR mode; presenting SDR \
                 (turn HDR on in Windows display settings, or unset VICTORY_HDR10)"
            );
            return None;
        }
        let min = if d.MinLuminance > 0.0 && d.MinLuminance.is_finite() {
            d.MinLuminance
        } else {
            0.001
        };
        let mut max = if d.MaxLuminance > 100.0 && d.MaxLuminance.is_finite() {
            d.MaxLuminance
        } else {
            1000.0
        };
        let mut max_full = if d.MaxFullFrameLuminance > 100.0 && d.MaxFullFrameLuminance.is_finite() {
            d.MaxFullFrameLuminance
        } else {
            max
        };
        let override_max = std::env::var("VICTORY_HDR_MAX_NITS")
            .ok()
            .and_then(|s| parse_max_nits(&s));
        if let Some(m) = override_max {
            max = m;
            max_full = max_full.min(m);
        }
        Some([min, max, max_full])
    })
}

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

fn containing_output_is_hdr(swap_chain: &IDXGISwapChain3) -> Option<bool> {
    // SAFETY: a live swap chain of ours; `GetContainingOutput` returns the
    // monitor currently hosting the swap chain window.
    unsafe {
        let output = swap_chain.GetContainingOutput().ok()?;
        let output6: IDXGIOutput6 = output.cast().ok()?;
        let desc = output6.GetDesc1().ok()?;
        Some(desc.ColorSpace == DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020)
    }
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
    let output_hdr = containing_output_is_hdr(swap_chain).unwrap_or_else(|| display_info().is_some());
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
    let ok = unsafe { swap_chain.SetColorSpace1(DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020) }.is_ok();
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
}
