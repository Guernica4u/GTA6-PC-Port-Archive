//! ReVictory's overlay on larp: its F1 drawer (the Cheats and Tools tabs),
//! drawn with egui by a painter of ours ([`paint`]) on the swap chain's
//! buffer right before it is presented ([`panel`], called by the
//! presenter).
//!
//! `LARP_RV_OVERLAY` (on unless `0`): with it off F1 does nothing.
//! - F1 opens and closes the drawer (Esc closes it too). While it is open it
//!   has the keyboard and the mouse: the title gets neither (the window's
//!   input messages stop at [`input::message`], called from the title
//!   window's procedure), and the cursor shows.
//! - `LARP_RV_OVERLAY_SCALE=<factor>` scales it (default 1; the size also
//!   follows the picture's height: 1 at 1080 lines).
//!
//! - In a co-op lobby (`rv_coop`, the Online tab) a HUD shows while the
//!   drawer is closed, and T opens a chat line that has the keyboard and the
//!   mouse until Enter or Esc ([`coop`]).
//!
//! larp's own panels are elsewhere: its settings menu (F10) and its
//! performance overlay (F9). Closed, a frame costs a look at one flag (and,
//! out of a lobby, one more).

pub mod coop;
pub mod feed;
pub mod input;
pub(crate) mod larp_panels;
pub(crate) mod paint;
pub mod panel;
pub(crate) mod ui;

use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

/// Whether the overlay is there at all (`LARP_RV_OVERLAY`, on unless `0`).
pub(crate) fn enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("LARP_RV_OVERLAY").is_none_or(|v| v != "0"))
}

/// The scale asked for (`LARP_RV_OVERLAY_SCALE`, else what was saved, else 1).
pub(crate) fn scale() -> f32 {
    static SCALE: OnceLock<f32> = OnceLock::new();
    *SCALE.get_or_init(|| {
        std::env::var("LARP_RV_OVERLAY_SCALE")
            .ok()
            .or_else(|| saved("overlay_scale"))
            .and_then(|v| v.trim().parse::<f32>().ok())
            .filter(|v| v.is_finite() && *v > 0.0)
            .unwrap_or(1.0)
    })
}

/// The overlay's settings kept from run to run: `key=value` lines in
/// `%LOCALAPPDATA%\revictory\overlay.txt`.
fn settings_file() -> Option<std::path::PathBuf> {
    Some(
        std::path::PathBuf::from(std::env::var_os("LOCALAPPDATA")?)
            .join("revictory")
            .join("overlay.txt"),
    )
}

/// The value saved for `key`, if any.
pub(crate) fn saved(key: &str) -> Option<String> {
    let text = std::fs::read_to_string(settings_file()?).ok()?;
    text.lines().find_map(|line| {
        let (k, v) = line.split_once('=')?;
        (k.trim() == key).then(|| v.trim().to_owned())
    })
}

/// Saves `key=value`, keeping the other keys (the Cheats tab's choices, once
/// they are kept from run to run).
#[allow(dead_code)]
pub(crate) fn save(key: &str, value: &str) {
    let Some(path) = settings_file() else { return };
    let old = std::fs::read_to_string(&path).unwrap_or_default();
    let mut lines: Vec<String> = old
        .lines()
        .filter(|l| l.split_once('=').is_none_or(|(k, _)| k.trim() != key))
        .map(str::to_owned)
        .collect();
    lines.push(format!("{key}={value}"));
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Err(e) = std::fs::write(&path, lines.join("\n") + "\n") {
        tracing::warn!(error = %e, path = %path.display(), "overlay: the settings could not be saved");
    }
}

/// The drawer is open (and has the input).
static MENU: AtomicBool = AtomicBool::new(false);

/// Whether the drawer is open.
pub(crate) fn menu_open() -> bool {
    enabled() && MENU.load(Relaxed)
}

/// Whether the drawer (or the co-op chat line) is open and takes the
/// window's keyboard and mouse messages.
pub(crate) fn has_input() -> bool {
    MENU.load(Relaxed) || coop::chat_open()
}

/// Whether the drawer (or the co-op chat line) has the keyboard and the
/// mouse: the title must not get them. It stays true while the Esc or Enter
/// that closed one is still held ([`input::holding`]), so that the title
/// does not take that key as a fresh press (Esc as its pause, Enter as A)
/// the moment the overlay lets go.
pub fn captured() -> bool {
    has_input() || input::holding()
}

/// larp's own settings menu (F10) is open, as larp's window procedure last
/// told ([`set_larp_menu`]).
static LARP_MENU: AtomicBool = AtomicBool::new(false);

/// Tells the overlay whether larp's settings menu (F10) is open. Called by
/// the title's window procedure before [`input::message`]: while it is
/// open, T is the menu's (a key to bind, say) and the chat line does not
/// open; it shuts the chat line if that is somehow open.
pub fn set_larp_menu(open: bool) {
    if LARP_MENU.swap(open, Relaxed) != open && open {
        coop::close_chat();
    }
}

/// Whether larp's settings menu (F10) is open ([`set_larp_menu`]).
pub(crate) fn larp_menu_open() -> bool {
    LARP_MENU.load(Relaxed)
}

/// The drawer could not be drawn (`panel::draw`): it stays shut for the run.
static BROKEN: AtomicBool = AtomicBool::new(false);

/// The drawer cannot be drawn this run: shut, and not opened again (it would
/// take the keyboard and mouse with nothing on screen). The chat line is
/// drawn by the same painter, so it shuts too.
pub(crate) fn drawer_broken() {
    BROKEN.store(true, Relaxed);
    coop::close_chat();
    set_menu(false);
}

/// Whether the overlay's painter failed this run: nothing of ours can be
/// drawn, so nothing of ours may take the input.
pub(crate) fn drawer_is_broken() -> bool {
    BROKEN.load(Relaxed)
}

pub(crate) fn set_menu(open: bool) {
    if open && BROKEN.load(Relaxed) {
        return;
    }
    if open {
        coop::close_chat();
    }
    if !enabled() || MENU.swap(open, Relaxed) == open {
        return;
    }
    tracing::info!(
        open,
        "overlay: the ReVictory drawer (F1); while open the title gets no keyboard or mouse"
    );
    input::menu_changed(open);
}

/// Pixels per egui point for a picture `height` lines high, at the scale
/// asked for ([`scale`]).
pub(crate) fn pixels_per_point(height: u32, user: f32) -> f32 {
    ((height as f32 / 1080.0).clamp(0.75, 3.0) * user).clamp(0.5, 6.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_size_follows_the_picture() {
        assert_eq!(pixels_per_point(1080, 1.0), 1.0);
        assert_eq!(pixels_per_point(2160, 1.0), 2.0);
        assert_eq!(pixels_per_point(720, 1.0), 0.75);
        assert_eq!(pixels_per_point(1440, 1.5), 2.0);
    }
}
