//! Output sizes: the primary monitor's and the ones typed as `WxH`.

/// Returns the primary desktop monitor's `(width, height)` on Windows (even-rounded).
///
/// The size is the display mode's, in pixels. The system metrics are scaled
/// for a process that is not DPI aware: on a 2560x1440 monitor at 125 % they
/// read 2048x1152 (a tester's report, ReVictory 7e9c772). They remain the
/// fallback.
pub fn primary_monitor_size() -> Option<(u32, u32)> {
    use windows_sys::Win32::Graphics::Gdi::{
        DEVMODEW, ENUM_CURRENT_SETTINGS, EnumDisplaySettingsW,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CXSCREEN, SM_CYSCREEN};
    // SAFETY: a zeroed record of the size the call is told; no device name:
    // the display the calling thread is on (the primary one).
    let mode = unsafe {
        let mut mode: DEVMODEW = std::mem::zeroed();
        mode.dmSize = size_of::<DEVMODEW>() as u16;
        (EnumDisplaySettingsW(std::ptr::null(), ENUM_CURRENT_SETTINGS, &mut mode) != 0)
            .then_some((i64::from(mode.dmPelsWidth), i64::from(mode.dmPelsHeight)))
    };
    // SAFETY: plain system metric queries.
    let metrics = unsafe {
        (
            i64::from(GetSystemMetrics(SM_CXSCREEN)),
            i64::from(GetSystemMetrics(SM_CYSCREEN)),
        )
    };
    mode.and_then(|(w, h)| even_size(w, h))
        .or_else(|| even_size(metrics.0, metrics.1))
}

/// `(w, h)` rounded down to even, if inside `640x360..=7680x4320`.
fn even_size(w: i64, h: i64) -> Option<(u32, u32)> {
    let (w, h) = (u32::try_from(w).ok()? & !1, u32::try_from(h).ok()? & !1);
    ((640..=7680).contains(&w) && (360..=4320).contains(&h)).then_some((w, h))
}

/// True when `(w, h)` differs meaningfully from 16:9 (16:10, 21:9, 32:9, etc.).
pub fn is_non_16_9(w: u32, h: u32) -> bool {
    if w == 0 || h == 0 {
        return false;
    }
    let aspect = w as f64 / h as f64;
    (aspect - (16.0 / 9.0)).abs() > 0.02
}

/// Parses an even `WxH` output resolution in `640x360..=7680x4320`.
pub fn parse_output(spec: &str) -> Option<(u32, u32)> {
    let (w, h) = spec.trim().split_once(['x', 'X'])?;
    let (w, h): (u32, u32) = (w.trim().parse().ok()?, h.trim().parse().ok()?);
    ((640..=7680).contains(&w)
        && (360..=4320).contains(&h)
        && w.is_multiple_of(2)
        && h.is_multiple_of(2))
    .then_some((w, h))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_monitor_size_is_even_and_in_range() {
        assert_eq!(even_size(2560, 1440), Some((2560, 1440)));
        assert_eq!(even_size(1366, 767), Some((1366, 766)));
        assert_eq!(even_size(0, 0), None);
        assert_eq!(even_size(-1, 1080), None);
        assert_eq!(even_size(15360, 8640), None);
        if let Some((w, h)) = primary_monitor_size() {
            assert!(w.is_multiple_of(2) && h.is_multiple_of(2));
        }
    }
}
