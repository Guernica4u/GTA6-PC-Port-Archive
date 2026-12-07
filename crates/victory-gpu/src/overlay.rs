//! The overlay on the picture: a compact stats HUD and a menu for looking
//! into the run and changing settings while playing, drawn with egui by a
//! painter of ours ([`paint`]) on the swap chain's buffer right before it is
//! presented (`crate::host` presenter, `host/panel.rs`).
//!
//! `VICTORY_OVERLAY` (on unless `0`): with it off neither shows, and F1/F3
//! do nothing.
//! - F3 shows and hides the HUD, and remembers its open/closed state across
//!   restarts in `overlay.txt` (`VICTORY_PANEL=1` or `0` overrides it).
//! - F1 opens and closes the menu (Esc closes it too). While it is open it
//!   has the keyboard and the mouse: the title gets neither (the window's
//!   input messages stop at our window procedure, [`input::message`], and
//!   the emulated GameInput reads every key, button and stick as released,
//!   `victory_hle::modules::gameinput`), and the cursor shows.
//!
//! `VICTORY_OVERLAY_SCALE=<factor>` scales both (default 1; the size also
//! follows the picture's height: 1 at 1080 lines).
//!
//! Hidden, a frame costs a look at two flags.

pub mod feed;
pub mod input;
pub(crate) mod keyhint;
pub(crate) mod paint;
pub mod picker;
#[cfg(all(test, feature = "diagnostics"))]
mod shots;
pub mod taa;
pub(crate) mod ui;

use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

/// Whether the overlay is there at all (`VICTORY_OVERLAY`, on unless `0`).
pub(crate) fn enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_OVERLAY").is_none_or(|v| v != "0"))
}

/// Public check for whether the overlay is enabled (used by `XUser` to decide
/// whether the in-game Account Picker modal can be shown).
pub fn is_enabled() -> bool {
    enabled()
}

/// Whether a card for an achievement just reached is on the picture
/// (`crate::achieve`); the title keeps its input.
pub(crate) fn achievement_shown() -> bool {
    enabled() && crate::achieve::toast_active()
}

/// Whether the centered starting-screen ReVIctory welcome logo is enabled
/// (`VICTORY_BOOT_LOGO`, on unless `0` / `off` / `false`).
pub(crate) fn boot_logo_enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        std::env::var_os("VICTORY_BOOT_LOGO").is_none_or(|v| {
            !matches!(
                v.to_string_lossy().trim().to_ascii_lowercase().as_str(),
                "0" | "off" | "false"
            )
        })
    })
}

/// Whether the centered starting-screen welcome logo should be drawn this frame.
pub(crate) fn boot_logo_shown() -> bool {
    enabled() && boot_logo_enabled() && feed::boot_screen_active()
}

/// The overlay's settings kept from run to run: `key=value` lines in
/// `%LOCALAPPDATA%\revictory\overlay.txt`.
fn settings_file() -> Option<std::path::PathBuf> {
    Some(std::path::PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join("revictory").join("overlay.txt"))
}

/// The value saved for `key`, if any.
pub(crate) fn saved(key: &str) -> Option<String> {
    let text = std::fs::read_to_string(settings_file()?).ok()?;
    text.lines().find_map(|line| {
        let (k, v) = line.split_once('=')?;
        (k.trim() == key).then(|| v.trim().to_owned())
    })
}

/// [`saved`], for the start of a run (the FSR profile and version the
/// menu chose for the next start, read by the launcher).
pub fn saved_setting(key: &str) -> Option<String> {
    saved(key)
}

/// Saves `key=value`, keeping the other keys.
pub(crate) fn save(key: &str, value: &str) {
    let Some(path) = settings_file() else { return };
    let old = std::fs::read_to_string(&path).unwrap_or_default();
    let mut lines: Vec<String> =
        old.lines().filter(|l| l.split_once('=').is_none_or(|(k, _)| k.trim() != key)).map(str::to_owned).collect();
    lines.push(format!("{key}={value}"));
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Err(e) = std::fs::write(&path, lines.join("\n") + "\n") {
        tracing::warn!(error = %e, path = %path.display(), "overlay: the settings could not be saved");
    }
}

/// The HUD is shown.
static HUD: AtomicBool = AtomicBool::new(false);
/// The bottom-right vehicle speedometer is enabled (default off; only drawn in vehicles).
static SPEEDO: AtomicBool = AtomicBool::new(false);
/// Speedometer display unit: `false` = MPH (default), `true` = KM/H.
static SPEEDO_METRIC: AtomicBool = AtomicBool::new(false);
/// Top-center pipeline compilation progress banner (default on; shown while pipelines compile).
static PIPELINE_BANNER: AtomicBool = AtomicBool::new(true);
/// The menu is open (and has the input).
static MENU: AtomicBool = AtomicBool::new(false);

/// Resolves whether the F3 HUD starts shown: explicit `VICTORY_PANEL` env var
/// wins; otherwise falls back to the persisted `hud_shown` setting in
/// `overlay.txt` (default off on first run).
fn hud_initial_state(env_panel: Option<&std::ffi::OsStr>, saved_shown: Option<&str>) -> bool {
    if let Some(v) = env_panel {
        return !matches!(v.to_string_lossy().trim().to_ascii_lowercase().as_str(), "" | "0" | "off" | "false");
    }
    saved_shown.is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "on" | "true"))
}

fn hud_at_start() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let env = std::env::var_os("VICTORY_PANEL");
        let saved_val = saved("hud_shown");
        if hud_initial_state(env.as_deref(), saved_val.as_deref()) {
            HUD.store(true, Relaxed);
        }
    });
}

/// Whether the compact HUD is shown.
pub(crate) fn hud_shown() -> bool {
    hud_at_start();
    enabled() && HUD.load(Relaxed)
}

/// Whether the menu is open.
pub(crate) fn menu_open() -> bool {
    enabled() && MENU.load(Relaxed)
}

/// Whether the F1 menu or Account Picker is open and wants pointer/text interaction.
pub(crate) fn overlay_active() -> bool {
    MENU.load(Relaxed) || picker::is_open()
}

/// Whether the menu or in-game Account Picker blocks keyboard/controller input
/// from reaching the title (its window's input messages and the emulated
/// GameInput's readings). When `VICTORY_MENU_PASSTHROUGH` is enabled, input
/// passes through to the game unless a menu text box has keyboard focus.
pub fn captured() -> bool {
    if picker::is_open() {
        return true;
    }
    if !MENU.load(Relaxed) {
        return false;
    }
    !crate::live::MENU_PASSTHROUGH.get() || ui::wants_keyboard()
}

/// Whether the cursor is to be hidden inside the window while the menu does
/// not have the mouse (the menu's "Hide cursor", `VICTORY_HIDE_CURSOR`).
pub fn hide_cursor() -> bool {
    crate::live::HIDE_CURSOR.get()
}

/// Sets the F3 HUD visibility and persists it to `overlay.txt` across restarts.
pub(crate) fn set_hud(shown: bool) {
    hud_at_start();
    if HUD.swap(shown, Relaxed) != shown {
        save("hud_shown", if shown { "1" } else { "0" });
        tracing::info!(shown, "overlay: the HUD (F3)");
    }
}

pub(crate) fn toggle_hud() {
    hud_at_start();
    let shown = !HUD.fetch_xor(true, Relaxed);
    save("hud_shown", if shown { "1" } else { "0" });
    tracing::info!(shown, "overlay: the HUD (F3)");
}

/// The switch's own spelling: `0`, `off` or `false` (ASCII case and
/// surrounding space ignored) is off; anything else, including an empty
/// value, is on.
fn switch_off(value: &str) -> bool {
    matches!(value.trim().to_ascii_lowercase().as_str(), "0" | "off" | "false")
}

/// Resolves whether the KeyHint legend starts on. `VICTORY_KEYHINT` wins;
/// otherwise the saved `keyhint_shown` setting, on when neither says
/// otherwise. With the overlay itself off it never shows.
fn keyhint_initial_state(env: Option<&std::ffi::OsStr>, saved: Option<&str>, overlay_on: bool) -> bool {
    if !overlay_on {
        return false;
    }
    match env {
        Some(value) => !switch_off(&value.to_string_lossy()),
        None => saved.is_none_or(|value| !switch_off(value)),
    }
}

/// The KeyHint legend is requested (F4; saved in `overlay.txt`).
static KEYHINT: AtomicBool = AtomicBool::new(false);
/// `VICTORY_KEYHINT`, read once: `Some(false)` is the switch off, `Some(true)`
/// on, `None` not set.
static KEYHINT_ENV: OnceLock<Option<bool>> = OnceLock::new();

fn keyhint_env() -> Option<bool> {
    *KEYHINT_ENV.get_or_init(|| {
        std::env::var_os("VICTORY_KEYHINT").map(|value| !switch_off(&value.to_string_lossy()))
    })
}

fn keyhint_at_start() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let saved = saved("keyhint_shown");
        let env = std::env::var_os("VICTORY_KEYHINT");
        KEYHINT.store(keyhint_initial_state(env.as_deref(), saved.as_deref(), enabled()), Relaxed);
    });
}

/// Whether the KeyHint legend is shown: the overlay and `VICTORY_KEYHINT` on,
/// and F4's choice (on unless turned off).
pub(crate) fn keyhint_shown() -> bool {
    keyhint_at_start();
    enabled() && keyhint_env() != Some(false) && KEYHINT.load(Relaxed)
}

/// Enables or disables the KeyHint legend and persists the choice to
/// `overlay.txt`. `VICTORY_KEYHINT=0` keeps it off whatever the menu says.
pub(crate) fn set_keyhint(shown: bool) {
    keyhint_at_start();
    if keyhint_env() == Some(false) {
        return;
    }
    if KEYHINT.swap(shown, Relaxed) != shown {
        save("keyhint_shown", if shown { "1" } else { "0" });
        tracing::info!(shown, "overlay: the KeyHint legend");
    }
}

pub(crate) fn toggle_keyhint() {
    keyhint_at_start();
    if keyhint_env() == Some(false) {
        tracing::info!("overlay: the KeyHint legend stays off (VICTORY_KEYHINT=0)");
        return;
    }
    let shown = !KEYHINT.fetch_xor(true, Relaxed);
    save("keyhint_shown", if shown { "1" } else { "0" });
    tracing::info!(shown, "overlay: the KeyHint legend (F4)");
}

fn speedo_at_start() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let on = saved("vehicle_speedo")
            .is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "on" | "true"));
        SPEEDO.store(on, Relaxed);
        feed::set_speedo_enabled(enabled() && on);
        let metric = saved("vehicle_speedo_unit")
            .is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "kmh" | "kph" | "metric" | "1"));
        SPEEDO_METRIC.store(metric, Relaxed);
    });
}

/// Whether the bottom-right vehicle speedometer toggle is enabled (default off).
pub(crate) fn speedo_enabled() -> bool {
    speedo_at_start();
    enabled() && SPEEDO.load(Relaxed)
}

/// Whether the bottom-right vehicle speedometer should be drawn this frame
/// (enabled AND player is currently inside a vehicle).
pub(crate) fn speedo_shown() -> bool {
    speedo_enabled() && feed::speedo_active()
}

/// Enables or disables the bottom-right vehicle speedometer and persists the
/// choice to `overlay.txt`.
pub(crate) fn set_speedo(shown: bool) {
    speedo_at_start();
    if SPEEDO.swap(shown, Relaxed) != shown {
        save("vehicle_speedo", if shown { "1" } else { "0" });
        tracing::info!(shown, "overlay: vehicle speedometer");
    }
    feed::set_speedo_enabled(enabled() && shown);
}

/// Whether the vehicle speedometer uses KM/H (`true`) instead of MPH (`false`).
pub(crate) fn speedo_metric() -> bool {
    speedo_at_start();
    SPEEDO_METRIC.load(Relaxed)
}

/// Sets the vehicle speedometer display unit (`false` = MPH, `true` = KM/H)
/// and persists it to `overlay.txt`.
pub(crate) fn set_speedo_metric(metric: bool) {
    speedo_at_start();
    if SPEEDO_METRIC.swap(metric, Relaxed) != metric {
        save("vehicle_speedo_unit", if metric { "kmh" } else { "mph" });
    }
}

fn pipeline_banner_initial_state(env_val: Option<&std::ffi::OsStr>, saved_val: Option<&str>) -> bool {
    if let Some(v) = env_val {
        return !matches!(v.to_string_lossy().trim().to_ascii_lowercase().as_str(), "" | "0" | "off" | "false");
    }
    saved_val.is_none_or(|v| !matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "off" | "false"))
}

fn pipeline_banner_at_start() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let env = std::env::var_os("VICTORY_PIPELINE_BANNER");
        let saved_val = saved("pipeline_banner");
        PIPELINE_BANNER.store(pipeline_banner_initial_state(env.as_deref(), saved_val.as_deref()), Relaxed);
    });
}

/// Whether the top-center pipeline compile progress bar is enabled (default on).
pub(crate) fn pipeline_banner_enabled() -> bool {
    pipeline_banner_at_start();
    enabled() && PIPELINE_BANNER.load(Relaxed)
}

/// Enables or disables the top-center pipeline compile progress bar and persists
/// the choice to `overlay.txt`.
pub(crate) fn set_pipeline_banner(shown: bool) {
    pipeline_banner_at_start();
    if PIPELINE_BANNER.swap(shown, Relaxed) != shown {
        save("pipeline_banner", if shown { "1" } else { "0" });
        tracing::info!(shown, "overlay: pipeline compile banner");
    }
}

pub(crate) fn set_menu(open: bool) {
    if !enabled() || MENU.swap(open, Relaxed) == open {
        return;
    }
    feed::set_menu_open(overlay_active());
    tracing::info!(open, "overlay: the menu (F1); while open the title gets no keyboard or mouse unless pass-through is on");
    input::menu_changed(open);
}

/// The upscaler serving the title's FidelityFX, as the Stats tab names it
/// (`victory_hle::modules::fidelityfx`); `None`: the title's own.
static UPSCALER: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

/// Whether [`set_upscaler`] named one at all: read where the name itself is
/// not needed (`overlay::taa`), without the lock.
static UPSCALER_NAMED: AtomicBool = AtomicBool::new(false);

/// Names the upscaler for the Stats tab (read-only there).
pub fn set_upscaler(line: String) {
    *UPSCALER.lock().unwrap_or_else(|e| e.into_inner()) = Some(line);
    UPSCALER_NAMED.store(true, Relaxed);
}

/// Whether an upscaler of ours answers in place of the title's own: one was
/// named ([`set_upscaler`]).
pub(crate) fn upscaler_named() -> bool {
    UPSCALER_NAMED.load(Relaxed)
}

/// The FSR version the menu chose while playing (3 or 4; 0: none chosen).
static FSR_VERSION: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

pub(crate) fn choose_fsr_version(version: &str) {
    let version = if version == "4" { 4 } else { 3 };
    FSR_VERSION.store(version, std::sync::atomic::Ordering::Relaxed);
}

/// The FSR version the menu chose while playing: 3 or 4.
pub fn fsr_version_chosen() -> Option<u8> {
    match FSR_VERSION.load(std::sync::atomic::Ordering::Relaxed) {
        0 => None,
        version => Some(version),
    }
}

/// Told the frame interval in milliseconds whenever the menu changes it
/// (0: no wait), so the title's own limiter and step follow.
static ON_INTERVAL: std::sync::OnceLock<Box<dyn Fn(f64) + Send + Sync>> = std::sync::OnceLock::new();

pub fn on_frame_interval(f: impl Fn(f64) + Send + Sync + 'static) {
    let _ = ON_INTERVAL.set(Box::new(f));
}

pub(crate) fn frame_interval(ms: f64) {
    if let Some(f) = ON_INTERVAL.get() {
        f(ms);
    }
}

/// What [`set_upscaler`] named last.
pub(crate) fn upscaler() -> Option<String> {
    UPSCALER.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

/// Pixels per egui point for a picture `height` lines high, at the scale
/// asked for (`crate::live::OVERLAY_SCALE`, from `VICTORY_OVERLAY_SCALE`).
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

    #[test]
    fn hud_visibility_persists_with_env_override() {
        use std::ffi::OsStr;
        assert!(!hud_initial_state(None, None));
        assert!(!hud_initial_state(None, Some("0")));
        assert!(hud_initial_state(None, Some("1")));
        assert!(hud_initial_state(Some(OsStr::new("1")), Some("0")));
        assert!(!hud_initial_state(Some(OsStr::new("0")), Some("1")));
    }

    #[test]
    fn pipeline_banner_defaults_on_and_respects_saved_and_env() {
        use std::ffi::OsStr;
        assert!(pipeline_banner_initial_state(None, None));
        assert!(pipeline_banner_initial_state(None, Some("1")));
        assert!(!pipeline_banner_initial_state(None, Some("0")));
        assert!(!pipeline_banner_initial_state(Some(OsStr::new("0")), Some("1")));
        assert!(pipeline_banner_initial_state(Some(OsStr::new("1")), Some("0")));
    }

    #[test]
    fn keyhint_defaults_on_only_with_the_overlay_and_env_zero_disables_it() {
        use std::ffi::OsStr;
        // On by default, but only while the overlay itself is on.
        assert!(keyhint_initial_state(None, None, true));
        assert!(!keyhint_initial_state(None, None, false));
        // VICTORY_KEYHINT=0 is the switch, and wins over the saved setting.
        assert!(!keyhint_initial_state(Some(OsStr::new("0")), None, true));
        assert!(!keyhint_initial_state(Some(OsStr::new("off")), None, true));
        assert!(!keyhint_initial_state(Some(OsStr::new(" false ")), Some("1"), true));
        // An explicit on wins over a saved off, as the other switches do.
        assert!(keyhint_initial_state(Some(OsStr::new("1")), Some("0"), true));
        assert!(keyhint_initial_state(Some(OsStr::new("on")), Some("0"), true));
        // F4's saved choice stands when the switch is not set.
        assert!(!keyhint_initial_state(None, Some("0"), true));
        assert!(keyhint_initial_state(None, Some("1"), true));
        // And nothing shows with the overlay off, whatever the switch says.
        assert!(!keyhint_initial_state(Some(OsStr::new("1")), None, false));
        assert!(!keyhint_initial_state(None, Some("1"), false));
    }

    #[test]
    fn menu_open_feed_stays_true_with_passthrough_enabled() {
        let prev_pt = crate::live::MENU_PASSTHROUGH.get();
        let prev_menu = MENU.load(Relaxed);
        crate::live::MENU_PASSTHROUGH.store(true);
        MENU.store(false, Relaxed);
        feed::set_menu_open(false);

        set_menu(true);
        assert!(feed::menu_open(), "feed::menu_open must stay true while menu is open even with Move: ON");
        assert!(!captured(), "captured stays false with Move: ON and no focused text box");

        set_menu(false);
        assert!(!feed::menu_open());

        MENU.store(prev_menu, Relaxed);
        crate::live::MENU_PASSTHROUGH.store(prev_pt);
        feed::set_menu_open(overlay_active());
    }
}

