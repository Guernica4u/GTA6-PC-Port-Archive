//! The next scene's pipelines, made from the library in the background
//! (`VICTORY_PRELOAD=1`; off by default).
//!
//! A run creates its pipelines as it loads — tens of thousands of them — but
//! makes one only when a draw or dispatch first asks for it (`make`); the ones
//! earlier runs drew with are started at creation (`library`'s early list).
//! Pipelines a run creates only later, when the next scene comes in, are not:
//! they are made on that scene's first frames, from the library when it has
//! them and compiled when it has not, and that first use is where the hitch
//! is.
//!
//! Once the pipeline queue first runs dry after a scene's worth of pipelines
//! has been made ([`may_begin`]), one bounded batch ([`batch`]) takes the
//! pipelines of the early list this run has not created yet — the early list
//! only: the tens of thousands a run creates are its own to make — the ones
//! known slow to make first ([`candidates`]: `slow-pipelines.txt` orders them
//! by how long their first use took — with a shader replacement pack active
//! its keys are the replaced ones and the early list's are not, so the key
//! order ranks them then), finds their shaders and graphics state in the
//! `known-pipelines.bin` book (`known::wanted_pipelines`), and starts them on
//! the pipeline workers at the early priority — never on the title's threads,
//! and below any draw's ask. A started one is kept for the title's own
//! creation of the same pipeline to take ([`take`]): made, it is resident;
//! still being made, that creation's first ask waits for the one make instead
//! of compiling the same name a second time. The next scene's first draw then
//! finds it made; on a host that lets an unasked pipeline go once it is stored
//! in the library, a settled one is dropped and the library makes the next
//! creation quick instead.
//!
//! Bounds: one batch a run, [`DEFAULT_CANDIDATES`] pipelines
//! (`VICTORY_PRELOAD_N` sets it, up to [`MAX_CANDIDATES`]), one batch in
//! flight, and [`BATCH_WAIT`] waited for it before the summary — pipelines
//! still being made then finish on the workers in their own time and stay
//! registered for the title's creation. At most a batch's worth are ever
//! registered. Nothing is started for a pipeline the run has already created,
//! one whose shaders a switch leaves out, one the driver's compiler crashed on
//! before, or one whose book row is not this run's key (a shader replacement
//! pack, an older book).

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use super::make::{self, Pending};

/// A title pipeline key as a `known-pipelines.bin` row keeps it: the first 16
/// bytes of the 32-hex-digit key.
pub(super) type Key = [u8; 16];

/// Pipelines one batch preloads at most, when `VICTORY_PRELOAD_N` says nothing.
const DEFAULT_CANDIDATES: usize = 64;
/// The most `VICTORY_PRELOAD_N` may ask for.
const MAX_CANDIDATES: usize = 256;
const _: () = assert!(DEFAULT_CANDIDATES <= MAX_CANDIDATES);
/// Pipelines a run makes before its pipeline queue first runs dry: a scene's
/// worth (the title's first world frame wants over 1,200), so a menu or an
/// otherwise tiny run does not preload.
const MIN_QUEUED: u64 = 500;
/// A run this long in is past its startup: the queue's first dry spell after
/// it is the title's world running.
const AFTER_MS: u64 = 15_000;
/// How long a batch waits for its pipelines before reporting; those still
/// being made then finish on the workers.
const BATCH_WAIT: Duration = Duration::from_secs(30);
/// How often the batch looks at them.
const POLL: Duration = Duration::from_millis(20);

/// `VICTORY_PRELOAD=1` turns the preload on; unset, `0` or anything else is
/// off, as before.
fn parse_switch(value: Option<&str>) -> bool {
    value.is_some_and(|value| value.trim() == "1")
}

/// Whether the preload is on (`VICTORY_PRELOAD=1`, off by default).
fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| parse_switch(std::env::var("VICTORY_PRELOAD").ok().as_deref()))
}

/// Pipelines one batch preloads at most: `VICTORY_PRELOAD_N` (1 to
/// [`MAX_CANDIDATES`]), else [`DEFAULT_CANDIDATES`].
fn parse_limit(value: Option<&str>) -> usize {
    value
        .and_then(|value| value.trim().parse::<usize>().ok())
        .unwrap_or(DEFAULT_CANDIDATES)
        .clamp(1, MAX_CANDIDATES)
}

fn limit() -> usize {
    static LIMIT: OnceLock<usize> = OnceLock::new();
    *LIMIT.get_or_init(|| parse_limit(std::env::var("VICTORY_PRELOAD_N").ok().as_deref()))
}

const IDLE: u8 = 0;
const RUNNING: u8 = 1;
const DONE: u8 = 2;

/// The one batch: [`IDLE`] until it starts, [`RUNNING`] while it makes its
/// pipelines, [`DONE`] after — a run preloads once.
static STATE: AtomicU8 = AtomicU8::new(IDLE);

/// What the run and the batch know of each other: the title pipelines the run
/// has created, and the preloads made or being made for keys it has not.
#[derive(Default)]
struct Seen {
    created: HashSet<Key>,
    /// One for each pipeline the batch started (or is about to): a creation of
    /// that pipeline takes it instead of starting a second make of the same
    /// name, which is the hitch this is for.
    preloads: HashMap<Key, Arc<Pending>>,
}

impl Seen {
    /// The title this run created the pipeline `prefix` names.
    fn created(&mut self, prefix: Key) {
        self.created.insert(prefix);
    }

    /// Keeps `p` for the title's creation of the pipeline `prefix` names and
    /// says whether the batch is to start it: not when the run has created that
    /// pipeline already (its own creation makes it).
    fn start_preload(&mut self, prefix: Key, p: &Arc<Pending>) -> bool {
        if self.created.contains(&prefix) {
            return false;
        }
        self.preloads.insert(prefix, p.clone());
        true
    }

    /// The preload of the pipeline a creation names: taken once, and only while
    /// it is of use ([`make::preload_adoptable`]): made and resident, or still
    /// to be made.
    fn take(&mut self, prefix: Key) -> Option<Arc<Pending>> {
        let p = self.preloads.remove(&prefix)?;
        make::preload_adoptable(&p).then_some(p)
    }

    /// A preload the batch started has settled: drop it unless a creation of the
    /// same pipeline still has a use for it (a resident one; one still to be
    /// made stays too, and its creation's first ask waits for that one make).
    fn settle(&mut self, prefix: Key) {
        let adoptable = self.preloads.get(&prefix).is_some_and(|p| make::preload_adoptable(p));
        if !adoptable {
            self.preloads.remove(&prefix);
        }
    }
}

/// One lock for both, so a creation cannot slip between the batch looking at
/// what the run created and keeping a pipeline for it.
static SEEN: Mutex<Option<Seen>> = Mutex::new(None);

fn with_seen<R>(f: impl FnOnce(&mut Seen) -> R) -> R {
    let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
    f(seen.get_or_insert_with(Seen::default))
}

/// The title this run created the pipeline `title_key` names: the preload
/// skips it. Called at every pipeline creation (a no-op unless the preload is
/// on; once its one batch is done nothing reads the set, so nothing is kept).
pub(super) fn note_created(title_key: &str) {
    if !on() || STATE.load(Ordering::Relaxed) == DONE {
        return;
    }
    let Some(prefix) = super::known::hex_to_16(title_key) else { return };
    with_seen(|seen| seen.created(prefix));
}

/// The preload's pipeline of the title pipeline `fresh` names, if one was
/// kept for it: the title's creation takes it instead of starting another make
/// — a made one, or one being made, whose first ask then waits for that one
/// make rather than compiling the same name again.
pub(super) fn take(fresh: &Arc<Pending>) -> Option<Arc<Pending>> {
    if !on() {
        return None;
    }
    let prefix = super::known::hex_to_16(fresh.title_key())?;
    with_seen(|seen| seen.take(prefix))
}

fn created_snapshot() -> HashSet<Key> {
    with_seen(|seen| seen.created.clone())
}

/// One pipeline the batch may preload, with the time making it last took.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Candidate {
    key: Key,
    /// Milliseconds it took to make when it was, from `slow-pipelines.txt`
    /// (0: not known slow).
    slow_ms: u64,
}

/// The batch's candidates: the pipelines of earlier runs' early list that this
/// run has not created, the ones known slow to make first (slowest first:
/// those are the first-use hitches), the rest in key order; at most `cap`.
fn candidates(early: &HashSet<Key>, slow: &HashMap<Key, u64>, created: &HashSet<Key>, cap: usize) -> Vec<Candidate> {
    let mut ranked: Vec<Candidate> = early
        .iter()
        .filter(|key| !created.contains(*key))
        .map(|key| Candidate {
            key: *key,
            slow_ms: slow.get(key).copied().unwrap_or(0),
        })
        .collect();
    ranked.sort_unstable_by(|a, b| b.slow_ms.cmp(&a.slow_ms).then_with(|| a.key.cmp(&b.key)));
    ranked.truncate(cap);
    ranked
}

/// Whether the one batch may begin: it is [`IDLE`], the pipeline queue has
/// made a scene's worth of pipelines ([`MIN_QUEUED`]) and run dry, and the run
/// is past its startup ([`AFTER_MS`]).
fn may_begin(state: u8, queued: u64, waiting: u64, now_ms: u64) -> bool {
    state == IDLE && waiting == 0 && queued >= MIN_QUEUED && now_ms >= AFTER_MS
}

/// Takes the batch's one start; false if one has begun or finished.
fn begin(state: &AtomicU8) -> bool {
    state.compare_exchange(IDLE, RUNNING, Ordering::AcqRel, Ordering::Relaxed).is_ok()
}

fn finish(state: &AtomicU8) {
    state.store(DONE, Ordering::Release);
}

/// Called by the pipeline workers when they run out of work
/// (`make::drained`): starts the one batch on a thread of its own when the
/// run is to preload and has settled.
pub(super) fn tick() {
    if !on() {
        return;
    }
    let (waiting, queued, _) = make::progress();
    if !may_begin(STATE.load(Ordering::Relaxed), queued, waiting, crate::host::now_ms()) {
        return;
    }
    if !begin(&STATE) {
        return;
    }
    let spawned = std::thread::Builder::new()
        .name("victory-pipeline-preload".into())
        .spawn(|| {
            let summary = batch(limit());
            tracing::info!(
                candidates = summary.candidates,
                preloaded = summary.preloaded,
                skipped = summary.skipped,
                ms = summary.ms,
                "pipelines preloaded for the next scene (VICTORY_PRELOAD)"
            );
            finish(&STATE);
        });
    if let Err(e) = spawned {
        finish(&STATE);
        tracing::warn!(error = %e, "pipeline preload: no thread");
    }
}

/// What a batch did: candidates it chose, pipelines it made, the rest (no book
/// row: never made in an earlier run or no book; left out by a switch;
/// refused by the host; or still being made when [`BATCH_WAIT`] passed), and
/// how long it took.
struct Summary {
    candidates: usize,
    preloaded: usize,
    skipped: usize,
    ms: u64,
}

/// The one batch: choose, read the book for those keys, start them on the
/// workers, and wait (bounded) for them.
fn batch(limit: usize) -> Summary {
    let began = Instant::now();
    let Some(dir) = super::library::folder() else {
        return Summary {
            candidates: 0,
            preloaded: 0,
            skipped: 0,
            ms: 0,
        };
    };
    let picked = candidates(
        &super::library::early_prefixes(),
        &super::library::slow_prefixes(),
        &created_snapshot(),
        limit,
    );
    let candidates = picked.len();
    let wanted: HashSet<Key> = picked.iter().map(|candidate| candidate.key).collect();
    let mut slots: Vec<(Key, Option<Arc<Pending>>)> = Vec::new();
    for (prefix, shaders, graphics) in super::known::wanted_pipelines(&dir, &wanted, limit) {
        let p = Arc::new(Pending::new(shaders, graphics));
        // A row is named by the key its run wrote. One whose key this run names
        // differently (a shader replacement pack was active, an older build's
        // row) is not the candidate: left to the title's own creation.
        if super::known::hex_to_16(p.title_key()) != Some(prefix) {
            continue;
        }
        // A pipeline the driver's compiler crashed on before is not started
        // here (the title's own creation skips it the same way).
        if make::known_bad(&p) {
            continue;
        }
        // Registered before it is started: a title creation of the same
        // pipeline from here on takes this one instead of making it again, and
        // a pipeline the run has created meanwhile is not started at all.
        if !with_seen(|seen| seen.start_preload(prefix, &p)) {
            continue;
        }
        make::preload_start(&p);
        slots.push((prefix, Some(p)));
    }
    let mut results: Vec<Option<bool>> = vec![None; slots.len()];
    loop {
        let mut left = 0;
        for (at, (prefix, slot)) in slots.iter_mut().enumerate() {
            if results[at].is_some() {
                continue;
            }
            let result = match slot.as_ref() {
                Some(p) => make::preload_result(p),
                None => continue,
            };
            results[at] = result;
            if result.is_some() {
                slot.take();
                // Made and resident stays for a creation; refused or let go is
                // of no use now and is dropped (a fresh creation loads the
                // library's copy then).
                with_seen(|seen| seen.settle(*prefix));
            } else {
                left += 1;
            }
        }
        if left == 0 || began.elapsed() >= BATCH_WAIT {
            break;
        }
        std::thread::sleep(POLL);
    }
    let preloaded = results.iter().filter(|result| **result == Some(true)).count();
    Summary {
        candidates,
        preloaded,
        skipped: candidates - preloaded,
        ms: began.elapsed().as_millis() as u64,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(n: u32) -> Key {
        super::super::known::hex_to_16(&format!("{n:032x}")).unwrap()
    }

    fn keys(ns: &[u32]) -> HashSet<Key> {
        ns.iter().copied().map(key).collect()
    }

    fn slow(ns: &[(u32, u64)]) -> HashMap<Key, u64> {
        ns.iter().map(|&(n, ms)| (key(n), ms)).collect()
    }

    /// Off unless asked for by name: an unset or other value keeps the run as
    /// it was.
    #[test]
    fn the_switch_is_opt_in_and_only_one_turns_it_on() {
        assert!(!parse_switch(None));
        for value in ["", "0", "true", "yes", "2", " 0 "] {
            assert!(!parse_switch(Some(value)), "{value:?}");
        }
        assert!(parse_switch(Some("1")));
        assert!(parse_switch(Some(" 1 ")));
    }

    /// The batch's size is bounded whatever the switch says.
    #[test]
    fn the_batch_size_is_bounded() {
        assert_eq!(parse_limit(None), DEFAULT_CANDIDATES);
        assert_eq!(parse_limit(Some("7")), 7);
        assert_eq!(parse_limit(Some("0")), 1);
        assert_eq!(parse_limit(Some("9999")), MAX_CANDIDATES);
        assert_eq!(parse_limit(Some("x")), DEFAULT_CANDIDATES);
        assert_eq!(DEFAULT_CANDIDATES, 64);
    }

    /// The slowest first-use pipelines come first, then key order; a batch
    /// takes no more than its cap.
    #[test]
    fn candidates_are_the_early_list_slowest_first_and_capped() {
        let early = keys(&[1, 2, 3, 4]);
        let slow = slow(&[(1, 2_000), (3, 900)]);
        let picked = candidates(&early, &slow, &HashSet::new(), 10);
        let order: Vec<Key> = picked.iter().map(|candidate| candidate.key).collect();
        assert_eq!(order, vec![key(1), key(3), key(2), key(4)]);
        assert_eq!(picked[0].slow_ms, 2_000);
        assert_eq!(picked[2].slow_ms, 0);

        let picked = candidates(&early, &slow, &HashSet::new(), 2);
        let order: Vec<Key> = picked.iter().map(|candidate| candidate.key).collect();
        assert_eq!(order, vec![key(1), key(3)]);
        assert!(candidates(&early, &slow, &HashSet::new(), 0).is_empty());
    }

    /// What the run created is skipped; a pipeline no earlier run drew with is
    /// not a candidate even when it is known slow.
    #[test]
    fn candidates_skip_what_the_run_created_and_what_no_earlier_run_drew() {
        let early = keys(&[1, 2, 3]);
        let slow = slow(&[(1, 500), (9, 9_000)]);
        let picked = candidates(&early, &slow, &keys(&[1]), 10);
        let order: Vec<Key> = picked.iter().map(|candidate| candidate.key).collect();
        assert_eq!(order, vec![key(2), key(3)]);
        assert_eq!(picked[1].slow_ms, 0);
    }

    /// One batch a run: started once, never again, and done stays done.
    #[test]
    fn one_batch_begins_once_and_never_again() {
        let state = AtomicU8::new(IDLE);
        assert!(begin(&state));
        assert!(!begin(&state));
        finish(&state);
        assert!(!begin(&state));
        assert_eq!(state.load(Ordering::Relaxed), DONE);
    }

    /// A batch begins only when the workers have made a scene's worth of
    /// pipelines and run dry, and the run is past its startup.
    #[test]
    fn a_batch_begins_only_when_the_queue_has_drained_a_scene() {
        assert!(may_begin(IDLE, MIN_QUEUED, 0, AFTER_MS));
        assert!(may_begin(IDLE, MIN_QUEUED + 1, 0, AFTER_MS + 1));
        assert!(!may_begin(RUNNING, MIN_QUEUED, 0, AFTER_MS));
        assert!(!may_begin(DONE, MIN_QUEUED, 0, AFTER_MS));
        assert!(!may_begin(IDLE, MIN_QUEUED - 1, 0, AFTER_MS)); // too few: a menu
        assert!(!may_begin(IDLE, MIN_QUEUED, 1, AFTER_MS)); // still making
        assert!(!may_begin(IDLE, MIN_QUEUED, 0, AFTER_MS - 1)); // still starting
    }

    /// The handoff: a creation takes the preload registered for it (made or
    /// still to be made) instead of starting a second make of the same name,
    /// and one the run created first is never started.
    #[test]
    fn a_creation_takes_the_preload_registered_for_it() {
        let mut seen = Seen::default();
        let k = key(1);
        // Kept before the creation, and the creation takes it once.
        let in_flight = make::preload_test_pending(None, true, make::PRELOAD_TEST_MAKING);
        assert!(seen.start_preload(k, &in_flight));
        seen.created(k);
        let taken = seen.take(k).expect("the creation takes the pipeline being made");
        assert!(Arc::ptr_eq(&taken, &in_flight));
        assert!(seen.take(k).is_none());
    }

    /// A creation that came first: its own make is the only one (creation
    /// before keep).
    #[test]
    fn a_pipeline_the_run_created_first_is_not_started() {
        let mut seen = Seen::default();
        let k = key(1);
        seen.created(k);
        let p = make::preload_test_pending(None, false, make::PRELOAD_TEST_IDLE);
        assert!(!seen.start_preload(k, &p));
        assert!(seen.take(k).is_none());
    }

    /// A settled preload is dropped unless a creation can still use it: one
    /// still to be made stays (its creation waits for that one make), refused
    /// and let-go ones do not.
    #[test]
    fn a_settled_preload_stays_only_while_a_creation_can_use_it() {
        let mut seen = Seen::default();
        let (making, refused, let_go) = (key(1), key(2), key(3));
        let p_making = make::preload_test_pending(None, true, make::PRELOAD_TEST_MAKING);
        let p_refused = make::preload_test_pending(Some(false), true, make::PRELOAD_TEST_MAKING);
        let p_let_go = make::preload_test_pending(None, true, make::PRELOAD_TEST_IDLE);
        for (prefix, p) in [(making, &p_making), (refused, &p_refused), (let_go, &p_let_go)] {
            assert!(seen.start_preload(prefix, p));
        }
        seen.settle(making);
        seen.settle(refused);
        seen.settle(let_go);
        assert!(seen.take(making).is_some(), "still being made");
        assert!(seen.take(refused).is_none(), "refused");
        assert!(seen.take(let_go).is_none(), "let go after being stored");
    }

    /// What a batch's pipeline reads as, through the real [`Pending`]: nothing
    /// made and an idle queue is a made pipeline (let go after the library
    /// stored it) only once it has been started — the `made=None && idle`
    /// contract the preload counts on.
    #[test]
    fn the_preload_reads_a_pipelines_state_through_pending() {
        let idle = make::PRELOAD_TEST_IDLE;
        let queued = make::PRELOAD_TEST_QUEUED;
        let making = make::PRELOAD_TEST_MAKING;
        let cases = [
            (None, false, idle, None, true), // not started: nothing made
            (None, true, queued, None, true), // queued
            (None, true, idle, Some(true), false), // let go after being stored
            (None, true, making, None, true), // being made
            (Some(false), true, idle, Some(false), false), // refused
        ];
        for (made, started, queue_state, result, adoptable) in cases {
            let p = make::preload_test_pending(made, started, queue_state);
            assert_eq!(make::preload_result(&p), result, "made={made:?} started={started}");
            assert_eq!(make::preload_adoptable(&p), adoptable, "made={made:?} started={started}");
        }
    }
}
