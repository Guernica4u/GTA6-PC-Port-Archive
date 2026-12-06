//! The game window's dark title bar.
//!
//! `VICTORY_DARK_TITLE`: on by default; `0` leaves the title bar as Windows
//! makes it. The attribute is set when the title's picture window is created,
//! so the caption is dark whether the taskbar is light or dark.
//!
//! `DWMWA_USE_IMMERSIVE_DARK_MODE` is attribute 20 since Windows 10 20H1 and
//! 19 before that; both are tried. A DWM that knows neither (older builds)
//! leaves the title bar as it was: the rejection is logged once and the title
//! keeps running.

/// Whether `VICTORY_DARK_TITLE` asks for the dark title bar: on unless it is
/// `0`.
fn dark_title_wanted(value: Option<&str>) -> bool {
    value.map(str::trim) != Some("0")
}

/// The value the attribute takes: `1` asks for the dark title bar, `0` for
/// the light one.
fn attribute_value(wanted: bool) -> i32 {
    i32::from(wanted)
}

/// The attribute numbers to try, current first: 19 is the one Windows 10
/// before 20H1 knows.
const ATTRIBUTES: [u32; 2] = [20, 19];

/// What asking DWM for the title bar did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Outcome {
    /// DWM took the attribute (the number it knows).
    Applied(u32),
    /// DWM rejected every attribute number: the build does not know it.
    Rejected,
}

/// Calls `set` with each attribute number until one is accepted; the result
/// is the number that was, or that all were rejected. Kept apart from the DWM
/// call so a rejection is testable (see the tests) and never stops the title:
/// the caller logs it once and goes on with the window as Windows made it.
fn apply_with(mut set: impl FnMut(u32, i32) -> bool) -> Outcome {
    for &attribute in &ATTRIBUTES {
        if set(attribute, attribute_value(true)) {
            return Outcome::Applied(attribute);
        }
    }
    Outcome::Rejected
}

#[cfg(windows)]
pub(crate) use imp::apply;

#[cfg(windows)]
mod imp {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};
    use windows_sys::Win32::Foundation::HWND;
    use windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute;
    use windows_sys::Win32::UI::WindowsAndMessaging as wm;

    /// Whether the switch asks for the dark title bar, read once.
    fn enabled() -> bool {
        static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        *ON.get_or_init(|| dark_title_wanted(std::env::var("VICTORY_DARK_TITLE").ok().as_deref()))
    }

    /// Logs the rejection once: a build that does not know the attribute
    /// keeps its title bar without a message for every window.
    fn warn_once() {
        static WARNED: AtomicBool = AtomicBool::new(false);
        if !WARNED.swap(true, Ordering::Relaxed) {
            tracing::warn!(
                "DWM rejected the dark title bar (this build may predate Windows 10 20H1); the window keeps the title bar Windows made"
            );
        }
    }

    /// Asks DWM for the dark title bar on `hwnd` and repaints its frame.
    pub(crate) fn apply(hwnd: HWND) {
        if hwnd.is_null() || !enabled() {
            return;
        }
        let outcome = apply_with(|attribute, value| {
            // SAFETY: our window; DWM copies the 4-byte attribute value.
            unsafe {
                DwmSetWindowAttribute(
                    hwnd,
                    attribute,
                    std::ptr::addr_of!(value).cast(),
                    std::mem::size_of_val(&value) as u32,
                ) >= 0
            }
        });
        let attribute = match outcome {
            Outcome::Applied(attribute) => attribute,
            Outcome::Rejected => {
                warn_once();
                return;
            }
        };
        // SAFETY: our window: the frame is made again with the new attribute.
        unsafe {
            wm::SetWindowPos(
                hwnd,
                std::ptr::null_mut(),
                0,
                0,
                0,
                0,
                wm::SWP_FRAMECHANGED
                    | wm::SWP_NOMOVE
                    | wm::SWP_NOSIZE
                    | wm::SWP_NOZORDER
                    | wm::SWP_NOACTIVATE,
            );
        }
        tracing::debug!(attribute, "dark title bar applied");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_switch_is_on_unless_it_is_zero() {
        // (unset: on, the default look of the window is the dark title bar)
        assert!(dark_title_wanted(None));
        assert!(dark_title_wanted(Some("1")));
        // (anything but 0 keeps it on)
        assert!(dark_title_wanted(Some(" on ")));
        assert!(dark_title_wanted(Some("yes")));
        assert!(!dark_title_wanted(Some("0")));
        // (surrounding spaces are ignored)
        assert!(!dark_title_wanted(Some(" 0 ")));
    }

    #[test]
    fn the_attribute_asks_for_dark_and_falls_back_to_the_old_number() {
        assert_eq!(attribute_value(true), 1);
        assert_eq!(attribute_value(false), 0);
        // (the current number first; 19 for Windows 10 before 20H1)
        let mut tried = Vec::new();
        let outcome = apply_with(|attribute, value| {
            tried.push((attribute, value));
            attribute == 19
        });
        assert_eq!(outcome, Outcome::Applied(19));
        assert_eq!(tried, vec![(20, 1), (19, 1)]);
    }

    #[test]
    fn a_dwm_rejection_is_tolerated() {
        // (an old DWM rejects both numbers: no panic, the window stays as it is)
        assert_eq!(apply_with(|_, _| false), Outcome::Rejected);
        // (a current DWM takes the first number and the old one is not tried)
        let mut tried = Vec::new();
        let outcome = apply_with(|attribute, _| {
            tried.push(attribute);
            true
        });
        assert_eq!(outcome, Outcome::Applied(20));
        assert_eq!(tried, vec![20]);
    }
}
