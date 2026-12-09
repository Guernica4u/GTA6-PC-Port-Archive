//! The title's own temporal anti-aliasing is **bypassed by default** while an
//! external upscaler answers (`VICTORY_KEEP_GAME_TAA=1` keeps it).
//!
//! With NVIDIA DLSS or AMD FSR active, the upscaler already does the
//! temporal filtering from the same jittered frames; the title's own TAA
//! pass on top of it filters them a second time (and adds its own jitter on
//! the upscaler's), which softens the picture and can ghost. While one of our
//! upscalers answers the title's FidelityFX imports ([`external_active`]),
//! the layer holds the title's `taa` level at 0 -- no console TAA pass --
//! unless the user set that level themselves (the overlay's Graphics tab, or
//! `VICTORY_TITLE_QUALITY=taa=N`), or `VICTORY_KEEP_GAME_TAA=1` asks for the
//! title's pass back.
//!
//! The default was parked on "keep" pending a visual A/B of the console
//! TAA pass: run with the pass on, it leaves its dither/stipple pattern on
//! transparent surfaces (visible as a hatch on car glass and on window panes
//! seen against other windows); with `VICTORY_TITLE_QUALITY=taa=0` those
//! stripes are gone or near-gone, and the upscaler's temporal filter takes
//! its place. That verification is why the bypass is the default now.
//!
//! The precedence is the one of the upstream patch: an explicit level wins
//! over the bypass, the bypass wins over the title's own, and no other knob
//! is touched.
//!
//! Ported from gamingwithhomie/larp #518 (GPL-3.0-or-later).

use std::sync::OnceLock;
use std::sync::atomic::{AtomicI32, Ordering::Relaxed};

/// The title's `taa` member, by the name it has in
/// `victory_loader::title_quality::KNOBS`.
pub const TAA: &str = "taa";

/// `VICTORY_KEEP_GAME_TAA`: defaults to **off** (the bypass) while an external
/// upscaler answers, as upstream larp #518 documents; the earlier "keep"
/// default was a guard pending the visual A/B of the console TAA pass now
/// recorded in this module's doc. `VICTORY_KEEP_GAME_TAA=1` (`1`/`true`/`on`/
/// `yes`) keeps the title's own pass; `0`/`false`/`off`/`no` and unset take
/// the bypass. `title_settings` waits for the boot init DAG (`+0x0984_4898`)
/// and listener singletons (`+0x07b9_7610`, `+0x0861_5fe8`, `+0x07bc_7e78`)
/// before requesting `taa = 0` so `+0x577d480` / `+0x2a615de` do not fault.
pub fn keep_game_taa() -> bool {
    static KEEP: OnceLock<bool> = OnceLock::new();
    *KEEP.get_or_init(|| switch_on(std::env::var("VICTORY_KEEP_GAME_TAA").ok().as_deref()))
}

/// Whether the switch's text (`VICTORY_KEEP_GAME_TAA`) asks for the title's TAA back.
fn switch_on(value: Option<&str>) -> bool {
    value.is_some_and(|v| {
        let v = v.trim();
        v == "1" || v.eq_ignore_ascii_case("true") || v.eq_ignore_ascii_case("on") || v.eq_ignore_ascii_case("yes")
    })
}

/// Whether an external upscaler answers in place of the title's own: the
/// overlay has a name for one only when a provider of ours
/// (`victory_hle::modules::fidelityfx`) served the title's FidelityFX
/// imports, so a run with none is the title's own upscaler, which is not
/// external.
///
/// (Upstream also counts DittoSR; this tree has no DittoSR provider.)
pub fn external_active() -> bool {
    super::upscaler_named()
}

/// The level the user chose for the `taa` knob this run, `None` if they did
/// not: from the overlay's menu, or from `VICTORY_TITLE_QUALITY=taa=N` at
/// launch.
static CHOSEN: AtomicI32 = AtomicI32::new(-1);

/// The `taa` level the user chose, if any.
pub fn chosen() -> Option<u32> {
    match CHOSEN.load(Relaxed) {
        -1 => None,
        level => u32::try_from(level).ok(),
    }
}

/// Records the user's own `taa` choice: it wins over the bypass from then
/// on, and after the title puts another level back.
pub fn choose(level: u32) {
    CHOSEN.store(i32::try_from(level).unwrap_or(i32::MAX), Relaxed);
}

/// The value the layer writes into a setting named `key`: the user's
/// explicit level if they set one; otherwise 0 for the title's `taa` while
/// an external upscaler answers and `VICTORY_KEEP_GAME_TAA` is off;
/// otherwise nothing (the title's own value stands).
///
/// The rule of larp-hle's `effective_block_value`, ported (larp #518).
pub fn forced_value(key: &str, explicit: Option<f64>, external_upscaler: bool, keep_taa: bool) -> Option<f64> {
    if explicit.is_some() {
        return explicit;
    }
    if key == TAA && external_upscaler && !keep_taa {
        return Some(0.0);
    }
    None
}

/// Whether the title's TAA is the layer's to turn off: an external upscaler
/// answers, the user did not choose a level, and the opt-out is off.
pub fn bypasses(explicit: bool, external_upscaler: bool, keep_taa: bool) -> bool {
    !explicit && external_upscaler && !keep_taa
}

/// [`bypasses`] as the run stands now.
pub fn bypassing() -> bool {
    bypasses(chosen().is_some(), external_active(), keep_game_taa())
}

/// What the layer wants the title's `taa` to hold now (`None`: nothing to
/// say): the user's own level, or 0 while [`bypassing`].
pub fn forced_taa() -> Option<u32> {
    forced_value(TAA, chosen().map(f64::from), external_active(), keep_game_taa()).map(|v| v as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_switch_defaults_to_bypass_and_1_true_on_or_yes_keeps() {
        assert!(!switch_on(None), "unset takes the bypass (upstream default; the visual A/B is in the module doc)");
        for on in ["1", " 1 ", "true", "TRUE", " on ", "on", "Yes"] {
            assert!(switch_on(Some(on)), "{on:?} keeps the title's TAA");
        }
        for bypass in ["", "0", "false", "off", "no", "2", "1x", "truex"] {
            assert!(!switch_on(Some(bypass)), "{bypass:?} takes the bypass");
        }
    }

    #[test]
    fn the_default_keeps_the_title_taa_out_while_the_upscaler_answers() {
        // Unset switch (the default) + external upscaler: the title's taa is 0.
        assert!(!switch_on(None), "the default is the bypass");
        assert!(bypasses(false, true, switch_on(None)));
        assert_eq!(forced_value(TAA, None, true, switch_on(None)), Some(0.0));
    }

    #[test]
    fn an_external_upscaler_forces_taa_to_0() {
        // DLSS or FSR answers: the title's TAA is 0, no TAA and no jitter.
        assert_eq!(forced_value(TAA, None, true, false), Some(0.0));
        // The title's own upscaler leaves the title's default (1) alone.
        assert_eq!(forced_value(TAA, None, false, false), None);
        // No other setting is touched.
        assert_eq!(forced_value("sharpen", None, true, false), None);
        assert_eq!(forced_value("directionalShadowQuality", None, true, false), None);
        assert!(bypasses(false, true, false));
        assert!(!bypasses(false, false, false));
    }

    #[test]
    fn an_explicit_taa_choice_wins() {
        // The menu's or VICTORY_TITLE_QUALITY's level, whatever it is.
        assert_eq!(forced_value(TAA, Some(1.0), true, false), Some(1.0));
        assert_eq!(forced_value(TAA, Some(2.0), true, false), Some(2.0));
        assert_eq!(forced_value(TAA, Some(0.0), true, false), Some(0.0));
        assert!(!bypasses(true, true, false));
    }

    #[test]
    fn keep_game_taa_wins() {
        // VICTORY_KEEP_GAME_TAA=1: the title's pass stays even with DLSS or FSR.
        assert_eq!(forced_value(TAA, None, true, true), None);
        assert!(!bypasses(false, true, true));
        // An explicit level still stands on its own.
        assert_eq!(forced_value(TAA, Some(2.0), true, true), Some(2.0));
    }
}
