//! The system the layer runs on: Windows, or Wine (Proton) on another OS.
//!
//! Ported from iceboerg00/larp-amd #561 (GPL-3.0-or-later): under Wine/Proton
//! the host system is named — a `host os` line at the start of a run, the
//! same line in `zip-logs`' system summary, and a "host" row in the F3 HUD's
//! identity footer (the F9 panel upstream). Windows shows `Windows` and no
//! HUD row, as upstream.
//!
//! Wine's ntdll exports `wine_get_version`, `wine_get_build_id` and
//! `wine_get_host_version`; Windows' does not. Proton's build id names
//! Proton. The desktop session (Wayland or X11) is read from the environment
//! Wine passes through from the host. Nothing here names a user or a path, so
//! the line can go into logs and bug reports as it is.

use std::sync::OnceLock;

/// Wine as this process sees it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Wine {
    /// `wine_get_version`, e.g. `10.0`.
    pub version: String,
    /// `wine_get_build_id`, e.g. `wine-10.0 (Proton-10.0-3)`.
    pub build: String,
    /// The host's system name and release, e.g. `Linux` and `6.12.1`.
    pub system: String,
    pub release: String,
    /// `wayland`, `x11` or empty, from the host's session variables.
    pub session: String,
    /// Proton's release where the launcher names it (`VICTORY_PROTON_VERSION`,
    /// which a Linux launcher reads from Proton's `version` file), e.g.
    /// `experimental-11.0-20261112`; Proton's wine reports only `wine-11.0`
    /// as its build.
    pub proton_version: String,
}

impl Wine {
    /// Whether the build is Proton's (Valve's or a derivative such as GE).
    #[must_use]
    pub fn proton(&self) -> bool {
        !self.proton_version.is_empty() || self.build.to_ascii_lowercase().contains("proton")
    }
}

/// Wine, if this process runs under it (looked up once).
#[must_use]
pub fn wine() -> Option<&'static Wine> {
    static WINE: OnceLock<Option<Wine>> = OnceLock::new();
    WINE.get_or_init(query).as_ref()
}

/// The host's GPU driver under Wine, where the host names it: NVIDIA's kernel
/// module version from `/proc/driver/nvidia/version` (read through Wine's
/// `Z:` drive), e.g. `NVIDIA 620.85.02`. Only the version is kept: the file's
/// line also names the machine the module was built on.
#[must_use]
pub fn gpu_driver() -> Option<String> {
    wine()?;
    let text = std::fs::read_to_string(r"Z:\proc\driver\nvidia\version").ok()?;
    nvidia_version(&text).map(|v| format!("NVIDIA {v}"))
}

/// The first `<n>.<n>[.<n>]` word of the module's version line.
fn nvidia_version(text: &str) -> Option<String> {
    let line = text.lines().next()?;
    line.split_whitespace()
        .find(|w| {
            let parts: Vec<&str> = w.split('.').collect();
            (2..=3).contains(&parts.len())
                && parts
                    .iter()
                    .all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
        })
        .map(str::to_owned)
}

/// One line for the log, `zip-logs` and the overlay: `Windows`, or e.g.
/// `Linux 6.12.1, wayland, Wine 10.0 (wine-10.0 (Proton-10.0-3))`.
#[must_use]
pub fn summary() -> String {
    match wine() {
        None => "Windows".to_owned(),
        Some(w) => describe(w),
    }
}

fn describe(w: &Wine) -> String {
    let mut parts = Vec::new();
    let host = format!("{} {}", w.system, w.release);
    if !host.trim().is_empty() {
        parts.push(host.trim().to_owned());
    }
    if !w.session.is_empty() {
        parts.push(w.session.clone());
    }
    let wine = if w.build.is_empty() || w.build == format!("wine-{}", w.version) {
        format!("Wine {}", w.version)
    } else {
        format!("Wine {} ({})", w.version, w.build)
    };
    parts.push(wine);
    if !w.proton_version.is_empty() {
        parts.push(format!("Proton {}", w.proton_version));
    }
    parts.join(", ")
}

/// The F3 HUD's "host" row: `None` on Windows (no row, as upstream), else the
/// host system, the session and Wine/Proton's name, e.g.
/// `Linux 6.12.1 · Proton 10.0` (or `Linux 6.12.1, wayland · Wine 10.0`).
#[must_use]
pub fn panel_line() -> Option<String> {
    Some(panel_row(wine()?))
}

fn panel_row(w: &Wine) -> String {
    let mut host = format!("{} {}", w.system, w.release);
    if !w.session.is_empty() {
        host.push_str(", ");
        host.push_str(&w.session);
    }
    let name = if w.proton() { "Proton" } else { "Wine" };
    let version = if w.proton() && !w.proton_version.is_empty() {
        w.proton_version.clone()
    } else {
        w.version.clone()
    };
    format!("{host} · {name} {version}").trim_start_matches([' ', '·']).trim().to_owned()
}

/// The session type as the host sets it. Wine renames the host's `XDG_*`
/// variables to `WINE_HOST_XDG_*` and leaves `WAYLAND_DISPLAY` out, so:
/// `WINE_HOST_XDG_SESSION_TYPE`, then `XDG_SESSION_TYPE`, then
/// `WAYLAND_DISPLAY` or a `DESKTOP_SESSION` under `wayland-sessions`, then
/// `x11` where `DISPLAY` is set.
fn session(var: impl Fn(&str) -> Option<String>) -> String {
    let set = |k: &str| {
        var(k)
            .map(|v| v.trim().to_owned())
            .filter(|v| !v.is_empty())
    };
    if let Some(kind) = set("WINE_HOST_XDG_SESSION_TYPE").or_else(|| set("XDG_SESSION_TYPE")) {
        return kind.to_ascii_lowercase();
    }
    if set("WAYLAND_DISPLAY").is_some()
        || set("DESKTOP_SESSION").is_some_and(|d| d.contains("wayland-sessions"))
    {
        return "wayland".to_owned();
    }
    if set("DISPLAY").is_some() {
        return "x11".to_owned();
    }
    String::new()
}

#[cfg(windows)]
fn query() -> Option<Wine> {
    use std::ffi::{CStr, c_char};
    use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleA, GetProcAddress};
    type Text = unsafe extern "C" fn() -> *const c_char;
    type Host = unsafe extern "C" fn(*mut *const c_char, *mut *const c_char);
    type Proc = unsafe extern "system" fn() -> isize;
    // SAFETY: ntdll is always loaded; the exports, where Wine has them, return
    // static NUL-terminated strings.
    unsafe {
        let ntdll = GetModuleHandleA(c"ntdll.dll".as_ptr().cast());
        if ntdll.is_null() {
            return None;
        }
        let version: Text = std::mem::transmute::<Proc, Text>(GetProcAddress(
            ntdll,
            c"wine_get_version".as_ptr().cast(),
        )?);
        let text = |p: *const c_char| {
            if p.is_null() {
                String::new()
            } else {
                CStr::from_ptr(p).to_string_lossy().into_owned()
            }
        };
        let build = GetProcAddress(ntdll, c"wine_get_build_id".as_ptr().cast())
            .map(|f| text(std::mem::transmute::<Proc, Text>(f)()))
            .unwrap_or_default();
        let (mut system, mut release) = (std::ptr::null(), std::ptr::null());
        if let Some(f) = GetProcAddress(ntdll, c"wine_get_host_version".as_ptr().cast()) {
            std::mem::transmute::<Proc, Host>(f)(&mut system, &mut release);
        }
        Some(Wine {
            version: text(version()),
            build,
            system: text(system),
            release: text(release),
            session: session(|k| std::env::var(k).ok()),
            proton_version: std::env::var("VICTORY_PROTON_VERSION").unwrap_or_default().trim().to_owned(),
        })
    }
}

#[cfg(not(windows))]
fn query() -> Option<Wine> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wine(build: &str) -> Wine {
        Wine {
            version: "10.0".into(),
            build: build.into(),
            system: "Linux".into(),
            release: "6.12.1".into(),
            session: "wayland".into(),
            proton_version: String::new(),
        }
    }

    #[test]
    fn proton_is_read_from_the_build_id() {
        assert!(wine("wine-10.0 (Proton-10.0-3)").proton());
        assert!(wine("wine-10.0-GE-Proton10-25").proton());
        assert!(!wine("wine-10.0").proton());
        let named = Wine {
            proton_version: "experimental-11.0-20261112".into(),
            ..wine("wine-10.0")
        };
        assert!(named.proton());
        assert_eq!(
            describe(&named),
            "Linux 6.12.1, wayland, Wine 10.0, Proton experimental-11.0-20261112"
        );
    }

    #[test]
    fn the_summary_names_host_session_and_wine() {
        assert_eq!(
            describe(&wine("wine-10.0 (Proton-10.0-3)")),
            "Linux 6.12.1, wayland, Wine 10.0 (wine-10.0 (Proton-10.0-3))"
        );
        assert_eq!(describe(&wine("wine-10.0")), "Linux 6.12.1, wayland, Wine 10.0");
        let mut bare = wine("");
        bare.session.clear();
        assert_eq!(describe(&bare), "Linux 6.12.1, Wine 10.0");
    }

    #[test]
    fn the_panel_row_is_the_host_and_proton_or_wine_without_the_build() {
        let proton = Wine {
            version: "10.0".into(),
            build: "wine-10.0 (Proton-10.0-3)".into(),
            proton_version: String::new(),
            ..wine("wine-10.0")
        };
        assert_eq!(panel_row(&proton), "Linux 6.12.1, wayland · Proton 10.0");
        assert_eq!(panel_row(&wine("wine-10.0")), "Linux 6.12.1, wayland · Wine 10.0");
        let named = Wine {
            proton_version: "experimental-11.0-20261112".into(),
            ..proton
        };
        assert_eq!(panel_row(&named), "Linux 6.12.1, wayland · Proton experimental-11.0-20261112");
        let mut bare = wine("");
        bare.session.clear();
        assert_eq!(panel_row(&bare), "Linux 6.12.1 · Wine 10.0");
    }

    #[test]
    fn the_nvidia_version_is_read_without_the_build_host() {
        let line = "NVRM version: NVIDIA UNIX Open Kernel Module for x86_64  620.85.02  Release Build  (root@box)  \nGCC version: gcc 15\n";
        assert_eq!(nvidia_version(line).as_deref(), Some("620.85.02"));
        assert_eq!(
            nvidia_version("NVRM version: NVIDIA UNIX x86_64 Kernel Module  550.144  Sun Jan 1"),
            Some("550.144".to_owned())
        );
        assert_eq!(nvidia_version("nothing here"), None);
    }

    #[test]
    fn the_session_prefers_xdg_then_wayland_then_x11() {
        let env = |pairs: &'static [(&'static str, &'static str)]| {
            move |k: &str| {
                pairs
                    .iter()
                    .find(|(n, _)| *n == k)
                    .map(|(_, v)| v.to_string())
            }
        };
        assert_eq!(
            session(env(&[
                ("WINE_HOST_XDG_SESSION_TYPE", "wayland"),
                ("DISPLAY", ":0")
            ])),
            "wayland"
        );
        assert_eq!(
            session(env(&[("XDG_SESSION_TYPE", "Wayland"), ("DISPLAY", ":0")])),
            "wayland"
        );
        assert_eq!(
            session(env(&[
                (
                    "DESKTOP_SESSION",
                    "/usr/share/wayland-sessions/plasma.desktop"
                ),
                ("DISPLAY", ":0")
            ])),
            "wayland"
        );
        assert_eq!(session(env(&[("WAYLAND_DISPLAY", "wayland-0")])), "wayland");
        assert_eq!(session(env(&[("DISPLAY", ":0")])), "x11");
        assert_eq!(session(env(&[])), "");
    }
}
