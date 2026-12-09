//! VRR-aware pacing: how a frame is handed to the display.
//!
//! The title paces itself on the console's frame events ([`crate::frame`]): a
//! clock ticks at its frame interval and the flip wait sleeps to a tick. That
//! is right on a fixed-refresh display. On a variable-refresh one the display
//! can show a frame as soon as it is made, so sleeping to the tick only adds
//! latency and jitter (a late wake shows as a frame over 20 ms): the frame
//! should be handed to `IDXGISwapChain::Present`, which the waitable swap
//! chain paces (`DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT`), instead.
//!
//! What this tree can know about VRR:
//!
//! - DXGI exposes no variable-refresh query (`IDXGIOutput6::GetDesc1` reports
//!   HDR, not VRR), and the display-configuration APIs available here have no
//!   VRR state either, so *whether the display is in VRR mode cannot be read*.
//! - What can be read is what VRR presentation needs: tearing presentation
//!   (`DXGI_FEATURE_PRESENT_ALLOW_TEARING`, which [`crate::host`] already asks
//!   the factory) and whether the swap chain was really made with the
//!   frame-latency waitable flag and gave its waitable object
//!   ([`crate::host::present`]).
//! - `VICTORY_VRR=1` is therefore an attestation by the user that the display
//!   is in VRR mode (the launcher can set it from a checkbox later); the
//!   decision still requires the two capabilities above and falls back to the
//!   fixed ticks when either is missing. `VICTORY_VRR=0` turns it off. Unset
//!   (`auto`) is safe: no change, because no cheap evidence exists.
//!
//! With VRR attested the flip wait no longer sleeps to the clock's tick, a
//! frame cap included: the cap stays the rate the title is told (the loader
//! patches its own limiter to it) and gets no sleeping in its name, because
//! the display, through the present, decides when the next frame goes out. A
//! fixed cadence is kept where it is needed: frame generation (its generated
//! frames must not desync), a swap chain without the waitable object, or a
//! factory without tearing presentation. `VICTORY_VRR=0` or a cap with it off
//! is the way back; the latch below bounds a display that cannot keep up.
//!
//! The decision is pure ([`plan`]) and unit-tested. [`Presenter`](crate::host)
//! and the frame clock share the thin runtime side: [`set_swap_chain`] once,
//! [`note_present_wait`] per present, [`flip_wait_softened`] per flip wait,
//! with a latch ([`Latch`]) so a display that cannot keep up falls back to the
//! fixed ticks on its own.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// The frame rate the run is asked to keep ([`crate::frame`]).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Cap {
    /// The title's own interval (no `VICTORY_FRAME_INTERVAL_MS`).
    Title,
    /// `VICTORY_FRAME_INTERVAL_MS` at a positive interval (the title's nominal
    /// rate; the loader tells the title the same).
    Ours,
    /// `VICTORY_FRAME_INTERVAL_MS=0`: no wait to soften.
    Uncapped,
}

/// `VICTORY_VRR`: what the user says about the display.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum VrrSwitch {
    /// `=0` (or `off`/`false`/`no`): fixed ticks, as before.
    Off,
    /// Unset (or unreadable): fixed ticks, because VRR state cannot be read.
    Auto,
    /// `=1` (or `on`/`true`/`yes`): the display is in VRR mode.
    On,
}

impl VrrSwitch {
    /// Reads `VICTORY_VRR` (`=0`/`=1`, `auto`); anything not understood is
    /// [`VrrSwitch::Auto`], the safe default.
    pub(crate) fn parse(value: Option<&str>) -> Self {
        match value.map(str::trim) {
            Some(v)
                if v.eq_ignore_ascii_case("0")
                    || v.eq_ignore_ascii_case("off")
                    || v.eq_ignore_ascii_case("false")
                    || v.eq_ignore_ascii_case("no") =>
            {
                Self::Off
            }
            Some(v)
                if v.eq_ignore_ascii_case("1")
                    || v.eq_ignore_ascii_case("on")
                    || v.eq_ignore_ascii_case("true")
                    || v.eq_ignore_ascii_case("yes") =>
            {
                Self::On
            }
            _ => Self::Auto,
        }
    }

    fn read() -> Self {
        static SWITCH: std::sync::OnceLock<VrrSwitch> = std::sync::OnceLock::new();
        *SWITCH.get_or_init(|| Self::parse(std::env::var("VICTORY_VRR").ok().as_deref()))
    }
}

/// What the swap chain and the display can do, as the presenter found them.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub(crate) struct SwapChain {
    /// Tearing presentation is offered by the factory and the swap chain was
    /// made with it (what VRR in a window needs).
    pub(crate) tearing: bool,
    /// The swap chain was made with the frame-latency waitable flag and its
    /// waitable object is live.
    pub(crate) waitable: bool,
    /// Frame generation (FFX's or DLSS-G's proxy swap chain) owns pacing.
    pub(crate) framegen: bool,
}

/// What can be said about VRR here: the state itself is not readable, only
/// what it needs.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum State {
    /// Tearing or a waitable swap chain is missing: nothing to hand pacing to.
    Unsupported,
    /// Both are there; whether the display is in VRR mode is unknown.
    Capable,
    /// Both are there and `VICTORY_VRR=1` attests the display is in VRR mode.
    Asserted,
}

/// What the state is, given the switch and the capabilities.
pub(crate) fn state(switch: VrrSwitch, swap: SwapChain) -> State {
    if !swap.tearing || !swap.waitable {
        State::Unsupported
    } else if switch == VrrSwitch::On {
        State::Asserted
    } else {
        State::Capable
    }
}

/// How many presents may be queued in the waitable swap chain
/// (`IDXGISwapChain2::SetMaximumFrameLatency`): the CPU stays at most this far
/// ahead of what the display has shown, and the wait before each frame's back
/// buffer keeps it there.
pub(crate) const MAX_FRAME_LATENCY: u32 = 2;

/// [`MAX_FRAME_LATENCY`] for a swap chain of `buffers` buffers: one buffer is
/// the one being presented, so at most `buffers - 1` are queued, and a single
/// buffer still takes one.
pub(crate) fn latency_for(buffers: u32) -> u32 {
    buffers.saturating_sub(1).clamp(1, MAX_FRAME_LATENCY)
}

/// The longest the presenter waits for the waitable object before presenting
/// anyway: far longer than any frame, and bounded, so a removed or hung display
/// cannot wedge the run.
pub(crate) const WAITABLE_TIMEOUT: Duration = Duration::from_millis(1000);

/// How a flip wait is answered ([`crate::frame::wait`]).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Tick {
    /// Sleep to the fixed tick, as on a fixed-refresh display.
    Fixed,
    /// Return at once: the present paces the frame (VRR).
    Soft,
}

/// The decision: what the flip wait does, and what the waitable swap chain
/// should be told. Pure, for the test.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct Plan {
    pub(crate) tick: Tick,
    /// `SetMaximumFrameLatency` for the waitable swap chain (0: no waitable
    /// swap chain).
    pub(crate) max_frame_latency: u32,
    /// Why, for the line logged when the swap chain is made.
    pub(crate) why: &'static str,
}

/// The one decision: whether the fixed frame ticks pace the run or the
/// present does.
pub(crate) fn plan(switch: VrrSwitch, cap: Cap, swap: SwapChain) -> Plan {
    let max_frame_latency = if swap.waitable { MAX_FRAME_LATENCY } else { 0 };
    let fixed = |why| Plan {
        tick: Tick::Fixed,
        max_frame_latency,
        why,
    };
    if cap == Cap::Uncapped {
        return fixed("the frame cap is uncapped: no wait to soften");
    }
    if switch == VrrSwitch::Off {
        return fixed("VICTORY_VRR=0");
    }
    if switch == VrrSwitch::Auto {
        return fixed("VRR state cannot be read (DXGI has no query); VICTORY_VRR=1 attests it");
    }
    if swap.framegen {
        return fixed("frame generation paces its own swap chain");
    }
    if !swap.tearing {
        return fixed("the factory does not offer tearing presentation");
    }
    if !swap.waitable {
        return fixed("the swap chain has no frame-latency waitable object");
    }
    Plan {
        tick: Tick::Soft,
        max_frame_latency,
        why: match cap {
            Cap::Ours => {
                "VRR: the waitable swap chain paces the frames (the frame cap stays the title's nominal rate)"
            }
            _ => "VRR: the waitable swap chain paces the frames",
        },
    }
}

/// How many presents in a row must be kept up with (the waitable wait did not
/// time out) before the soft flip wait is used, and how many misses in a row
/// take it back.
pub(crate) const ENGAGE_AFTER: u32 = 3;
/// Misses in a row that take the soft flip wait back (fixed ticks again).
pub(crate) const DISENGAGE_AFTER: u32 = 2;

/// A latch on the soft flip wait: it engages only once the display has kept up
/// with a few presents in a row, and lets go after a couple that it did not, so
/// a wrong `VICTORY_VRR=1` (or a display that fell out of VRR) costs at most a
/// few frames and never desynchronizes the fixed clock.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Latch {
    engaged: bool,
    good: u32,
    bad: u32,
}

impl Latch {
    /// One present's wait (`kept_up`: it did not time out); returns whether
    /// the soft flip wait is in force now.
    pub(crate) fn observe(&mut self, kept_up: bool) -> bool {
        if kept_up {
            self.good = self.good.saturating_add(1);
            self.bad = 0;
        } else {
            self.bad = self.bad.saturating_add(1);
            self.good = 0;
        }
        if !self.engaged && self.good >= ENGAGE_AFTER {
            self.engaged = true;
        }
        if self.engaged && self.bad >= DISENGAGE_AFTER {
            self.engaged = false;
        }
        self.engaged
    }

    pub(crate) fn engaged(self) -> bool {
        self.engaged
    }

    /// The plan stopped asking for the soft flip wait (`VICTORY_VRR=0`, frame
    /// generation came on, ...): fixed ticks from now.
    pub(crate) fn reset(&mut self) {
        *self = Self::default();
    }
}

/// The swap chain's capabilities, as [`set_swap_chain`] found them.
static TEARING: AtomicBool = AtomicBool::new(false);
static WAITABLE: AtomicBool = AtomicBool::new(false);
static FRAMEGEN: AtomicBool = AtomicBool::new(false);
/// Whether the soft flip wait is in force now (read without the latch lock).
static SOFT: AtomicBool = AtomicBool::new(false);
static LATCH: Mutex<Latch> = Mutex::new(Latch {
    engaged: false,
    good: 0,
    bad: 0,
});

fn latch() -> std::sync::MutexGuard<'static, Latch> {
    LATCH.lock().unwrap_or_else(|e| e.into_inner())
}

fn swap_chain() -> SwapChain {
    SwapChain {
        tearing: TEARING.load(Ordering::Relaxed),
        waitable: WAITABLE.load(Ordering::Relaxed),
        framegen: FRAMEGEN.load(Ordering::Relaxed),
    }
}

/// The presenter made (or failed to make) the swap chain: what the decision
/// has to work with from now. Logged once with the decision it gives for the
/// run's frame cap; the per-frame paths only read the atomics.
pub(crate) fn set_swap_chain(tearing: bool, waitable: bool, framegen: bool) {
    TEARING.store(tearing, Ordering::Relaxed);
    WAITABLE.store(waitable, Ordering::Relaxed);
    FRAMEGEN.store(framegen, Ordering::Relaxed);
    let switch = VrrSwitch::read();
    let swap = swap_chain();
    let titled = plan(switch, crate::frame::cap_for_pacing(), swap);
    match state(switch, swap) {
        State::Unsupported => tracing::info!(
            tearing,
            waitable,
            why = titled.why,
            "VRR-aware pacing is off: the fixed frame ticks pace the run"
        ),
        State::Capable => tracing::info!(
            tearing,
            waitable,
            "VRR-aware pacing: the display cannot be asked whether VRR is on (DXGI has no such query), so the fixed frame ticks pace the run; VICTORY_VRR=1 attests a VRR display, VICTORY_WAITABLE_SWAPCHAIN=0 turns the waitable swap chain off"
        ),
        State::Asserted if titled.tick == Tick::Soft => tracing::info!(
            max_frame_latency = titled.max_frame_latency,
            why = titled.why,
            "VRR-aware pacing (VICTORY_VRR=1): the display, through the waitable swap chain, paces the frames"
        ),
        State::Asserted => tracing::info!(
            why = titled.why,
            "VRR-aware pacing (VICTORY_VRR=1) is attested, but the fixed frame ticks pace the run"
        ),
    }
}

/// The frame cap as the decision reads it: [`crate::frame`]'s own interval.
pub(crate) fn cap() -> Cap {
    crate::frame::cap_for_pacing()
}

/// Whether the flip wait returns at once (`crate::frame::wait`): the plan asks
/// for it and the latch has seen the display keep up.
pub(crate) fn flip_wait_softened() -> bool {
    if plan(VrrSwitch::read(), cap(), swap_chain()).tick == Tick::Fixed {
        let mut latch = latch();
        if latch.engaged() {
            latch.reset();
            SOFT.store(false, Ordering::Relaxed);
        }
        return false;
    }
    SOFT.load(Ordering::Relaxed)
}

/// One present's wait for the waitable object (`kept_up`: it did not time
/// out): feeds the latch and says whether the soft flip wait is in force now.
/// Nothing to feed when the plan does not ask for the soft wait.
pub(crate) fn note_present_wait(kept_up: bool) {
    if plan(VrrSwitch::read(), cap(), swap_chain()).tick == Tick::Fixed {
        return;
    }
    let engaged = latch().observe(kept_up);
    SOFT.store(engaged, Ordering::Relaxed);
}

#[cfg(test)]
mod tests {
    use super::*;

    const CAPABLE: SwapChain = SwapChain {
        tearing: true,
        waitable: true,
        framegen: false,
    };

    #[test]
    fn switch_parses_off_on_and_defaults_to_auto() {
        for off in ["0", "off", "OFF", "false", "no", " 0 "] {
            assert_eq!(VrrSwitch::parse(Some(off)), VrrSwitch::Off, "{off:?}");
        }
        for on in ["1", "on", "ON", "true", "yes", " 1 "] {
            assert_eq!(VrrSwitch::parse(Some(on)), VrrSwitch::On, "{on:?}");
        }
        for auto in [None, Some(""), Some("auto"), Some("maybe")] {
            assert_eq!(VrrSwitch::parse(auto), VrrSwitch::Auto, "{auto:?}");
        }
    }

    #[test]
    fn off_keeps_fixed_ticks_even_with_a_capable_swap_chain() {
        let plan = plan(VrrSwitch::Off, Cap::Title, CAPABLE);
        assert_eq!(plan.tick, Tick::Fixed);
        assert_eq!(plan.max_frame_latency, MAX_FRAME_LATENCY);
        assert!(plan.why.contains("VICTORY_VRR=0"));
    }

    #[test]
    fn auto_does_not_guess_a_display_state_it_cannot_read() {
        let plan = plan(VrrSwitch::Auto, Cap::Title, CAPABLE);
        assert_eq!(plan.tick, Tick::Fixed);
        assert!(plan.why.contains("cannot be read"), "{}", plan.why);
    }

    #[test]
    fn attested_vrr_hands_a_title_interval_to_the_waitable_present() {
        let plan = plan(VrrSwitch::On, Cap::Title, CAPABLE);
        assert_eq!(plan.tick, Tick::Soft);
        assert_eq!(plan.max_frame_latency, MAX_FRAME_LATENCY);
        assert!(plan.why.contains("VRR"), "{}", plan.why);
    }

    #[test]
    fn an_explicit_cap_is_softened_too_and_stays_the_nominal_rate() {
        let softened = plan(VrrSwitch::On, Cap::Ours, CAPABLE);
        assert_eq!(softened.tick, Tick::Soft);
        assert!(softened.why.contains("nominal rate"), "{}", softened.why);
        // Off, the cap is enforced by the fixed ticks again.
        let enforced = plan(VrrSwitch::Off, Cap::Ours, CAPABLE);
        assert_eq!(enforced.tick, Tick::Fixed);
    }

    #[test]
    fn an_uncapped_run_has_no_wait_to_soften() {
        let plan = plan(VrrSwitch::On, Cap::Uncapped, CAPABLE);
        assert_eq!(plan.tick, Tick::Fixed);
        assert!(plan.why.contains("uncapped"), "{}", plan.why);
    }

    #[test]
    fn frame_generation_keeps_its_own_pacing() {
        let mut swap = CAPABLE;
        swap.framegen = true;
        let plan = plan(VrrSwitch::On, Cap::Title, swap);
        assert_eq!(plan.tick, Tick::Fixed);
        assert!(plan.why.contains("frame generation"), "{}", plan.why);
    }

    #[test]
    fn a_missing_capability_falls_back_cleanly() {
        let mut no_tearing = CAPABLE;
        no_tearing.tearing = false;
        let untearable = plan(VrrSwitch::On, Cap::Title, no_tearing);
        assert_eq!(untearable.tick, Tick::Fixed);
        assert!(untearable.why.contains("tearing"), "{}", untearable.why);
        assert_eq!(untearable.max_frame_latency, MAX_FRAME_LATENCY);

        let mut no_waitable = CAPABLE;
        no_waitable.waitable = false;
        let unpaced = plan(VrrSwitch::On, Cap::Title, no_waitable);
        assert_eq!(unpaced.tick, Tick::Fixed);
        assert!(unpaced.why.contains("waitable"), "{}", unpaced.why);
        assert_eq!(
            unpaced.max_frame_latency, 0,
            "no waitable swap chain to tell a latency"
        );
    }

    #[test]
    fn state_says_what_the_tree_can_know() {
        let unsupported = SwapChain {
            tearing: false,
            waitable: true,
            framegen: false,
        };
        assert_eq!(state(VrrSwitch::On, unsupported), State::Unsupported);
        let no_waitable = SwapChain {
            tearing: true,
            waitable: false,
            framegen: false,
        };
        assert_eq!(state(VrrSwitch::On, no_waitable), State::Unsupported);
        assert_eq!(state(VrrSwitch::Auto, CAPABLE), State::Capable);
        assert_eq!(state(VrrSwitch::Off, CAPABLE), State::Capable);
        assert_eq!(state(VrrSwitch::On, CAPABLE), State::Asserted);
    }

    #[test]
    fn frame_latency_is_bounded_by_the_buffers() {
        assert_eq!(latency_for(0), 1);
        assert_eq!(latency_for(1), 1);
        assert_eq!(latency_for(2), 1);
        assert_eq!(latency_for(3), MAX_FRAME_LATENCY);
        assert_eq!(latency_for(4), MAX_FRAME_LATENCY);
        assert_eq!(latency_for(16), MAX_FRAME_LATENCY);
        assert!(MAX_FRAME_LATENCY >= 1);
    }

    #[test]
    fn the_waitable_wait_is_bounded_and_longer_than_a_frame() {
        assert!(WAITABLE_TIMEOUT >= Duration::from_millis(100));
        assert!(WAITABLE_TIMEOUT <= Duration::from_secs(5));
    }

    #[test]
    fn latch_engages_after_three_kept_up_presents_and_lets_go_after_two_misses() {
        let mut latch = Latch::default();
        assert!(!latch.observe(true));
        assert!(!latch.observe(true));
        assert!(!latch.engaged(), "two in a row is not enough");
        assert!(latch.observe(true), "three in a row engages");
        assert!(latch.engaged());
        assert!(latch.observe(false), "one miss keeps it");
        assert!(latch.engaged());
        assert!(!latch.observe(false), "two misses in a row let go");
        assert!(!latch.engaged());
        // A miss in between does not engage it either.
        assert!(!latch.observe(true));
        assert!(!latch.observe(true));
        assert!(!latch.observe(false));
        assert!(!latch.observe(true));
        assert!(!latch.observe(true));
        assert!(!latch.engaged());
        assert!(latch.observe(true));
        assert!(latch.engaged());
        assert!(latch.observe(true), "good presents keep it engaged");
        assert!(latch.engaged());
    }

    #[test]
    fn latch_reset_returns_to_the_fixed_ticks() {
        let mut latch = Latch::default();
        for _ in 0..ENGAGE_AFTER {
            latch.observe(true);
        }
        assert!(latch.engaged());
        latch.reset();
        assert!(!latch.engaged());
        assert!(!latch.observe(true), "the count starts again from zero");
    }
}
