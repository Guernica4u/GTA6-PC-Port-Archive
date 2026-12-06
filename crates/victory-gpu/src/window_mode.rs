//! How the title's window is shown: `VICTORY_WINDOW_MODE` and
//! `VICTORY_REFRESH`.
//!
//! `windowed` leaves the window exactly as a run without a switch makes it;
//! `borderless` is today's `VICTORY_BORDERLESS=1` (the primary screen without
//! a frame, the picture in the middle at its own size); `fullscreen` asks for
//! exclusive full screen on that same frame-less window, with `VICTORY_REFRESH`
//! picking its refresh rate (`24`..=`500` Hz; without it, the display's own).
//!
//! `fullscreen` is EXPERIMENTAL: the host refuses the exclusive switch safely
//! and says so in the log, leaving the borderless window `fullscreen` already
//! made (the same picture, never a crash). Entering exclusive full screen with
//! `SetFullscreenState`/`ResizeTarget` from the presenting thread deadlocked
//! the title's window thread and aborted the title during the tier-1 in-game
//! check of #200; see `host::present`. `VICTORY_REFRESH` is therefore not
//! applied yet either.
//!
//! `VICTORY_WINDOW_MODE` wins over `VICTORY_BORDERLESS=1`, which still works
//! on its own; neither set is `windowed`. An unknown mode falls back to what
//! `VICTORY_BORDERLESS` says and says so in the log. The display modes and
//! refresh rate follow gamingwithhomie/larp `6ad6d87` (GPL-3.0-or-later,
//! `crates/larp-gpu/src/host.rs`), whose switch is `LARP_DISPLAY_MODE`; the
//! name here is `VICTORY_WINDOW_MODE` because our `VICTORY_DISPLAY_MODE`
//! already reports the console's TV size to the title.

use std::sync::OnceLock;

/// How the title's window is shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowMode {
    /// The window as it is without a switch.
    Windowed,
    /// The primary screen without a frame, the picture at its own size.
    Borderless,
    /// Exclusive full screen with the title's own buffer size.
    Fullscreen,
}

impl WindowMode {
    /// The mode a `VICTORY_WINDOW_MODE` value names, if any (case and outer
    /// spaces ignored).
    fn parse(text: &str) -> Option<WindowMode> {
        match text.trim().to_ascii_lowercase().as_str() {
            "windowed" | "window" => Some(WindowMode::Windowed),
            "borderless" | "borderless-fullscreen" | "borderless_fullscreen" => Some(WindowMode::Borderless),
            "fullscreen" | "exclusive" => Some(WindowMode::Fullscreen),
            _ => None,
        }
    }
}

/// [`window_mode`] before it is read, from its value and the
/// `VICTORY_BORDERLESS` switch: the mode named, else `windowed` or, with the
/// old switch on, `borderless`.
fn resolve(mode: Option<&str>, borderless: bool) -> WindowMode {
    match mode {
        Some(text) => WindowMode::parse(text).unwrap_or_else(|| {
            tracing::warn!(
                value = text,
                "VICTORY_WINDOW_MODE: expected windowed, borderless or fullscreen; using the window as without it"
            );
            if borderless { WindowMode::Borderless } else { WindowMode::Windowed }
        }),
        None if borderless => WindowMode::Borderless,
        None => WindowMode::Windowed,
    }
}

/// `VICTORY_REFRESH` in Hz (`24`..=`500`), if it is valid.
fn parse_refresh(value: Option<&str>) -> Option<u32> {
    let text = value?.trim();
    let hz = text.parse::<u32>().ok()?;
    (24..=500).contains(&hz).then_some(hz)
}

/// How the title's window is shown this run (`VICTORY_WINDOW_MODE`, else
/// `VICTORY_BORDERLESS`), read once.
pub fn window_mode() -> WindowMode {
    static MODE: OnceLock<WindowMode> = OnceLock::new();
    *MODE.get_or_init(|| {
        resolve(
            std::env::var("VICTORY_WINDOW_MODE").ok().as_deref(),
            crate::switch::on("VICTORY_BORDERLESS"),
        )
    })
}

/// The refresh rate `VICTORY_REFRESH` asks exclusive full screen for, in Hz;
/// `None` without it (or with a value outside `24`..=`500`), read once.
pub fn refresh_hz() -> Option<u32> {
    static HZ: OnceLock<Option<u32>> = OnceLock::new();
    *HZ.get_or_init(|| {
        let value = std::env::var("VICTORY_REFRESH").ok();
        let parsed = parse_refresh(value.as_deref());
        if parsed.is_none() && value.as_deref().is_some_and(|v| !v.trim().is_empty()) {
            tracing::warn!(
                value = value.as_deref().unwrap_or_default(),
                "VICTORY_REFRESH: expected a refresh rate from 24 to 500 Hz; the display's own is kept"
            );
        }
        parsed
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_map_to_modes_and_anything_else_to_none() {
        assert_eq!(WindowMode::parse("windowed"), Some(WindowMode::Windowed));
        assert_eq!(WindowMode::parse(" Window "), Some(WindowMode::Windowed));
        assert_eq!(WindowMode::parse("borderless"), Some(WindowMode::Borderless));
        assert_eq!(WindowMode::parse("BORDERLESS_FULLSCREEN"), Some(WindowMode::Borderless));
        assert_eq!(WindowMode::parse("fullscreen"), Some(WindowMode::Fullscreen));
        assert_eq!(WindowMode::parse(" Exclusive "), Some(WindowMode::Fullscreen));
        assert_eq!(WindowMode::parse(""), None);
        assert_eq!(WindowMode::parse("full-screen"), None);
    }

    #[test]
    fn today_is_kept_without_a_switch() {
        // (no mode: windowed, or borderless with the old switch)
        assert_eq!(resolve(None, false), WindowMode::Windowed);
        assert_eq!(resolve(None, true), WindowMode::Borderless);
        // (the mode wins over the old switch, in both directions)
        assert_eq!(resolve(Some("borderless"), false), WindowMode::Borderless);
        assert_eq!(resolve(Some("fullscreen"), true), WindowMode::Fullscreen);
        assert_eq!(resolve(Some("windowed"), true), WindowMode::Windowed);
        // (an unknown mode keeps today's behaviour)
        assert_eq!(resolve(Some("nonsense"), false), WindowMode::Windowed);
        assert_eq!(resolve(Some("nonsense"), true), WindowMode::Borderless);
    }

    #[test]
    fn the_refresh_rate_is_a_display_mode_rate() {
        assert_eq!(parse_refresh(Some("120")), Some(120));
        assert_eq!(parse_refresh(Some(" 24 ")), Some(24));
        assert_eq!(parse_refresh(Some("500")), Some(500));
        for bad in ["0", "23", "501", "60.0", "fast", "", " "] {
            assert_eq!(parse_refresh(Some(bad)), None, "{bad:?}");
        }
        assert_eq!(parse_refresh(None), None);
    }
}
