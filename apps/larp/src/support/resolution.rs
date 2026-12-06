//! Output sizes: the primary monitor's and the ones typed as `WxH`.

/// Returns the primary desktop monitor's `(width, height)` on Windows (even-rounded).
pub fn primary_monitor_size() -> Option<(u32, u32)> {
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CXSCREEN, SM_CYSCREEN};
    // SAFETY: plain system metric queries.
    let (w, h) = unsafe { (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN)) };
    if w >= 640 && h >= 360 {
        let w = (w as u32) & !1;
        let h = (h as u32) & !1;
        if (640..=7680).contains(&w) && (360..=4320).contains(&h) {
            return Some((w, h));
        }
    }
    None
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
