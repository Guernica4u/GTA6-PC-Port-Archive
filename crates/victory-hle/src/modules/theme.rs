//! A title bar that follows the Windows dark/light system theme.
//!
//! `VICTORY_DARK_TITLE`: unset or `0` leaves the window alone (today's
//! look), `auto` follows the system theme, `1` is always dark. Applied when
//! the title's picture window is made and again when Windows changes its
//! theme (`WM_SETTINGCHANGE` / `ImmersiveColorSet`). Ported from
//! gamingwithhomie/larp `6ad6d87` (GPL-3.0-or-later,
//! `crates/larp-hle/src/modules/theme.rs`), whose default is `auto`; here it
//! is opt-in like the rest of the ports, so a run without the switch looks as
//! it did.
//!
//! The launcher's own window needs nothing here: it is made without a caption
//! (`WS_POPUP`) and draws its own dark border with DWM attributes 33/34.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    /// What the Windows theme says.
    Auto,
    /// Always the dark title bar.
    Dark,
    /// Leave the window's title bar as it is.
    Off,
}

impl Mode {
    /// The mode a `VICTORY_DARK_TITLE` value names: `auto` follows the
    /// system, `1` is dark, `0` (or unset, or anything else) is off.
    fn parse(text: Option<&str>) -> Mode {
        match text.map(str::trim) {
            Some("1") => Mode::Dark,
            Some("auto") => Mode::Auto,
            _ => Mode::Off,
        }
    }
}

/// Whether to ask for a dark title bar, from the mode and Windows'
/// `AppsUseLightTheme` (`0` is dark, `1` light; `None` if it could not be
/// read). `None` leaves the window alone.
fn wants_dark(mode: Mode, apps_use_light_theme: Option<u32>) -> Option<bool> {
    match mode {
        Mode::Off => None,
        Mode::Dark => Some(true),
        Mode::Auto => Some(apps_use_light_theme == Some(0)),
    }
}

#[cfg(windows)]
pub(crate) use imp::{apply, apply_for_setting};

#[cfg(windows)]
mod imp {
    use super::*;
    use windows_sys::Win32::Foundation::{HWND, LPARAM};
    use windows_sys::Win32::Graphics::Dwm::{DWMWA_USE_IMMERSIVE_DARK_MODE, DwmSetWindowAttribute};
    use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
    use windows_sys::Win32::UI::WindowsAndMessaging as wm;
    use windows_sys::core::w;

    /// Whether the system's apps use the light theme, from
    /// `Software\Microsoft\Windows\CurrentVersion\Themes\Personalize`'s
    /// `AppsUseLightTheme` (`1`) or `0` for dark; `None` if unreadable.
    fn apps_use_light_theme() -> Option<u32> {
        let mut value = 0u32;
        let mut size = 4u32;
        // SAFETY: plain query of a value of the size given; `value` and
        // `size` live across the call.
        let status = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
                w!("AppsUseLightTheme"),
                RRF_RT_REG_DWORD,
                std::ptr::null_mut(),
                std::ptr::addr_of_mut!(value).cast(),
                &mut size,
            )
        };
        (status == 0).then_some(value)
    }

    /// Asks DWM for the title bar the switch names on `hwnd`.
    pub(crate) fn apply(hwnd: HWND) {
        let setting = std::env::var("VICTORY_DARK_TITLE").ok();
        let Some(dark) = wants_dark(Mode::parse(setting.as_deref()), apps_use_light_theme()) else {
            return;
        };
        let value = i32::from(dark);
        // SAFETY: our window; DWM copies the 4-byte attribute value. Attribute
        // 20 is the current one; 19 was the one before Windows 10 20H1.
        let ok = unsafe {
            let set = |attribute: u32| {
                DwmSetWindowAttribute(hwnd, attribute, std::ptr::addr_of!(value).cast(), 4) >= 0
            };
            set(DWMWA_USE_IMMERSIVE_DARK_MODE as u32) || set(19)
        };
        if !ok {
            return;
        }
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
        tracing::debug!(dark, "title bar theme applied");
    }

    /// `WM_SETTINGCHANGE`: if it is Windows' theme that changed
    /// (`ImmersiveColorSet` in its parameter), the title bar follows it.
    pub(crate) fn apply_for_setting(hwnd: HWND, lparam: LPARAM) {
        if lparam == 0 {
            return;
        }
        // SAFETY: the parameter of a `WM_SETTINGCHANGE` is a NUL-terminated
        // string owned by the sender for the call; read at most 64 units.
        let pointer = lparam as *const u16;
        let mut len = 0usize;
        unsafe {
            while len < 64 && *pointer.add(len) != 0 {
                len += 1;
            }
            let slice = std::slice::from_raw_parts(pointer, len);
            if slice.iter().copied().eq("ImmersiveColorSet".encode_utf16()) {
                apply(hwnd);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_switch_names_auto_dark_and_off() {
        // (unset is today's look: no title bar change)
        assert_eq!(Mode::parse(None), Mode::Off);
        assert_eq!(Mode::parse(Some("auto")), Mode::Auto);
        assert_eq!(Mode::parse(Some("1")), Mode::Dark);
        assert_eq!(Mode::parse(Some(" 0 ")), Mode::Off);
        // (anything else leaves the window alone too)
        assert_eq!(Mode::parse(Some("yes")), Mode::Off);
        assert_eq!(Mode::parse(Some("")), Mode::Off);
    }

    #[test]
    fn auto_follows_the_system_and_off_leaves_it() {
        assert_eq!(wants_dark(Mode::Off, Some(0)), None);
        assert_eq!(wants_dark(Mode::Dark, Some(1)), Some(true));
        // (`AppsUseLightTheme = 0` is the dark theme; unreadable is light)
        assert_eq!(wants_dark(Mode::Auto, Some(0)), Some(true));
        assert_eq!(wants_dark(Mode::Auto, Some(1)), Some(false));
        assert_eq!(wants_dark(Mode::Auto, None), Some(false));
    }
}
