//! One thread, `victory-gpu-ahead`, that makes GPU/CPU memory before a
//! thread that must not wait needs it.
//!
//! A caller only asks ([`want`]): it notes the time of its ask and unparks
//! the thread. No lock is taken and no thread is spawned, so it may ask under
//! any lock of the layer's. An ask is never lost: one made while its job
//! waits out a back-off is run once the back-off ends.
//!
//! Ported from larpcity/larp #3662 (`crates/larp-gpu/src/ahead.rs`, "GPU
//! memory made/released on the critical path"), adapted to this tree's
//! allocators: the upload arenas of [`crate::upload`] (memory the title's
//! lists write, reached by address), the lists' scratch chunks
//! (`crate::host::scratch`) and the slab heaps of [`crate::shared_pool`] (the
//! copies of title buffers placed with other copies). larp's card-budget,
//! upload-heap and stats jobs have no counterpart here: we have no `d3d12ma`
//! pool to reserve against, no upload-heap cache and no sampled card figures.
//!
//! Moving a driver call here does not make it free: it still takes the
//! driver's lock, and a thread entering the driver meanwhile waits behind it.
//! The jobs exist to make the calls happen ahead of the threads that wait
//! (memory made once, ahead, and kept), not to move them.
//!
//! The thread runs in every run (its jobs only under the switches of
//! [`flags`]), so that a run with the switches off and on takes the same
//! path. What was made ahead, inline and committed is said in one line every
//! few seconds ([`line`]), switches on or off.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::OnceLock;
use std::sync::atomic::{
    AtomicU32, AtomicU64,
    Ordering::{AcqRel, Acquire, Relaxed},
};
use std::time::{Duration, Instant};

/// The jobs, in priority order (their numbers are their places in [`JOBS`]).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(usize)]
pub(crate) enum Job {
    /// The next slab heap for copies of title memory (`crate::shared_pool`):
    /// title threads wait for it.
    CopiesHeap = 0,
    /// The next upload arena of `crate::upload`, for the title's lists.
    Arena = 1,
    /// The next upload chunk of a list's scratch (`crate::host::scratch`):
    /// the first list that needs one would wait for its creation.
    Scratch = 2,
}

/// What a job did.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Step {
    /// All done.
    Done,
    /// Not allowed now (a memory-pressure refusal): run again after [`LATER`].
    Later,
    /// A driver call failed (or the job panicked): run again after
    /// [`BACK_OFF`].
    Failed,
}

/// How long a job waits after [`Step::Later`].
const LATER: Duration = Duration::from_millis(100);
/// How long a job waits after [`Step::Failed`].
const BACK_OFF: Duration = Duration::from_secs(1);
/// An ask older than this goes before the priority order (the oldest first),
/// so that no job waits for good behind others asked again and again.
const OVERDUE_MS: u64 = 250;

/// The jobs and what runs them, in priority order: copies first (title
/// threads wait for them), then the lists' upload memory (their arenas, then
/// their scratch chunks).
const JOBS: [(Job, fn() -> Step); 3] = [
    (Job::CopiesHeap, crate::shared_pool::make_ahead),
    (Job::Arena, crate::upload::make_ahead),
    (Job::Scratch, crate::host::scratch_ahead),
];
const N: usize = JOBS.len();

/// Per job, the only "asked" mark: the ms since the start ([`now_ms`]) of its
/// first ask not yet taken up (0: not asked). [`want`] sets it from 0; the
/// thread takes it up with a swap to 0 and measures the wait from it.
static PENDING: [AtomicU64; N] = [const { AtomicU64::new(0) }; N];
/// Jobs asked by a caller that must not wait out a `Later` back-off (bit per
/// job); never a `Failed` one.
static URGENT: AtomicU32 = AtomicU32::new(0);
static WORKER: OnceLock<Option<std::thread::Thread>> = OnceLock::new();
static START: OnceLock<Instant> = OnceLock::new();

fn now_ms() -> u64 {
    START.get_or_init(Instant::now).elapsed().as_millis() as u64 + 1
}

/// Whether the thread runs (it may have failed to start).
pub(crate) fn running() -> bool {
    matches!(WORKER.get(), Some(Some(_)))
}

/// Asks for `job`. `false` without the thread: the caller then does what it
/// did before it.
pub(crate) fn want(job: Job) -> bool {
    let Some(Some(t)) = WORKER.get() else { return false };
    if PENDING[job as usize]
        .compare_exchange(0, now_ms(), AcqRel, Relaxed)
        .is_ok()
    {
        t.unpark();
    }
    true
}

/// [`want`], for an ask that may skip a `Later` back-off of the job (it always
/// unparks: the job may be asked already).
pub(crate) fn want_now(job: Job) -> bool {
    let Some(Some(t)) = WORKER.get() else { return false };
    URGENT.fetch_or(1 << job as usize, AcqRel);
    let _ = PENDING[job as usize].compare_exchange(0, now_ms(), AcqRel, Relaxed);
    t.unpark();
    true
}

/// Whether the host has memory to spare for memory made ahead: not under the
/// commit's low line and not under memory pressure (`crate::commit`,
/// `crate::residency`). The callers make the same memory inline when they
/// need it; the cut only stops the *ahead* of it.
pub(crate) fn may_make() -> bool {
    !crate::commit::low() && !crate::residency::pressured()
}

/// [`start`], once: called by `crate::host::host` on every call after the host
/// is published (one check after the first); other callers wait for the first.
/// A panic in it is caught inside the `Once`, which so is never poisoned;
/// without the thread, `running()` is false and the callers do as before.
pub(crate) fn start_once() {
    // In unit tests nothing is made ahead: the device tests of this crate
    // share the test process, and a thread making heaps and arenas beside them
    // would leave the pools' state different from test to test.
    if cfg!(test) {
        return;
    }
    static STARTED: std::sync::Once = std::sync::Once::new();
    STARTED.call_once(|| {
        let _ = catch_unwind(start);
    });
}

/// Starts the thread (once, [`start_once`]).
fn start() {
    // Each switch says itself here, outside any lock ([`flags`]).
    let _ = (flags::upload_arenas_ahead(), flags::copies_placed());
    let _ = now_ms();
    WORKER.get_or_init(|| match std::thread::Builder::new().name("victory-gpu-ahead".into()).spawn(run) {
        Ok(h) => Some(h.thread().clone()),
        Err(e) => {
            tracing::warn!("memory made ahead: no thread for it ({e}): memory is made where it is needed, as before");
            None
        }
    });
    // The first of each, before the first burst of them.
    if flags::copies_placed() {
        want(Job::CopiesHeap);
    }
    if flags::upload_arenas_ahead() {
        want(Job::Arena);
        want(Job::Scratch);
    }
}

/// What runs next.
#[derive(Debug, PartialEq, Eq)]
enum Pick {
    Run(usize),
    SleepUntil(Instant),
    Sleep,
}

/// Which job runs: among the jobs asked whose `Failed` back-off is over and
/// whose `Later` back-off is over (or that are urgent), an overdue one (the
/// oldest ask first, then by priority), else the first by priority. With none
/// ready, sleep until the earliest of the asked jobs is, or until an ask.
fn next_job(
    asked: &[u64; N],
    urgent: u32,
    later_until: &[Option<Instant>; N],
    failed_until: &[Option<Instant>; N],
    now: Instant,
    now_ms: u64,
) -> Pick {
    let ready = |i: usize| {
        asked[i] != 0
            && failed_until[i].is_none_or(|t| now >= t)
            && (later_until[i].is_none_or(|t| now >= t) || urgent & (1 << i) != 0)
    };
    let overdue = (0..N)
        .filter(|&i| ready(i) && now_ms.saturating_sub(asked[i]) >= OVERDUE_MS)
        .min_by_key(|&i| (asked[i], i));
    if let Some(i) = overdue.or_else(|| (0..N).find(|&i| ready(i))) {
        return Pick::Run(i);
    }
    // When each asked job is ready: its `Failed` back-off, and its `Later` one
    // unless urgent, whichever ends last.
    let ready_at = |i: usize| {
        let later = if urgent & (1 << i) != 0 { None } else { later_until[i] };
        match (failed_until[i], later) {
            (Some(a), Some(b)) => Some(a.max(b)),
            (a, b) => a.or(b),
        }
    };
    match (0..N).filter(|&i| asked[i] != 0).filter_map(ready_at).min() {
        Some(t) => Pick::SleepUntil(t),
        None => Pick::Sleep,
    }
}

/// Puts a job of the thread's own back as asked (no unpark: it is this
/// thread).
fn rearm(i: usize) {
    let _ = PENDING[i].compare_exchange(0, now_ms(), AcqRel, Relaxed);
}

fn run() {
    let mut later_until = [None::<Instant>; N];
    let mut failed_until = [None::<Instant>; N];
    let mut failures = [0u32; N];
    loop {
        let now = Instant::now();
        let asked: [u64; N] = std::array::from_fn(|i| PENDING[i].load(Acquire));
        let i = match next_job(&asked, URGENT.load(Acquire), &later_until, &failed_until, now, now_ms()) {
            Pick::Run(i) => i,
            Pick::SleepUntil(t) => {
                std::thread::park_timeout(t.saturating_duration_since(now));
                continue;
            }
            Pick::Sleep => {
                std::thread::park();
                continue;
            }
        };
        let asked_at = PENDING[i].swap(0, AcqRel);
        URGENT.fetch_and(!(1 << i), AcqRel);
        let step = catch_unwind(AssertUnwindSafe(JOBS[i].1)).unwrap_or_else(|_| {
            static SAID: [std::sync::Once; N] = [const { std::sync::Once::new() }; N];
            SAID[i].call_once(|| {
                tracing::warn!(job = ?JOBS[i].0, "memory made ahead: a job panicked: retried later (said once)")
            });
            Step::Failed
        });
        note(i, asked_at, step);
        match step {
            Step::Done => {
                (later_until[i], failed_until[i]) = (None, None);
                failures[i] = 0;
            }
            Step::Later => {
                later_until[i] = Some(Instant::now() + LATER);
                rearm(i);
            }
            Step::Failed => {
                failed_until[i] = Some(Instant::now() + BACK_OFF);
                // Tried again after the back-off, a few times; then only a new
                // ask tries again.
                failures[i] += 1;
                if failures[i] < RETRIES {
                    rearm(i);
                }
            }
        }
    }
}

/// How many times in a row a failed job is tried again with no new ask.
const RETRIES: u32 = 3;

/// Per job: runs, the sum and the most of the ms from an ask to its run's end,
/// and failures.
static RUNS: [[AtomicU64; 4]; N] = [const { [const { AtomicU64::new(0) }; 4] }; N];

fn note(i: usize, asked_at: u64, step: Step) {
    let r = &RUNS[i];
    r[0].fetch_add(1, Relaxed);
    // 0: no time (an ask landed between a look and the claim).
    if asked_at != 0 {
        let ms = now_ms().saturating_sub(asked_at);
        r[1].fetch_add(ms, Relaxed);
        r[2].fetch_max(ms, Relaxed);
    }
    if step == Step::Failed {
        r[3].fetch_add(1, Relaxed);
    }
}

/// The switches of the jobs. Every optimization defaults to ON: `<FLAG>=0`
/// or `<FLAG>=off` turns it off for A/B testing without rebuilding, as larp's
/// `perf_flags` do.
pub(crate) mod flags {
    use std::sync::OnceLock;

    /// Whether a switch's value leaves its optimization on: unset, or anything
    /// but `0` / `off`. The value is trimmed first (`set VICTORY_X=0 ` in a
    /// `.cmd` keeps the space), and `off` is matched either case.
    fn flag_on(value: Option<&str>) -> bool {
        value.map(str::trim).is_none_or(|v| v != "0" && !v.eq_ignore_ascii_case("off"))
    }

    fn env_bool(cell: &'static OnceLock<bool>, var: &str, label: &str) -> bool {
        *cell.get_or_init(|| {
            let on = flag_on(std::env::var(var).ok().as_deref());
            tracing::info!(on, "memory made ahead: {label} ({var})");
            on
        })
    }

    /// `VICTORY_UPLOAD_AHEAD_ARENAS` (on by default; `0`/`off` disables): the
    /// next upload arena of `crate::upload` is made by `crate::ahead`'s thread
    /// when the arena placed in is three quarters used, before a title thread
    /// needs a new one, and the first list scratch chunk
    /// (`crate::host::scratch`) is made before a list asks for one.
    pub(crate) fn upload_arenas_ahead() -> bool {
        static ON: OnceLock<bool> = OnceLock::new();
        env_bool(&ON, "VICTORY_UPLOAD_AHEAD_ARENAS", "upload arenas made ahead")
    }

    /// `VICTORY_COPIES_PLACED` (on by default; `0`/`off` disables): the next
    /// slab heap for copies of title memory (`crate::shared_pool`) is made by
    /// `crate::ahead`'s thread when the slab placed in is three quarters used,
    /// instead of on the thread that places a copy.
    pub(crate) fn copies_placed() -> bool {
        static ON: OnceLock<bool> = OnceLock::new();
        env_bool(&ON, "VICTORY_COPIES_PLACED", "copies' heaps made ahead")
    }

    #[cfg(test)]
    mod tests {
        use super::flag_on;

        #[test]
        fn a_switch_is_on_unless_its_value_says_off() {
            assert!(flag_on(None));
            assert!(flag_on(Some("")));
            assert!(flag_on(Some("1")));
            assert!(flag_on(Some("on")));
            // Only `0`/`off` disable, as larp's `perf_flags` (`false`/`no` are
            // not the words it turns off by).
            assert!(flag_on(Some("false")));
            assert!(!flag_on(Some("0")));
            assert!(!flag_on(Some(" 0 ")));
            assert!(!flag_on(Some("off")));
            assert!(!flag_on(Some("OFF")));
            assert!(!flag_on(Some(" Off ")));
        }
    }
}

// ---- Counters, said in one line.

/// Counted where it happens, read by [`line`]; cumulative from the start.
pub(crate) mod counter {
    /// Upload arenas made ahead and taken from there by a cut, and those the
    /// worker made as surplus (one was ahead already) and let go.
    pub(crate) const ARENA_AHEAD: usize = 0;
    pub(crate) const ARENA_TAKEN: usize = 1;
    pub(crate) const ARENA_SURPLUS: usize = 2;
    /// Upload arenas a list's thread made for itself.
    pub(crate) const ARENA_INLINE: usize = 3;
    /// Copies' slab heaps made ahead, taken and made as surplus.
    pub(crate) const COPY_HEAP_AHEAD: usize = 4;
    pub(crate) const COPY_HEAP_TAKEN: usize = 5;
    pub(crate) const COPY_HEAP_SURPLUS: usize = 6;
    /// Copies' slab heaps a placing thread made for itself.
    pub(crate) const COPY_HEAP_INLINE: usize = 7;
    /// Scratch chunks of upload memory made ahead and those made as surplus.
    pub(crate) const SCRATCH_AHEAD: usize = 8;
    pub(crate) const SCRATCH_SURPLUS: usize = 9;
    pub(crate) const COUNT: usize = 10;
}

static COUNTS: [AtomicU64; counter::COUNT] = [const { AtomicU64::new(0) }; counter::COUNT];

/// Counts one of [`counter`].
pub(crate) fn count(what: usize) {
    COUNTS[what].fetch_add(1, Relaxed);
}

/// The line of what was made ahead and inline, said by the presenting
/// thread's line of times between presents (every few seconds) when anything
/// changed since the last one. It reads atomics only.
pub(crate) fn line() {
    let now: [u64; counter::COUNT] = std::array::from_fn(|i| COUNTS[i].load(Relaxed));
    static SAID: OnceLock<std::sync::Mutex<Option<[u64; counter::COUNT]>>> = OnceLock::new();
    let said = SAID.get_or_init(|| std::sync::Mutex::new(None));
    {
        let mut said = said.lock().unwrap_or_else(|e| e.into_inner());
        if said.is_some_and(|last| last == now) {
            return;
        }
        *said = Some(now);
    }
    let c = |i: usize| now[i];
    use counter::*;
    let jobs = (0..N)
        .map(|i| {
            let r = &RUNS[i];
            let runs = r[0].load(Relaxed);
            let mean = r[1].load(Relaxed).checked_div(runs).unwrap_or(0);
            format!("{:?} {runs}/{mean}/{} ms, {} failed", JOBS[i].0, r[2].load(Relaxed), r[3].load(Relaxed))
        })
        .collect::<Vec<_>>()
        .join("; ");
    tracing::info!(
        "memory made ahead (since the start; worker {}; VICTORY_UPLOAD_AHEAD_ARENAS {}, VICTORY_COPIES_PLACED {}): upload arenas \
         ahead {}, taken {}, surplus {}, inline {}; scratch chunks ahead {}, surplus {}; copies' slab heaps ahead {}, taken {}, \
         surplus {}, inline {}; jobs (runs/mean/most from ask to done): {jobs}",
        if running() { "running" } else { "none" },
        if flags::upload_arenas_ahead() { "on" } else { "off" },
        if flags::copies_placed() { "on" } else { "off" },
        c(ARENA_AHEAD),
        c(ARENA_TAKEN),
        c(ARENA_SURPLUS),
        c(ARENA_INLINE),
        c(SCRATCH_AHEAD),
        c(SCRATCH_SURPLUS),
        c(COPY_HEAP_AHEAD),
        c(COPY_HEAP_TAKEN),
        c(COPY_HEAP_SURPLUS),
        c(COPY_HEAP_INLINE),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn jobs_are_in_their_numbers_places() {
        for (i, (job, _)) in JOBS.iter().enumerate() {
            assert_eq!(*job as usize, i);
        }
    }

    fn at(base: Instant, ms: u64) -> Option<Instant> {
        Some(base + Duration::from_millis(ms))
    }

    #[test]
    fn nothing_asked_sleeps() {
        let now = Instant::now();
        assert_eq!(next_job(&[0; N], 0, &[None; N], &[None; N], now, 1000), Pick::Sleep);
    }

    #[test]
    fn an_asked_job_runs() {
        let now = Instant::now();
        assert_eq!(next_job(&[900; N], 0, &[None; N], &[None; N], now, 1000), Pick::Run(0));
    }

    #[test]
    fn a_job_backing_off_keeps_its_ask_and_wakes_when_it_ends() {
        let now = Instant::now();
        let failed = [at(now, 500); N];
        assert_eq!(
            next_job(&[900; N], 0, &[None; N], &failed, now, 1000),
            Pick::SleepUntil(now + Duration::from_millis(500))
        );
        let later = [at(now, 100); N];
        assert_eq!(
            next_job(&[900; N], 0, &later, &[None; N], now, 1000),
            Pick::SleepUntil(now + Duration::from_millis(100))
        );
        // Once over, it runs.
        let past = now + Duration::from_millis(600);
        assert_eq!(next_job(&[900; N], 0, &later, &failed, past, 1600), Pick::Run(0));
    }

    #[test]
    fn jobs_run_by_priority() {
        let now = Instant::now();
        let mut asked = [0; N];
        asked[1] = 990;
        assert_eq!(next_job(&asked, 0, &[None; N], &[None; N], now, 1000), Pick::Run(1));
    }

    /// Two jobs asked again and again cannot keep a later one waiting: past
    /// `OVERDUE_MS` the oldest ask goes first.
    #[test]
    fn an_overdue_ask_goes_first_the_oldest_first() {
        let now = Instant::now();
        let mut asked = [0; N];
        asked[0] = 1990; // fresh, first by priority
        asked[1] = 1500; // overdue
        assert_eq!(next_job(&asked, 0, &[None; N], &[None; N], now, 2000), Pick::Run(1));
    }

    #[test]
    fn an_urgent_ask_skips_a_later_back_off_but_not_a_failed_one() {
        let now = Instant::now();
        let later = [at(now, 100); N];
        assert_eq!(next_job(&[900; N], 1, &later, &[None; N], now, 1000), Pick::Run(0));
        let failed = [at(now, 500); N];
        assert_eq!(
            next_job(&[900; N], 1, &later, &failed, now, 1000),
            Pick::SleepUntil(now + Duration::from_millis(500))
        );
    }

    #[test]
    fn without_a_thread_an_ask_says_so() {
        // `start_once` is a `Once`; `running()` stays false in a test binary
        // until something starts it, and every ask says so.
        assert!(!running());
        assert!(!want(Job::Arena));
        assert!(!want_now(Job::Arena));
    }
}
