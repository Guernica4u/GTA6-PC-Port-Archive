//! `VICTORY_ASYNC_COMPUTE=1`: our own compute stand-in work (the no-RT
//! ambient/AO/reflection stand-ins of [`crate::ambient`]) on the host's
//! optional async compute queue, beside the drawing queue.
//!
//! Recon, and why this routes what it routes:
//!
//! - The stand-ins do not record into a submission of their own:
//!   [`crate::ambient::after`] records its dispatches into the title's
//!   command list, at the point the dispatch it stands in for was translated
//!   (many commands follow in that list). There is no clean point at which to
//!   lift a pass out: the list's later commands may read what the stand-in
//!   wrote (that is the stand-in's whole purpose), and a cut would have to
//!   transition every texture the list names from and back to the state the
//!   list leaves it in, which the recording does not know at that point.
//!   [`Unit::ExtractedPass`] therefore always falls back to the drawing queue
//!   ([`Fallback::PassNotExtractable`]); the decision table keeps the class so
//!   the day a pass can be proven self-contained is a change here, not in the
//!   host.
//! - The one unit that can move without such a proof is the whole title
//!   submission that carries the stand-ins: a closed, self-contained set of
//!   commands whose ordering against the drawing queue the host already
//!   enforces (`Host::order`, the cross-queue `FlightTouch` conflicts and
//!   `sends_at`). So with this switch on, and only when a title compute
//!   submission carries stand-in work, that submission goes to
//!   [`crate::queues::COMPUTE`]; the rest of the title's compute work keeps
//!   the queue it had (the drawing queue, unless `VICTORY_ASYNC_COMPUTE_QUEUE`
//!   already routes all of it).
//!
//! Ordering is the job of a fence plan ([`FencePlan`]): the routed submission
//! waits for what the host proves it reads (`FlightTouch` conflicts with the
//! drawing flights, `sends_at` uploads, setup syncs — the waits the merged
//! queue switch uses; with `VICTORY_ASYNC_COMPUTE_STRICT=1` for *every*
//! drawing submission before it instead), and the drawing queue waits for the
//! routed submission before its next one reads the results (`sends_at`, which
//! no proof can miss). The strict variant is for bisecting a hazard, not for
//! speed: it trades all overlap for one wait.
//!
//! Everything is off unless asked for: with the switch unset (or `0`) the
//! routing is not consulted for anything but a single cached switch read, and
//! the default path is exactly the host's behaviour before this module. The
//! existing `VICTORY_ASYNC_COMPUTE_QUEUE` interaction is documented at
//! [`Switches`]; `VICTORY_ONE_QUEUE=1` wins over both.
//!
//! Bounded: at most [`DEFAULT_MAX`] stand-in submissions a frame are routed
//! (`VICTORY_ASYNC_COMPUTE_MAX`, default 4); the rest fall back to the drawing
//! queue. Upstream's PR #280 was closed on HOLD for needing a rebase and an
//! in-game A/B, and the A/B of this switch is owed as well: nothing here has
//! been measured in the title. [`crate::queues`] notes that the second *direct*
//! queue yields ~0.0 overlap on WDDM while adding cross-queue waits, so the
//! point of this slice is to make the selected work and its fence plan
//! possible and measurable, not to claim a win.

use std::ffi::OsStr;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock};

/// The switch that routes stand-in-bearing title submissions to the async
/// compute queue: `VICTORY_ASYNC_COMPUTE=1` (only `1`; as
/// `VICTORY_ASYNC_COMPUTE_QUEUE`, any other value is off).
pub(crate) const SWITCH: &str = "VICTORY_ASYNC_COMPUTE";
/// The per-frame bound: `VICTORY_ASYNC_COMPUTE_MAX` (default [`DEFAULT_MAX`],
/// `0` routes none).
pub(crate) const MAX_SWITCH: &str = "VICTORY_ASYNC_COMPUTE_MAX";
/// `VICTORY_ASYNC_COMPUTE_STRICT=1`: route with a GPU wait for every drawing
/// submission before it instead of the conflict waits the host proves (see
/// [`crate::async_compute::strict`] and [`FencePlan`]). Off by default: the
/// proof is the same one the existing async queue switch relies on.
pub(crate) const STRICT_SWITCH: &str = "VICTORY_ASYNC_COMPUTE_STRICT";

/// Routes a frame when the switch is on and the bound is not given.
pub(crate) const DEFAULT_MAX: u32 = 4;
/// The largest bound accepted (a frame's stand-in submissions beyond it are
/// a sign of a wrong switch, not of work to overlap).
pub(crate) const MAX_ALLOWED: u32 = 64;

/// Whether the routing switch is on: it is, and is `1`; and
/// `VICTORY_ONE_QUEUE=1` takes the whole async compute queue away from it.
///
/// `VICTORY_ASYNC_COMPUTE_QUEUE` (the existing switch, off by default, see
/// [`crate::queues`]) routes *every* title compute-queue submission to the
/// async queue. This switch routes only the ones that carry our stand-in
/// work, and leaves the rest of the title's compute submissions where they
/// were. With both on, the routing decision is the existing switch's (the
/// queues are already separate) and this module only accounts the stand-in
/// submissions and their fence plan; with only this one on, the async compute
/// queue exists for the stand-in submissions alone. The switch does nothing
/// without submissions sent ahead (`VICTORY_LATE_WAIT=1` or
/// `VICTORY_RELAY=1`): a synchronous submission is waited for where it is
/// made, and there is nothing to overlap.
pub(crate) fn armed_for(switch: Option<&OsStr>, one_queue: Option<&OsStr>) -> bool {
    switch.is_some_and(|v| v == "1") && !one_queue.is_some_and(|v| v == "1")
}

/// `VICTORY_ONE_QUEUE=1`: the async compute queue is not used at all.
fn one_queue() -> bool {
    static ONE: OnceLock<bool> = OnceLock::new();
    *ONE.get_or_init(|| std::env::var_os("VICTORY_ONE_QUEUE").is_some_and(|v| v == "1"))
}

/// [`armed_for`] of the process's environment, read once.
pub(crate) fn armed() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = armed_for(
            std::env::var_os(SWITCH).as_deref(),
            std::env::var_os("VICTORY_ONE_QUEUE").as_deref(),
        );
        if !on {
            return false;
        }
        if crate::queues::enabled() {
            tracing::info!(
                bound = max_per_frame(),
                "VICTORY_ASYNC_COMPUTE=1: the async compute queue already holds every title compute submission \
                 (VICTORY_ASYNC_COMPUTE_QUEUE=1); the stand-in submissions are accounted and their fence plan checked, \
                 and the queue routing is left to that switch"
            );
        } else if !crate::host::late() {
            tracing::info!(
                "VICTORY_ASYNC_COMPUTE=1 does nothing without submissions sent ahead: set VICTORY_LATE_WAIT=1 (or \
                 VICTORY_RELAY=1), or every submission is waited for where it is made"
            );
        } else {
            tracing::info!(
                bound = max_per_frame(),
                "VICTORY_ASYNC_COMPUTE=1: the title's compute submissions that carry our stand-in work go on the async \
                 compute queue, beside the drawing queue; the rest of the title's compute work keeps the drawing queue"
            );
        }
        on
    })
}

/// The per-frame bound from its switch value: unset is [`DEFAULT_MAX`], `0`
/// routes none, another number is clamped to `1..=MAX_ALLOWED`, and anything
/// that is not a number keeps the default.
pub(crate) fn max_for(value: Option<&OsStr>) -> u32 {
    let Some(text) = value.map(OsStr::to_string_lossy) else {
        return DEFAULT_MAX;
    };
    match text.trim().parse::<u32>() {
        Ok(0) => 0,
        Ok(n) => n.min(MAX_ALLOWED),
        Err(_) => DEFAULT_MAX,
    }
}

/// [`max_for`] of the process's environment, read once.
pub(crate) fn max_per_frame() -> u32 {
    static MAX: OnceLock<u32> = OnceLock::new();
    *MAX.get_or_init(|| max_for(std::env::var_os(MAX_SWITCH).as_deref()))
}

/// Whether a routed stand-in submission waits for *every* drawing submission
/// before it (`VICTORY_ASYNC_COMPUTE_STRICT=1`) instead of only for the ones
/// the host proves it needs (a cross-queue texture or shadow-range conflict, a
/// CPU->GPU upload, a setup sync: the `FlightTouch` and `sends_at` waits the
/// existing async queue switch uses). Off by default: the proven waits are how
/// the merged opt-in queue already orders the title's compute lists; strict
/// trades all overlap for a single wait that no proof can miss.
pub(crate) fn strict() -> bool {
    static STRICT: OnceLock<bool> = OnceLock::new();
    *STRICT.get_or_init(|| strict_for(std::env::var_os(STRICT_SWITCH).as_deref()))
}

/// [`strict`]'s parse: `1` is the only value that turns it on.
pub(crate) fn strict_for(value: Option<&OsStr>) -> bool {
    value.is_some_and(|v| v == "1")
}

/// Which queue a submission goes to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Queue {
    /// [`crate::queues::GRAPHICS`]: the drawing queue, where the submission
    /// would have gone without this module.
    Graphics,
    /// [`crate::queues::COMPUTE`]: the async compute queue, beside it.
    AsyncCompute,
}

/// Why a submission did not go to the async compute queue.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Fallback {
    /// `VICTORY_ASYNC_COMPUTE` is off (the default).
    SwitchOff,
    /// `VICTORY_ONE_QUEUE=1` takes the second queue away.
    OneQueue,
    /// Not sent ahead: every submission is waited for where it is made.
    NotSentAhead,
    /// Not a compute-queue submission (kind 0 or 1): the unit of the route is
    /// a title compute submission.
    NotComputeList,
    /// The submission carries no stand-in work: nothing to route.
    NoStandins,
    /// The frame's bound was used up (`VICTORY_ASYNC_COMPUTE_MAX`).
    Budget,
    /// A single stand-in pass lifted out of its title list: its insertion
    /// point cannot be proven independent of the list's later commands (see
    /// the module docs).
    PassNotExtractable,
}

impl Fallback {
    /// The [`Fallback`] variants, in the order the stats line prints them.
    pub(crate) const ALL: [Fallback; 7] = [
        Fallback::SwitchOff,
        Fallback::OneQueue,
        Fallback::NotSentAhead,
        Fallback::NotComputeList,
        Fallback::NoStandins,
        Fallback::Budget,
        Fallback::PassNotExtractable,
    ];

    /// Its name for the stats line.
    pub(crate) const fn name(self) -> &'static str {
        match self {
            Fallback::SwitchOff => "switch off",
            Fallback::OneQueue => "one queue",
            Fallback::NotSentAhead => "not sent ahead",
            Fallback::NotComputeList => "not a compute submission",
            Fallback::NoStandins => "no stand-ins",
            Fallback::Budget => "bound used up",
            Fallback::PassNotExtractable => "pass not extractable",
        }
    }

    /// Its place in the stats counters.
    const fn index(self) -> usize {
        match self {
            Fallback::SwitchOff => 0,
            Fallback::OneQueue => 1,
            Fallback::NotSentAhead => 2,
            Fallback::NotComputeList => 3,
            Fallback::NoStandins => 4,
            Fallback::Budget => 5,
            Fallback::PassNotExtractable => 6,
        }
    }
}

/// Why a submission went where it did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Why {
    /// The existing switch routes every title compute submission
    /// (`VICTORY_ASYNC_COMPUTE_QUEUE=1`); this module only accounts it.
    QueueSwitch,
    /// This switch routes this submission because it carries stand-in work.
    Standins,
    /// Not the async compute queue, and why.
    Fallback(Fallback),
}

/// The routing decision for one submission.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Routed {
    pub(crate) queue: Queue,
    pub(crate) why: Why,
}

impl Routed {
    /// The submission goes to the drawing queue for `reason`.
    pub(crate) const fn fallback(reason: Fallback) -> Self {
        Routed {
            queue: Queue::Graphics,
            why: Why::Fallback(reason),
        }
    }

    /// Whether this module (not the existing queue switch) put it on the
    /// async compute queue: the only case whose fence plan it owns.
    pub(crate) const fn selective(&self) -> bool {
        matches!(self.why, Why::Standins)
    }
}

/// The switches the routing decision reads, as one value (so the table is a
/// pure function of it and the submission).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Switches {
    /// `VICTORY_ASYNC_COMPUTE_QUEUE=1`: every title compute submission goes to
    /// the async queue (the existing switch).
    pub(crate) queue_switch: bool,
    /// `VICTORY_ASYNC_COMPUTE=1`: stand-in-bearing compute submissions do.
    pub(crate) routing: bool,
    /// `VICTORY_ONE_QUEUE=1`: neither.
    pub(crate) one_queue: bool,
    /// Submissions are sent ahead and not waited for where they are made
    /// (`VICTORY_LATE_WAIT=1`/`VICTORY_RELAY=1`); without it there is no
    /// second flight to overlap and nothing is routed.
    pub(crate) sent_ahead: bool,
}

impl Switches {
    /// The process's switches, `sent_ahead` from the host's [`late`]
    /// (`crate::host::late`).
    pub(crate) fn current(sent_ahead: bool) -> Self {
        Switches {
            queue_switch: crate::queues::enabled(),
            routing: armed(),
            one_queue: one_queue(),
            sent_ahead,
        }
    }

    /// The default switches (nothing on), for the tests and for the callers
    /// that must route nothing.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) const fn off() -> Self {
        Switches {
            queue_switch: false,
            routing: false,
            one_queue: false,
            sent_ahead: false,
        }
    }
}

/// What the routing decision is asked about.
#[cfg_attr(not(test), allow(dead_code))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Unit {
    /// The whole title submission that carries the stand-ins (the unit this
    /// module routes).
    Submission { standins: u32 },
    /// One stand-in pass lifted out of its title command list: the clean split
    /// point the recon looked for and did not find (see the module docs).
    ExtractedPass { pass: Pass, dependency: Dependency },
}

/// The stand-in passes this module governs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Pass {
    /// The no-RT ambient/AO/GI/reflection stand-ins of `crate::ambient`
    /// (`VICTORY_AMBIENT`, `VICTORY_REFLECT_STANDIN`).
    Ambient,
    /// The display-plane compose pass (`crate::compose`), a graphics pass.
    Compose,
    /// A volumetric/post pass, if one is ever added here.
    Volumetric,
}

impl Pass {
    /// The passes, for the tests.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) const ALL: [Pass; 3] = [Pass::Ambient, Pass::Compose, Pass::Volumetric];

    /// Whether the pass can be recorded and submitted on its own, apart from
    /// the title command list it stands in for. None can today: each reads
    /// state the list leaves (`crate::ambient`'s dispatches follow the
    /// dispatch they stand in for and the list may touch the same textures
    /// afterwards).
    pub(crate) const fn extractable(self) -> bool {
        match self {
            Pass::Ambient | Pass::Compose | Pass::Volumetric => false,
        }
    }
}

/// What an extracted pass would read, and when it is ready.
#[cfg_attr(not(test), allow(dead_code))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Dependency {
    /// Only what earlier submissions wrote: a GPU fence wait covers it.
    EarlierSubmissions,
    /// What the containing title list writes (before or after the insertion
    /// point): only the list's own submission order can order it.
    SameSubmission,
    /// Not known: no proof, no route.
    Unknown,
}

/// The routing decision: a pure function of the switches, the submission's
/// title queue kind, the stand-ins it carries and the frame's remaining bound.
///
/// The table, in the order the checks apply (the first that matches decides):
///
/// | condition | result |
/// |---|---|
/// | not sent ahead | drawing queue, [`Fallback::NotSentAhead`] |
/// | kind is not 2 (compute) | drawing queue, [`Fallback::NotComputeList`] |
/// | `VICTORY_ONE_QUEUE=1` | drawing queue, [`Fallback::OneQueue`] |
/// | `VICTORY_ASYNC_COMPUTE_QUEUE=1` | async, [`Why::QueueSwitch`] (unchanged behaviour) |
/// | `VICTORY_ASYNC_COMPUTE` off | drawing queue, [`Fallback::SwitchOff`] |
/// | no stand-ins | drawing queue, [`Fallback::NoStandins`] |
/// | frame's bound used up | drawing queue, [`Fallback::Budget`] |
/// | else | async, [`Why::Standins`] |
pub(crate) fn decide(kind: u32, unit: Unit, budget_left: u32, switches: &Switches) -> Routed {
    let standins = match unit {
        Unit::Submission { standins } => standins,
        Unit::ExtractedPass { pass, dependency } => return decide_extracted(pass, dependency, switches),
    };
    if !switches.sent_ahead {
        return Routed::fallback(Fallback::NotSentAhead);
    }
    if kind != 2 {
        return Routed::fallback(Fallback::NotComputeList);
    }
    if switches.one_queue {
        return Routed::fallback(Fallback::OneQueue);
    }
    if switches.queue_switch {
        return Routed {
            queue: Queue::AsyncCompute,
            why: Why::QueueSwitch,
        };
    }
    if !switches.routing {
        return Routed::fallback(Fallback::SwitchOff);
    }
    if standins == 0 {
        return Routed::fallback(Fallback::NoStandins);
    }
    if budget_left == 0 {
        return Routed::fallback(Fallback::Budget);
    }
    Routed {
        queue: Queue::AsyncCompute,
        why: Why::Standins,
    }
}

/// [`decide`] for a pass that would be lifted out of its title list: no pass
/// is extractable today, so it is always the drawing queue.
fn decide_extracted(pass: Pass, dependency: Dependency, switches: &Switches) -> Routed {
    if !switches.sent_ahead {
        return Routed::fallback(Fallback::NotSentAhead);
    }
    if switches.one_queue {
        return Routed::fallback(Fallback::OneQueue);
    }
    if !switches.routing {
        return Routed::fallback(Fallback::SwitchOff);
    }
    let _ = (pass, dependency);
    // Nothing has been proven self-contained: the list's later commands may
    // read what the pass wrote, and the texture states around the insertion
    // point are the list's, not ours (module docs).
    debug_assert!(!pass.extractable());
    Routed::fallback(Fallback::PassNotExtractable)
}

/// The GPU-side fence plan of a routed stand-in submission: what to wait for
/// before it runs, and what to signal so the drawing queue can read its
/// results.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct FencePlan {
    /// The value of the drawing queue's fence the compute submission has to
    /// wait for before it runs (0: nothing to wait for). Wait-before-read:
    /// the host's proven conflicts, uploads and setup syncs for this
    /// submission, or the drawing queue's whole target with
    /// `VICTORY_ASYNC_COMPUTE_STRICT=1`.
    pub(crate) wait_graphics: u64,
    /// The value to signal on the compute fence behind it (0: no signal). The
    /// drawing queue's next submission waits for it (`sends_at`), so the
    /// stand-ins' results are readable then: signal-after-write.
    pub(crate) signal_compute: u64,
}

impl FencePlan {
    /// The plan for a stand-in submission whose fence value is `this_fence`,
    /// with `wait` what the host proved it must wait for on the drawing queue
    /// (or, strict, that queue's whole target).
    ///
    /// Both values come from the host's one monotonic counter under the
    /// submission lock, so `wait < this_fence` holds for every submission
    /// prepared before it and the wait graph stays acyclic; the plan says so
    /// ([`FencePlan::ordered`]) and the host keeps the signal even if a plan
    /// is not (the wait is then dropped rather than risking a cycle).
    pub(crate) fn for_standins(wait: u64, this_fence: u64) -> Self {
        FencePlan {
            wait_graphics: wait,
            signal_compute: this_fence,
        }
    }

    /// Whether the plan's wait is strictly before its signal (an acyclic
    /// edge), as the shared counter guarantees it should be.
    pub(crate) const fn ordered(&self) -> bool {
        self.signal_compute > 0 && self.wait_graphics < self.signal_compute
    }
}

/// A frame's spent routing bound (`VICTORY_ASYNC_COMPUTE_MAX` a frame), a
/// pure value the tests can drive.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Spent {
    frame: u64,
    used: u32,
}

impl Spent {
    /// How many stand-in submissions this frame may still route.
    pub(crate) fn left(&mut self, frame: u64, cap: u32) -> u32 {
        if frame != self.frame {
            self.frame = frame;
            self.used = 0;
        }
        cap.saturating_sub(self.used)
    }

    /// Takes one of this frame's bound; false if there is none left.
    pub(crate) fn take(&mut self, frame: u64, cap: u32) -> bool {
        if self.left(frame, cap) == 0 {
            return false;
        }
        self.used += 1;
        true
    }
}

static SPENT: Mutex<Spent> = Mutex::new(Spent { frame: 0, used: 0 });

/// How many stand-in submissions the frame may still route.
pub(crate) fn budget_left() -> u32 {
    if !armed() {
        return 0;
    }
    let frame = crate::frame::current();
    let cap = max_per_frame();
    let mut spent = SPENT.lock().unwrap_or_else(|e| e.into_inner());
    spent.left(frame, cap)
}

/// Takes one of the frame's routing bound.
fn take_budget() -> bool {
    let frame = crate::frame::current();
    let cap = max_per_frame();
    let mut spent = SPENT.lock().unwrap_or_else(|e| e.into_inner());
    spent.take(frame, cap)
}

/// The routing counters since the last stats line: routed submissions; the
/// existing switch's compute submissions that carried stand-ins; fallbacks by
/// [`Fallback::index`]; GPU waits inserted; signals the drawing queue waits
/// for; invalid plans; budget taken.
const ROUTED: usize = 0;
const EXISTING: usize = 1;
const FALLBACKS: usize = 2;
const WAITS: usize = FALLBACKS + Fallback::ALL.len();
const SIGNALS: usize = WAITS + 1;
const INVALID: usize = SIGNALS + 1;
const COUNTERS: usize = INVALID + 1;
static STATS: [AtomicU64; COUNTERS] = [const { AtomicU64::new(0) }; COUNTERS];

/// Counts a routing decision, `standins` the stand-in dispatches the
/// submission carries (the existing queue switch is only accounted when there
/// were some).
pub(crate) fn record(routed: &Routed, standins: u32) {
    match routed.why {
        Why::QueueSwitch if standins > 0 => {
            STATS[EXISTING].fetch_add(1, Relaxed);
        }
        Why::QueueSwitch => {}
        Why::Standins => {
            if take_budget() {
                STATS[ROUTED].fetch_add(1, Relaxed);
            } else {
                // (Only a frame boundary between the decision and here; the
                // submission lock serialises the two, so it should not happen.)
                STATS[FALLBACKS + Fallback::Budget.index()].fetch_add(1, Relaxed);
            }
        }
        Why::Fallback(reason) => {
            STATS[FALLBACKS + reason.index()].fetch_add(1, Relaxed);
        }
    }
}

/// Counts a fence plan put on a routed stand-in submission.
pub(crate) fn record_plan(plan: FencePlan) {
    if plan.wait_graphics > 0 {
        STATS[WAITS].fetch_add(1, Relaxed);
    }
    STATS[SIGNALS].fetch_add(1, Relaxed);
}

/// Counts a plan that was not ordered (see [`FencePlan::for_standins`]): the
/// wait is dropped and the signal kept.
pub(crate) fn record_invalid_plan() {
    STATS[INVALID].fetch_add(1, Relaxed);
}

/// One `tracing::info!` a frame, when anything was routed or fell back: the
/// routing counters and the fence plans put on routed submissions.
pub(crate) fn line(frames: f64) {
    if !armed() || frames <= 0.0 {
        return;
    }
    let took = |i: usize| STATS[i].swap(0, Relaxed) as f64 / frames;
    let routed = took(ROUTED);
    let existing = took(EXISTING);
    let fallbacks: Vec<(&str, f64)> = Fallback::ALL
        .iter()
        .map(|&f| (f.name(), took(FALLBACKS + f.index())))
        .filter(|&(_, n)| n > 0.0)
        .collect();
    let waits = took(WAITS);
    let signals = took(SIGNALS);
    let invalid = took(INVALID);
    let any_fallback = fallbacks.iter().any(|&(_, n)| n > 0.0);
    if routed + existing <= 0.0 && !any_fallback && waits + signals <= 0.0 {
        return;
    }
    let fallback_text: String = if fallbacks.is_empty() {
        "none".into()
    } else {
        fallbacks.iter().map(|&(name, n)| format!("{name} {n:.2}")).collect::<Vec<_>>().join(", ")
    };
    tracing::info!(
        target: victory_core::logging::STATS_TARGET,
        "stand-in compute on the async compute queue per frame (VICTORY_ASYNC_COMPUTE=1): {routed:.2} submissions routed \
         (bound {}/frame), {existing:.2} compute submissions of the existing queue switch that carried stand-ins, \
         fallbacks to the drawing queue: {fallback_text}; of the routed ones {waits:.2} waited for the drawing queue \
         before they ran and {signals:.2} had the drawing queue wait for them after, {invalid:.2} plans not ordered",
        max_per_frame(),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The switch is on for `1` only, and `VICTORY_ONE_QUEUE=1` wins.
    #[test]
    fn switch_defaults_off_and_takes_only_1() {
        assert!(!armed_for(None, None));
        assert!(!armed_for(Some(OsStr::new("0")), None));
        assert!(!armed_for(Some(OsStr::new("true")), None));
        assert!(!armed_for(Some(OsStr::new("yes")), None));
        assert!(!armed_for(Some(OsStr::new("")), None));
        assert!(armed_for(Some(OsStr::new("1")), None));
        assert!(armed_for(Some(OsStr::new("1")), Some(OsStr::new("0"))));
        assert!(!armed_for(Some(OsStr::new("1")), Some(OsStr::new("1"))));
        // Off is off whatever else says.
        assert!(!armed_for(None, Some(OsStr::new("1"))));
    }

    /// The bound: default, clamp, and `0` routing none.
    #[test]
    fn bound_from_its_switch() {
        assert_eq!(max_for(None), DEFAULT_MAX);
        assert_eq!(max_for(Some(OsStr::new("0"))), 0);
        assert_eq!(max_for(Some(OsStr::new("1"))), 1);
        assert_eq!(max_for(Some(OsStr::new("8"))), 8);
        assert_eq!(max_for(Some(OsStr::new(" 12 "))), 12);
        assert_eq!(max_for(Some(OsStr::new("999"))), MAX_ALLOWED);
        assert_eq!(max_for(Some(OsStr::new("x"))), DEFAULT_MAX);
        assert_eq!(max_for(Some(OsStr::new("-3"))), DEFAULT_MAX);
    }

    /// The strict wait is `1` only, and off unless asked for.
    #[test]
    fn strict_wait_from_its_switch() {
        assert!(!strict_for(None));
        assert!(!strict_for(Some(OsStr::new("0"))));
        assert!(!strict_for(Some(OsStr::new("true"))));
        assert!(strict_for(Some(OsStr::new("1"))));
    }

    /// All on: a compute submission with stand-ins is routed.
    fn routing() -> Switches {
        Switches {
            queue_switch: false,
            routing: true,
            one_queue: false,
            sent_ahead: true,
        }
    }

    fn submission(standins: u32) -> Unit {
        Unit::Submission { standins }
    }

    /// The table of the module docs, row by row.
    #[test]
    fn routing_decision_table() {
        let on = routing();
        assert_eq!(
            decide(2, submission(3), 4, &on),
            Routed {
                queue: Queue::AsyncCompute,
                why: Why::Standins
            }
        );
        // Off: nothing routed, and the default switches are it.
        let off = Switches {
            sent_ahead: true,
            ..Switches::off()
        };
        assert_eq!(decide(2, submission(3), 4, &off), Routed::fallback(Fallback::SwitchOff));
        assert_eq!(decide(2, submission(0), 4, &on), Routed::fallback(Fallback::NoStandins));
        assert_eq!(decide(2, submission(3), 0, &on), Routed::fallback(Fallback::Budget));
        // Not a compute submission.
        for kind in [0, 1, 3] {
            assert_eq!(decide(kind, submission(3), 4, &on), Routed::fallback(Fallback::NotComputeList));
        }
        // Not sent ahead: pre-existing behaviour, the drawing queue.
        let mut not_ahead = on;
        not_ahead.sent_ahead = false;
        assert_eq!(decide(2, submission(3), 4, &not_ahead), Routed::fallback(Fallback::NotSentAhead));
        // The existing queue switch routes every compute submission, stand-ins or not.
        let existing = Switches {
            queue_switch: true,
            ..on
        };
        assert_eq!(
            decide(2, submission(0), 0, &existing),
            Routed {
                queue: Queue::AsyncCompute,
                why: Why::QueueSwitch
            }
        );
        // One queue wins over both switches.
        let one = Switches { one_queue: true, ..existing };
        assert_eq!(decide(2, submission(3), 4, &one), Routed::fallback(Fallback::OneQueue));
    }

    /// The default path routes nothing, for every kind and count of stand-ins.
    #[test]
    fn default_path_routes_nothing() {
        // Neither switch on, submissions sent ahead: the async compute queue
        // is never chosen, whatever the submission carries.
        let off = Switches {
            sent_ahead: true,
            ..Switches::off()
        };
        for kind in [0, 1, 2, 3] {
            for standins in [0, 1, 9] {
                for budget in [0, 1, 4] {
                    let routed = decide(kind, submission(standins), budget, &off);
                    assert_eq!(
                        routed.queue,
                        Queue::Graphics,
                        "kind {kind}, standins {standins}, budget {budget}: {routed:?}"
                    );
                    assert!(!routed.selective());
                    if kind == 2 {
                        assert_eq!(routed.why, Why::Fallback(Fallback::SwitchOff));
                    }
                }
            }
        }
        // And with nothing sent ahead there is no second flight at all.
        assert_eq!(
            decide(2, submission(9), 4, &Switches::off()),
            Routed::fallback(Fallback::NotSentAhead)
        );
    }

    /// A pass lifted out of its title list is never routed: the clean split
    /// point does not exist (module docs), whatever the dependency.
    #[test]
    fn extracted_passes_fall_back_to_the_drawing_queue() {
        let on = routing();
        for pass in Pass::ALL {
            assert!(!pass.extractable(), "{pass:?} is not extractable today");
            for dependency in [Dependency::EarlierSubmissions, Dependency::SameSubmission, Dependency::Unknown] {
                assert_eq!(
                    decide(2, Unit::ExtractedPass { pass, dependency }, 4, &on),
                    Routed::fallback(Fallback::PassNotExtractable),
                    "{pass:?} with {dependency:?}"
                );
            }
        }
        // Even the most permissive dependency is not routed.
        assert_eq!(
            decide(
                2,
                Unit::ExtractedPass {
                    pass: Pass::Ambient,
                    dependency: Dependency::EarlierSubmissions
                },
                64,
                &on
            ),
            Routed::fallback(Fallback::PassNotExtractable)
        );
    }

    /// The plan waits strictly before it signals, so the wait graph stays
    /// acyclic; the shared counter gives both values.
    #[test]
    fn fence_plan_waits_before_and_signals_after() {
        let plan = FencePlan::for_standins(5, 9);
        assert_eq!((plan.wait_graphics, plan.signal_compute), (5, 9));
        assert!(plan.ordered());
        // Nothing sent on the drawing queue yet: nothing to wait for, the
        // signal still tells it when to read.
        let first = FencePlan::for_standins(0, 1);
        assert!(first.ordered());
        // A wait at or past the signal would close a cycle: not ordered, and
        // the host drops the wait (keeping the signal).
        assert!(!FencePlan::for_standins(9, 9).ordered());
        assert!(!FencePlan::for_standins(10, 9).ordered());
        assert!(!FencePlan::for_standins(0, 0).ordered());
        // Two routed submissions in a row: each waits for the drawing queue's
        // last value and signals after it, so the second's wait is the first's
        // signal if the drawing queue stayed empty between them.
        let second = FencePlan::for_standins(first.signal_compute + 2, first.signal_compute + 3);
        assert!(second.wait_graphics < second.signal_compute);
    }

    /// The frame's bound: consumed, then refused, then new again next frame.
    #[test]
    fn the_bound_is_per_frame() {
        let mut spent = Spent::default();
        for left in (0..DEFAULT_MAX).rev() {
            assert_eq!(spent.left(7, DEFAULT_MAX), left + 1);
            assert!(spent.take(7, DEFAULT_MAX));
            assert_eq!(spent.left(7, DEFAULT_MAX), left);
        }
        assert_eq!(spent.left(7, DEFAULT_MAX), 0);
        assert!(!spent.take(7, DEFAULT_MAX));
        // A new frame gets the whole bound again.
        assert_eq!(spent.left(8, DEFAULT_MAX), DEFAULT_MAX);
        assert!(spent.take(8, DEFAULT_MAX));
        assert_eq!(spent.left(8, DEFAULT_MAX), DEFAULT_MAX - 1);
        // `0` routes none, at once.
        let mut none = Spent::default();
        assert_eq!(none.left(1, 0), 0);
        assert!(!none.take(1, 0));
    }

    /// The stats line prints every fallback that happened under its name.
    #[test]
    fn fallback_reasons_are_distinct_and_named() {
        let mut names: Vec<&str> = Fallback::ALL.iter().map(|f| f.name()).collect();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), Fallback::ALL.len());
        let mut indices: Vec<usize> = Fallback::ALL.iter().map(|f| f.index()).collect();
        indices.sort_unstable();
        assert_eq!(indices, (0..Fallback::ALL.len()).collect::<Vec<_>>());
    }
}
