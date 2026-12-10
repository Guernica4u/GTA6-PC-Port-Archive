//! First uploads of textures picked by index on a copy queue of their own
//! (`VICTORY_UPLOAD_AHEAD`): read, detiled and copied by threads of ours as
//! soon as the texture pass has made them, and the slots that wait for them
//! shown when the copy has run. Recorded into the pass's list, as every other
//! upload is, the copy ran with the frame that needs it, so a slot that shows
//! its texture only after its upload ([`crate::descriptor::host::show_after`])
//! was black or grey in that frame, and in the next.
//!
//! Only a texture that no list has used is taken: made in the last second,
//! in the common state, and never asked for an upload before
//! ([`crate::resource::HostTexture::ahead`]). It stays in the common state
//! (a copy queue's copies leave it there), from which the card's shaders read
//! it as any texture.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU8, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Condvar, Mutex, OnceLock};

use windows::Win32::Graphics::Direct3D12::*;
use windows::core::Interface;

use super::Staging;
use crate::object::This;
use crate::resource::HostTexture;

/// [`HostTexture::ahead`]: no upload was asked for yet; one is on its way
/// here; it has run; one was recorded into a list.
pub(crate) const NONE: u8 = 0;
const PENDING: u8 = 1;
const DONE: u8 = 2;
pub(crate) const LISTED: u8 = 3;

/// Bytes of title memory on their way at most: past it uploads go into the
/// lists, as before.
const MOST: u64 = 96 << 20;
/// Bytes and textures of one submission at most: small batches keep copy-queue
/// fence latency minimal (~0.2 ms) so newly streamed textures flip out of the
/// neutral grey stand-in before the frame submits.
const BATCH: (u64, usize) = (2 << 20, 16);

/// Whether it is on (`VICTORY_UPLOAD_AHEAD`; on by default, `0` turns it off).
pub(crate) fn on() -> bool {
    #[cfg(feature = "diagnostics")]
    if let Some(on) = crate::ab::pick("VICTORY_UPLOAD_AHEAD") {
        return on;
    }
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_UPLOAD_AHEAD").is_none_or(|v| v != "0"))
}

/// Whether a submission waits only for the host copies its own lists use
/// (`VICTORY_TEXTURE_SERIAL_WAIT`; on by default, `0` = the global wait, as
/// before). A/B-testable in diagnostics builds.
///
/// The global wait ([`land`]) waits for every upload on its way, so a
/// submission that uses a few newly streamed textures waits behind unrelated
/// world uploads for up to the frame's share (`VICTORY_TEXTURES_LAND_US`).
/// With this on, where the submission's pending textures are known
/// ([`note_pending`]), only their serials are waited for and promoted
/// ([`wait_for_serials`]), and a batch whose lists were all left out — which
/// runs nothing on the card — is not waited for at all.
pub(crate) fn serial_wait() -> bool {
    #[cfg(feature = "diagnostics")]
    if let Some(on) = crate::ab::pick("VICTORY_TEXTURE_SERIAL_WAIT") {
        return on;
    }
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_TEXTURE_SERIAL_WAIT").is_none_or(|v| v != "0"))
}

/// An upload on its way.
pub(crate) struct Job {
    staging: Arc<Staging>,
    copy: Arc<HostTexture>,
    asked: std::time::Instant,
    /// What to do when it has run; `None`: it has.
    then: Mutex<Option<Vec<Box<dyn FnOnce() + Send>>>>,
}

impl Job {
    /// Calls `f` when the copy has run: now if it has (never if aborted/unstaged).
    pub(crate) fn then(&self, f: impl FnOnce() + Send + 'static) {
        let mut then = self.then.lock().unwrap_or_else(|e| e.into_inner());
        match then.as_mut() {
            Some(then) => then.push(Box::new(f)),
            None => {
                drop(then);
                if self.copy.ahead.load(std::sync::atomic::Ordering::Acquire) == DONE {
                    f();
                }
            }
        }
    }
}

/// What a texture asked for here gets.
pub(crate) enum Taken {
    /// A job of its own, to be [`send`] once what follows it is added.
    New(Arc<Job>),
    /// One already on its way, or that has run.
    Known(Arc<Job>),
}

static QUEUE: (Mutex<VecDeque<Arc<Job>>>, Condvar) = (Mutex::new(VecDeque::new()), Condvar::new());
/// Those on their way, by host copy ([`HostTexture::serial`]).
static ON_THEIR_WAY: Mutex<Vec<(u64, Arc<Job>)>> = Mutex::new(Vec::new());
static LANDED: Condvar = Condvar::new();
static BYTES: AtomicU64 = AtomicU64::new(0);
/// Since the start: uploads, bytes, microseconds from the asking until the
/// copy had run, the longest; askings turned down; waits of lists.
static STATS: [AtomicU64; 6] = [const { AtomicU64::new(0) }; 6];

/// Takes the first upload of `resource`'s levels from `first` on, `there` of
/// whose bytes are mapped (`u64::MAX`: not known). `None`: the list's.
pub(crate) fn take(resource: This, first: u32, there: u64) -> Option<Taken> {
    if on() { claim(resource, first, there) } else { None }
}

fn claim(resource: This, first: u32, there: u64) -> Option<Taken> {
    workers()?;
    let turned_down = || {
        STATS[4].fetch_add(1, Relaxed);
        None
    };
    let copy = crate::resource::host_copy(resource)?;
    if copy.ahead.load(Relaxed) == PENDING {
        let way = ON_THEIR_WAY.lock().unwrap_or_else(|e| e.into_inner());
        return way.iter().find(|(serial, _)| *serial == copy.serial).map(|(_, job)| Taken::Known(job.clone()));
    }
    // (`VICTORY_RESIDENCY=1`: less on its way with 32 GiB of RAM or less,
    // none while commit is short.)
    if !crate::residency::allow_staging_growth(false)
        || busy()
        || copy.flags() & 0x7 != 0
        || copy.state.load(Relaxed) != 0
        || copy.grown.load(Relaxed)
        || copy.tiled.is_some()
        || copy.holds.lock().unwrap_or_else(|e| e.into_inner()).is_some()
        || !crate::pool::fresh(&copy.texture)
        || super::host_wrote(resource as usize)
        || crate::resource::alias_of(resource).is_some()
    {
        return turned_down();
    }
    if copy.ahead.compare_exchange(NONE, PENDING, Relaxed, Relaxed).is_err() {
        return turned_down();
    }
    super::PICKING.set(Some(there));
    let staging = super::staging(resource, &copy, first);
    super::PICKING.set(None);
    let Some(staging) = staging.filter(|s| {
        !s.on_demand
            && s.first >= s.level0
            && !s.uploaded.load(Relaxed)
            && s.once.load(Relaxed)
            && matches!(*s.card.lock().unwrap_or_else(|e| e.into_inner()), super::Card::None)
    }) else {
        copy.ahead.store(LISTED, Relaxed);
        return turned_down();
    };
    if super::no_wait() && super::fill_unlocked() {
        staging.expected.store(if there == u64::MAX { super::mapped_bytes(staging.memory, staging.read) } else { there }, Relaxed);
    }
    let job = Arc::new(Job { staging, copy, asked: std::time::Instant::now(), then: Mutex::new(Some(Vec::new())) });
    BYTES.fetch_add(job.staging.read as u64, Relaxed);
    ON_THEIR_WAY.lock().unwrap_or_else(|e| e.into_inner()).push((job.copy.serial, job.clone()));
    Some(Taken::New(job))
}

/// Sends a job of [`take`] on its way.
pub(crate) fn send(job: &Arc<Job>) {
    *OUT.0.lock().unwrap_or_else(|e| e.into_inner()) += 1;
    QUEUE.0.lock().unwrap_or_else(|e| e.into_inner()).push_back(job.clone());
    QUEUE.1.notify_one();
}

/// Jobs sent and not finished yet, what waits for them called included.
static OUT: (Mutex<u64>, Condvar) = (Mutex::new(0), Condvar::new());

/// Uploads sent and not finished yet ([`OUT`]).
pub(crate) fn outstanding() -> u64 {
    *OUT.0.lock().unwrap_or_else(|e| e.into_inner())
}

/// Submissions about to be sent whose pending textures were noted, by the
/// host fence value behind them: the host-copy serials their lists use
/// ([`note_pending`]), taken by [`send_parts_as`]'s call ([`take_pending`]).
static PENDING_TEXTURES: Mutex<Vec<(u64, Vec<u64>)>> = Mutex::new(Vec::new());
/// Most submissions noted and not sent: past it the oldest is forgotten and
/// its submission takes the global wait.
const PENDING_MOST: usize = 64;

/// Notes that the submission behind host fence `value` may use the host
/// copies `serials` (sorted, without repeats; `crate::host::Host::submit`
/// notes them before it hands the submission to the queue).
pub(crate) fn note_pending(value: u64, serials: Vec<u64>) {
    let mut pending = PENDING_TEXTURES.lock().unwrap_or_else(|e| e.into_inner());
    if pending.len() >= PENDING_MOST {
        pending.remove(0);
    }
    pending.push((value, serials));
}

/// The pending textures [`note_pending`] noted for `value`, if they are
/// still there; takes them.
pub(crate) fn take_pending(value: u64) -> Option<Vec<u64>> {
    let mut pending = PENDING_TEXTURES.lock().unwrap_or_else(|e| e.into_inner());
    let at = pending.iter().position(|(v, _)| *v == value)?;
    Some(pending.remove(at).1)
}

/// The bytes one upload on its way holds.
fn job_bytes(job: &Job) -> u64 {
    job.staging.read as u64
}

/// Splits the uploads on their way, as `(serial, bytes)`, into those
/// `pending` (sorted) names and those it does not: `(named, absent, absent
/// bytes)`. What the narrowed wait ([`land_serials`]) can leave behind.
fn split_pending(way: impl Iterator<Item = (u64, u64)>, pending: &[u64]) -> (u64, u64, u64) {
    let (mut named, mut absent, mut absent_bytes) = (0, 0, 0);
    for (serial, bytes) in way {
        if pending.binary_search(&serial).is_ok() {
            named += 1;
        } else {
            absent += 1;
            absent_bytes += bytes;
        }
    }
    (named, absent, absent_bytes)
}

/// The uploads on their way that `pending` (sorted) names and those it does
/// not, and the bytes of the latter: [`split_pending`] of [`ON_THEIR_WAY`].
fn on_their_way(pending: &[u64]) -> (u64, u64, u64) {
    let way = ON_THEIR_WAY.lock().unwrap_or_else(|e| e.into_inner());
    split_pending(way.iter().map(|(serial, job)| (*serial, job_bytes(job))), pending)
}

/// The bytes on their way at most ([`MOST`]).
fn most() -> u64 {
    if crate::residency::limited_host_ram() { 32 << 20 } else { MOST }
}

/// Whether [`take`] turns down every texture now for the bytes on their way.
pub(crate) fn busy() -> bool {
    BYTES.load(Relaxed) >= most()
}

/// Waits until [`busy`] is not, or until `until`; whether it is not.
pub(crate) fn wait_room(until: std::time::Instant) -> bool {
    let mut way = ON_THEIR_WAY.lock().unwrap_or_else(|e| e.into_inner());
    while busy() {
        let now = std::time::Instant::now();
        if now >= until {
            return false;
        }
        let wait = (until - now).min(std::time::Duration::from_millis(5));
        way = LANDED.wait_timeout(way, wait).unwrap_or_else(|e| e.into_inner()).0;
    }
    true
}

/// How long the submissions of a frame wait in all for uploads on their way,
/// in microseconds (`VICTORY_TEXTURES_LAND_US`, 6,000; 0: not at all): [`land`].
/// Only blocks while copy-queue uploads are actively in flight; 2 ms timed out
/// on ~30% of submissions during streaming bursts, leaving slots on grey.
pub(crate) fn land_us() -> u64 {
    static US: OnceLock<u64> = OnceLock::new();
    *US.get_or_init(|| std::env::var("VICTORY_TEXTURES_LAND_US").ok().and_then(|v| v.trim().parse().ok()).unwrap_or(6_000))
}

/// Since the start: submissions that waited ([`land`]), the microseconds, and
/// those of them by whose end everything on its way was there. With
/// [`serial_wait`] the narrowed wait ([`land_serials`]) counts here too, and
/// "everything" is every pending texture ([`note_pending`]).
pub(crate) static LANDED_FOR: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];

/// Since the start, of the narrowed waits ([`land_serials`]): submissions,
/// microseconds waited, uploads on their way when the wait began, of those
/// absent from the submission's pending textures, still on their way when
/// the wait ended, the bytes of those absent, and submissions whose pending
/// set was known and held nothing on its way at all.
pub(crate) static LANDED_SERIAL: [AtomicU64; 7] = [const { AtomicU64::new(0) }; 7];

/// Since the start, of the batches whose lists were all left out
/// (`VICTORY_SKIP_EMPTY_LISTS`), which run nothing on the card: those that
/// skipped the wait ([`serial_wait`]), the uploads they left on their way,
/// their bytes; those that took the global wait instead (the switch off,
/// [`land`]) and the microseconds it spent; and those with nothing on its
/// way to wait for.
pub(crate) static LANDED_EMPTY: [AtomicU64; 6] = [const { AtomicU64::new(0) }; 6];

/// The frame whose share of [`land_us`] was spent ([`LANDED_FOR`]), and the
/// microseconds spent in it by the submissions that waited.
static SPENT: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

/// Microseconds of a frame's `most` that are left after `spent` of frame
/// `of`, at frame `frame`.
fn land_left(most: u64, frame: u64, of: u64, spent: u64) -> u64 {
    if frame == of { most.saturating_sub(spent) } else { most }
}

/// What a submission's wait is, from the switch, whether every list of the
/// batch was left out, and its pending textures (when they are known).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Wait {
    /// The global wait, as before the switch: every upload on its way.
    Global,
    /// Only the pending textures' serials ([`wait_for_serials`]).
    Serials,
    /// Nothing: an elided batch, or no texture on its way that the
    /// submission can use.
    Skip,
}

/// [`Wait`] for a submission: the switch off is the global wait, as before;
/// on, a fully elided batch waits for nothing (it runs nothing on the card),
/// a submission whose pending textures are known waits for those, and one
/// whose pending textures are not known takes the global wait.
pub(crate) fn plan(on: bool, empty: bool, pending: Option<&[u64]>) -> Wait {
    if !on {
        return Wait::Global;
    }
    if empty || pending.is_some_and(<[u64]>::is_empty) {
        return Wait::Skip;
    }
    match pending {
        Some(_) => Wait::Serials,
        None => Wait::Global,
    }
}

/// What the wait of a submission does: [`plan`] for the switch and its
/// pending textures ([`take_pending`]), then the wait itself.
pub(crate) fn land_submission(empty: bool, pending: Option<&[u64]>) {
    match plan(serial_wait(), empty, pending) {
        Wait::Global if empty => {
            // The switch off, as before: even a batch that runs nothing waits
            // for every upload on its way, and what that costs is counted.
            let began = std::time::Instant::now();
            land();
            LANDED_EMPTY[3].fetch_add(1, Relaxed);
            LANDED_EMPTY[4].fetch_add(began.elapsed().as_micros() as u64, Relaxed);
        }
        Wait::Global => land(),
        Wait::Serials => land_serials(pending.unwrap_or_default()),
        Wait::Skip => {
            // An elided batch ([`land_submission`]'s `empty`) runs nothing on
            // the card; one with no pending texture can read none. What still
            // must be published before its wait is skipped was published by
            // the caller before it got here: the slots that waited for a
            // texture's host copy (`crate::descriptor::make_waiting_of`) and
            // the copy queue's own completions, which publish their slots on
            // the upload threads (`finish`), not on the submitting one. So no
            // ordering between the submission's fence and an upload's copy
            // remains to be waited for.
            let on_way = outstanding();
            if empty {
                if on_way == 0 {
                    LANDED_EMPTY[5].fetch_add(1, Relaxed);
                } else {
                    LANDED_EMPTY[0].fetch_add(1, Relaxed);
                    LANDED_EMPTY[1].fetch_add(on_way, Relaxed);
                    LANDED_EMPTY[2].fetch_add(on_their_way(&[]).2, Relaxed);
                }
            } else {
                LANDED_SERIAL[6].fetch_add(1, Relaxed);
            }
            log_serial_wait();
        }
    }
}

/// Called before a submission is handed to the card: the uploads on their
/// way land first, for as long as the frame's share lasts ([`land_us`]), so
/// the slots that wait for them show their texture when the submission's
/// draws read them. An upload takes 0.3 ms from its asking in the mean, and
/// the passes ask for them while the lists are recorded, so most are there
/// by now; those still on their way are the slots that show the stand-in for
/// a frame. (401,523 of the 415,000 slots shown after their upload in
/// play-20261128-164643-fast-softpages showed it meanwhile, 0.48 frames in
/// the mean.)
pub(crate) fn land() {
    let most = land_us();
    if most == 0 || outstanding() == 0 {
        return;
    }
    let frame = crate::frame::current();
    let left = land_left(most, frame, SPENT[0].load(Relaxed), SPENT[1].load(Relaxed));
    if left == 0 {
        return;
    }
    let began = std::time::Instant::now();
    let _waits = crate::timeline::span("a submission waits for textures on their way");
    let there = wait_idle(began + std::time::Duration::from_micros(left));
    let took = began.elapsed().as_micros() as u64;
    spend(frame, took);
    LANDED_FOR[0].fetch_add(1, Relaxed);
    LANDED_FOR[1].fetch_add(took, Relaxed);
    LANDED_FOR[2].fetch_add(u64::from(there), Relaxed);
}

/// The frame `frame`'s wait so far is `took` ([`land_left`]).
fn spend(frame: u64, took: u64) {
    if SPENT[0].swap(frame, Relaxed) == frame {
        SPENT[1].fetch_add(took, Relaxed);
    } else {
        SPENT[1].store(took, Relaxed);
    }
}

/// [`land`] narrowed to the host copies `pending` names (sorted, without
/// repeats): waits only until those are no longer on their way, promoting any
/// still queued to the front of the uploads, and counts what it leaves
/// behind (the uploads absent from `pending`, and their bytes). A submission
/// that samples or shows none of them has nothing to wait for.
pub(crate) fn land_serials(pending: &[u64]) {
    let most = land_us();
    if most == 0 || outstanding() == 0 {
        return;
    }
    let frame = crate::frame::current();
    let left = land_left(most, frame, SPENT[0].load(Relaxed), SPENT[1].load(Relaxed));
    if left == 0 {
        return;
    }
    let (named, absent, absent_bytes) = on_their_way(pending);
    let began = std::time::Instant::now();
    let _waits = crate::timeline::span("a submission waits for its textures on their way");
    let there = wait_for_sorted(pending, began + std::time::Duration::from_micros(left));
    let took = began.elapsed().as_micros() as u64;
    spend(frame, took);
    LANDED_FOR[0].fetch_add(1, Relaxed);
    LANDED_FOR[1].fetch_add(took, Relaxed);
    LANDED_FOR[2].fetch_add(u64::from(there), Relaxed);
    let left_on_their_way = on_their_way(pending).1;
    LANDED_SERIAL[0].fetch_add(1, Relaxed);
    LANDED_SERIAL[1].fetch_add(took, Relaxed);
    LANDED_SERIAL[2].fetch_add(named + absent, Relaxed);
    LANDED_SERIAL[3].fetch_add(absent, Relaxed);
    LANDED_SERIAL[4].fetch_add(left_on_their_way, Relaxed);
    LANDED_SERIAL[5].fetch_add(absent_bytes, Relaxed);
    log_serial_wait();
}

/// Since the start, for the narrowed waits and the elided batches: what they
/// waited for and what they left on its way (empty: nothing new).
fn log_serial_wait() {
    let narrowed = LANDED_SERIAL[0].load(Relaxed);
    if narrowed <= 4 || narrowed.is_multiple_of(2_000) {
        let us = LANDED_SERIAL[1].load(Relaxed);
        tracing::info!(
            "submissions wait for their own textures on their way (VICTORY_TEXTURE_SERIAL_WAIT=1), since the start: {narrowed}, \
             {:.1} ms from a submission's wait until it began in the mean, {} uploads on its way then, {} of them absent from its \
             pending textures ({} MB) and {} of those still on its way when the wait ended; {} submissions whose pending textures \
             were all there already",
            us as f64 / narrowed.max(1) as f64 / 1e3,
            LANDED_SERIAL[2].load(Relaxed),
            LANDED_SERIAL[3].load(Relaxed),
            LANDED_SERIAL[5].load(Relaxed) >> 20,
            LANDED_SERIAL[4].load(Relaxed),
            LANDED_SERIAL[6].load(Relaxed)
        );
    }
    let elided = LANDED_EMPTY[0].load(Relaxed);
    if elided > 0 && elided.is_multiple_of(500) {
        tracing::info!(
            "batches whose lists were all left out wait for no texture (VICTORY_TEXTURE_SERIAL_WAIT=1), since the start: {elided} \
             skipped with {} uploads ({} MB) left on their way; {} such batches with nothing on its way; with the switch off {} \
             waited for them, {} ms in all",
            LANDED_EMPTY[1].load(Relaxed),
            LANDED_EMPTY[2].load(Relaxed) >> 20,
            LANDED_EMPTY[5].load(Relaxed),
            LANDED_EMPTY[3].load(Relaxed),
            LANDED_EMPTY[4].load(Relaxed) / 1_000
        );
    }
}

/// Waits until every job sent has run and called what waited for it, or
/// until `until`; whether they have.
pub(crate) fn wait_idle(until: std::time::Instant) -> bool {
    let mut out = OUT.0.lock().unwrap_or_else(|e| e.into_inner());
    while *out > 0 {
        let now = std::time::Instant::now();
        if now >= until {
            return false;
        }
        out = OUT.1.wait_timeout(out, until - now).unwrap_or_else(|e| e.into_inner()).0;
    }
    true
}

/// Waits until no job the `asked` names is on its way (promoting those still
/// queued to the front of [`QUEUE`]), or until `until`; whether none is.
fn wait_until_gone(asked: impl Fn(u64) -> bool, until: std::time::Instant) -> bool {
    {
        let way = ON_THEIR_WAY.lock().unwrap_or_else(|e| e.into_inner());
        if !way.iter().any(|(s, _)| asked(*s)) {
            return true;
        }
    }
    // Promote any matching queued jobs to the front so upload workers pick them
    // up immediately ahead of unrelated world textures.
    {
        let mut queue = QUEUE.0.lock().unwrap_or_else(|e| e.into_inner());
        if queue.len() > 1 {
            let mut urgent = Vec::new();
            let mut i = 0;
            while i < queue.len() {
                if asked(queue[i].copy.serial) {
                    if let Some(job) = queue.remove(i) {
                        urgent.push(job);
                    }
                } else {
                    i += 1;
                }
            }
            for job in urgent.into_iter().rev() {
                queue.push_front(job);
            }
            QUEUE.1.notify_all();
        }
    }
    let mut way = ON_THEIR_WAY.lock().unwrap_or_else(|e| e.into_inner());
    while way.iter().any(|(s, _)| asked(*s)) {
        let now = std::time::Instant::now();
        if now >= until {
            return false;
        }
        let wait = (until - now).min(std::time::Duration::from_millis(5));
        way = LANDED.wait_timeout(way, wait).unwrap_or_else(|e| e.into_inner()).0;
    }
    true
}

/// Waits only until the specific host-texture `serials` are no longer pending
/// in [`ON_THEIR_WAY`] (promoting any still queued to the front of [`QUEUE`]),
/// or until `until`. Avoids stalling an exact decoration bake behind up to
/// 96 MiB of unrelated world texture uploads.
pub(crate) fn wait_for_serials(serials: &[u64], until: std::time::Instant) -> bool {
    if serials.is_empty() {
        return true;
    }
    wait_until_gone(|serial| serials.contains(&serial), until)
}

/// [`wait_for_serials`] for `serials` sorted and without repeats, as
/// [`land_serials`] takes them.
fn wait_for_sorted(serials: &[u64], until: std::time::Instant) -> bool {
    if serials.is_empty() {
        return true;
    }
    wait_until_gone(|serial| serials.binary_search(&serial).is_ok(), until)
}

/// A list is about to record an upload into `copy`: one on its way here runs
/// first, and no other is taken after it.
pub(crate) fn listed(copy: &HostTexture) {
    if copy.ahead.compare_exchange(NONE, LISTED, Relaxed, Relaxed) != Err(PENDING) {
        return;
    }
    STATS[5].fetch_add(1, Relaxed);
    let mut way = ON_THEIR_WAY.lock().unwrap_or_else(|e| e.into_inner());
    let started = std::time::Instant::now();
    while way.iter().any(|(serial, _)| *serial == copy.serial) && started.elapsed().as_millis() < 1000 {
        way = LANDED.wait_timeout(way, std::time::Duration::from_millis(50)).unwrap_or_else(|e| e.into_inner()).0;
    }
}

/// The copy queue and its threads, made on first use.
fn workers() -> Option<&'static ID3D12CommandQueue> {
    /// Free-threaded.
    struct Queue(ID3D12CommandQueue);
    // SAFETY: a command queue is free-threaded.
    unsafe impl Send for Queue {}
    // SAFETY: as above.
    unsafe impl Sync for Queue {}
    static WORKERS: OnceLock<Option<Queue>> = OnceLock::new();
    WORKERS
        .get_or_init(|| {
            let host = crate::host::host()?;
            // SAFETY: plain object creation.
            let queue: ID3D12CommandQueue = unsafe {
                host.device
                    .CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
                        Type: D3D12_COMMAND_LIST_TYPE_COPY,
                        ..Default::default()
                    })
                    .ok()?
            };
            let count = if crate::residency::limited_host_ram() {
                2
            } else if std::thread::available_parallelism().map_or(4, std::num::NonZeroUsize::get) >= 16 {
                6
            } else {
                4
            };
            for n in 0..count {
                let worker = Worker::new(&host.device, queue.clone()).ok()?;
                std::thread::Builder::new().name(format!("uploads ahead {n}")).spawn(move || worker.work()).ok()?;
            }
            Some(Queue(queue))
        })
        .as_ref()
        .map(|q| &q.0)
}

struct Worker {
    queue: ID3D12CommandQueue,
    allocator: ID3D12CommandAllocator,
    list: ID3D12GraphicsCommandList,
    fence: ID3D12Fence,
}

// SAFETY: a worker's objects are its thread's own; the queue is free-threaded.
unsafe impl Send for Worker {}

impl Worker {
    fn new(device: &ID3D12Device, queue: ID3D12CommandQueue) -> windows::core::Result<Worker> {
        // SAFETY: plain object creation.
        unsafe {
            let allocator: ID3D12CommandAllocator = device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_COPY)?;
            let list: ID3D12GraphicsCommandList =
                device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_COPY, &allocator, None)?;
            list.Close()?;
            Ok(Worker { queue, allocator, list, fence: device.CreateFence(0, D3D12_FENCE_FLAG_NONE)? })
        }
    }

    fn work(mut self) {
        let mut value = 0;
        loop {
            let mut jobs = Vec::new();
            {
                let mut queue = QUEUE.0.lock().unwrap_or_else(|e| e.into_inner());
                while queue.is_empty() {
                    queue = QUEUE.1.wait(queue).unwrap_or_else(|e| e.into_inner());
                }
                let mut bytes = 0;
                while bytes < BATCH.0 && jobs.len() < BATCH.1
                    && let Some(job) = queue.pop_front()
                {
                    bytes += job.staging.read as u64;
                    jobs.push(job);
                }
            }
            for job in &jobs {
                job.staging.refresh();
            }
            let (staged, unstaged): (Vec<_>, Vec<_>) = jobs
                .into_iter()
                .partition(|job| job.staging.staged.load(std::sync::atomic::Ordering::Acquire));
            if !unstaged.is_empty() {
                abort_jobs(unstaged);
            }
            if staged.is_empty() {
                continue;
            }
            value += 1;
            match self.copy(&staged, value) {
                Ok(()) => finish(staged),
                Err(e) => {
                    tracing::warn!(error = %e, textures = staged.len(), fence = value, "uploads ahead did not run");
                    abort_jobs(staged);
                }
            }
        }
    }

    fn record_batch(&self, jobs: &[Arc<Job>]) -> windows::core::Result<ID3D12CommandList> {
        // SAFETY: this worker owns the allocator and list, and its previous
        // batch has completed.
        unsafe {
            self.allocator.Reset()?;
            self.list.Reset(&self.allocator, None)?;
            for job in jobs {
                job.record(&self.list);
            }
            self.list.Close()?;
            self.list.cast()
        }
    }

    fn copy(&mut self, jobs: &[Arc<Job>], value: u64) -> windows::core::Result<()> {
        let list = self.record_batch(jobs).or_else(|error| {
            // Nothing was submitted yet; a list that failed Close cannot be reset.
            let host = crate::host::host().ok_or_else(|| error.clone())?;
            // SAFETY: querying the existing device before retrying on it.
            unsafe { host.device.GetDeviceRemovedReason()? };
            tracing::warn!(%error, "retrying background texture upload with a new copy list");
            *self = Self::new(&host.device, self.queue.clone())?;
            self.record_batch(jobs)
        })?;
        // SAFETY: the jobs hold the copy resources until this worker confirms
        // its fence.
        unsafe {
            self.queue.ExecuteCommandLists(&[Some(list)]);
            self.queue.Signal(&self.fence, value)?;
            // (Without an event: this waits.)
            self.fence.SetEventOnCompletion(value, windows::Win32::Foundation::HANDLE::default())?;
            verify_copy_fence(value, self.fence.GetCompletedValue())?;
        }
        Ok(())
    }
}

fn verify_copy_fence(expected: u64, completed: u64) -> windows::core::Result<()> {
    if completed == u64::MAX {
        return Err(windows::Win32::Graphics::Dxgi::DXGI_ERROR_DEVICE_REMOVED.into());
    }
    if completed < expected {
        return Err(windows::core::Error::new(
            windows::Win32::Foundation::E_FAIL,
            format!("copy fence reached {completed}, expected {expected}"),
        ));
    }
    Ok(())
}

/// Drops failed or unstaged background upload jobs without publishing
/// unuploaded/recycled staging memory, and re-queues their slots.
fn abort_jobs(jobs: Vec<Arc<Job>>) {
    for job in &jobs {
        job.copy.ahead.store(NONE, Relaxed);
        BYTES.fetch_sub(job.staging.read as u64, Relaxed);
        crate::descriptor::host::read_short(job.staging.memory as u64);
    }
    {
        let mut way = ON_THEIR_WAY.lock().unwrap_or_else(|e| e.into_inner());
        way.retain(|(serial, _)| !jobs.iter().any(|job| job.copy.serial == *serial));
        LANDED.notify_all();
    }
    let count = jobs.len() as u64;
    for job in jobs {
        let _ = job.then.lock().unwrap_or_else(|e| e.into_inner()).take();
    }
    let mut out = OUT.0.lock().unwrap_or_else(|e| e.into_inner());
    *out = out.saturating_sub(count);
    OUT.1.notify_all();
}

impl Job {
    /// # Safety
    /// `list` is an open copy list, and the job lives until it has run.
    unsafe fn record(&self, list: &ID3D12GraphicsCommandList) {
        let (s, texture) = (&self.staging, &self.copy.texture);
        for (i, footprint) in s.footprints.iter().enumerate() {
            let to = D3D12_TEXTURE_COPY_LOCATION {
                // SAFETY: a borrowed pointer the location never releases.
                pResource: unsafe { std::mem::transmute_copy(texture) },
                Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: s.first - s.level0 + i as u32 },
            };
            let from = D3D12_TEXTURE_COPY_LOCATION {
                // SAFETY: as above.
                pResource: unsafe { std::mem::transmute_copy(&s.buffer) },
                Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                    PlacedFootprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT { Offset: s.base + footprint.Offset, ..*footprint },
                },
            };
            // SAFETY: the caller's.
            unsafe { list.CopyTextureRegion(&to, 0, 0, 0, &from, None) };
        }
    }
}

/// The jobs' copies have run.
fn finish(jobs: Vec<Arc<Job>>) {
    for job in &jobs {
        job.staging.uploaded.store(true, Relaxed);
        job.staging.dirty.store(false, Relaxed);
        job.staging.note_held();
        job.staging.note_filled(&job.copy, 0);
        job.copy.ahead.store(DONE, std::sync::atomic::Ordering::Release);
        BYTES.fetch_sub(job.staging.read as u64, Relaxed);
    }
    {
        let mut way = ON_THEIR_WAY.lock().unwrap_or_else(|e| e.into_inner());
        way.retain(|(serial, _)| !jobs.iter().any(|job| job.copy.serial == *serial));
        LANDED.notify_all();
    }
    for job in &jobs {
        let us = job.asked.elapsed().as_micros() as u64;
        let n = STATS[0].fetch_add(1, Relaxed) + 1;
        let bytes = STATS[1].fetch_add(job.staging.read as u64, Relaxed) + job.staging.read as u64;
        let all = STATS[2].fetch_add(us, Relaxed) + us;
        let most = STATS[3].fetch_max(us, Relaxed).max(us);
        if n == 1 || n.is_multiple_of(5000) {
            tracing::info!(
                "textures uploaded ahead of the lists (VICTORY_UPLOAD_AHEAD=1), since the start: {n}, {} MB, {:.1} ms from the asking until they were there, the longest {:.0}; {} turned down, {} waited for by lists",
                bytes >> 20,
                all as f64 / n as f64 / 1e3,
                most as f64 / 1e3,
                STATS[4].load(Relaxed),
                STATS[5].load(Relaxed)
            );
        }
        let then = job.then.lock().unwrap_or_else(|e| e.into_inner()).take();
        for f in then.into_iter().flatten() {
            f();
        }
    }
    crate::descriptor::host::flip_now();
    let mut out = OUT.0.lock().unwrap_or_else(|e| e.into_inner());
    *out = out.saturating_sub(jobs.len() as u64);
    OUT.1.notify_all();
}

/// Whether `resource`'s host copy was filled here: no list still brings what
/// it shows.
pub(crate) fn there(resource: This) -> bool {
    crate::resource::made_copy(resource).is_some_and(|copy| copy.ahead.load(Relaxed) == DONE)
}

/// The state of [`HostTexture::ahead`] of a new host copy.
pub(crate) fn fresh() -> AtomicU8 {
    AtomicU8::new(NONE)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_completed_copy_fence_can_publish_textures() {
        assert!(verify_copy_fence(17, 16).is_err());
        assert!(verify_copy_fence(17, u64::MAX).is_err());
        assert!(verify_copy_fence(17, 17).is_ok());
        assert!(verify_copy_fence(17, 18).is_ok());
    }

    #[test]
    fn the_submissions_of_a_frame_share_one_wait() {
        assert_eq!(land_left(1_000, 7, 6, 900), 1_000);
        assert_eq!(land_left(1_000, 7, 7, 900), 100);
        assert_eq!(land_left(1_000, 7, 7, 1_300), 0);
        assert_eq!(land_left(0, 7, 6, 0), 0);
    }

    /// `VICTORY_TEXTURE_SERIAL_WAIT=0`: every submission takes the global
    /// wait, as before the switch, whatever its pending textures are.
    #[test]
    fn the_switch_off_keeps_the_global_wait() {
        assert_eq!(plan(false, false, None), Wait::Global);
        assert_eq!(plan(false, false, Some(&[7, 9])), Wait::Global);
        assert_eq!(plan(false, true, None), Wait::Global);
        assert_eq!(plan(false, true, Some(&[])), Wait::Global);
        assert_eq!(plan(false, true, Some(&[7])), Wait::Global);
    }

    /// `VICTORY_TEXTURE_SERIAL_WAIT=1`: a submission whose pending textures
    /// are known waits for those, and one whose pending textures are not
    /// known takes the global wait as before.
    #[test]
    fn the_switch_on_waits_for_the_pending_textures() {
        assert_eq!(plan(true, false, Some(&[7, 9])), Wait::Serials);
        assert_eq!(plan(true, false, None), Wait::Global);
    }

    /// A batch whose lists were all left out runs nothing on the card, so no
    /// upload's copy has to land before its fence: with the switch on it
    /// waits for nothing, whatever its pending textures say.
    #[test]
    fn an_elided_batch_is_not_waited_for() {
        assert_eq!(plan(true, true, None), Wait::Skip);
        assert_eq!(plan(true, true, Some(&[])), Wait::Skip);
        assert_eq!(plan(true, true, Some(&[7])), Wait::Skip);
        // A submission that names no texture at all has nothing to wait for
        // either.
        assert_eq!(plan(true, false, Some(&[])), Wait::Skip);
    }

    /// What the narrowed wait may leave behind: the uploads its pending
    /// textures do not name, and their bytes.
    #[test]
    fn only_the_pending_textures_are_waited_for() {
        let way = [(11u64, 100u64), (12, 200), (13, 300), (14, 400)];
        assert_eq!(split_pending(way.iter().copied(), &[12, 13]), (2, 2, 500));
        assert_eq!(split_pending(way.iter().copied(), &[]), (0, 4, 1_000));
        assert_eq!(split_pending(way.iter().copied(), &[11, 12, 13, 14]), (4, 0, 0));
        assert_eq!(split_pending(way.iter().copied(), &[5, 11]), (1, 3, 900));
    }

    /// A wait that names nothing on its way returns at once (an empty pending
    /// set, or one whose textures have landed already).
    #[test]
    fn a_wait_that_names_nothing_returns_at_once() {
        let now = std::time::Instant::now();
        assert!(wait_for_serials(&[], now));
        assert!(wait_for_serials(&[u64::MAX], now));
        assert!(wait_for_sorted(&[], now));
        assert!(wait_for_sorted(&[u64::MAX], now));
    }

    /// The pending textures are noted and taken by the fence value they are
    /// noted for, once.
    #[test]
    fn pending_textures_are_taken_by_their_fence_value() {
        let value = u64::MAX / 3;
        assert_eq!(take_pending(value), None);
        note_pending(value, vec![3, 5]);
        note_pending(value + 1, vec![9]);
        assert_eq!(take_pending(value), Some(vec![3, 5]));
        assert_eq!(take_pending(value), None, "taken once");
        assert_eq!(take_pending(value + 1), Some(vec![9]));
        assert_eq!(take_pending(value + 2), None, "never noted");
    }

    /// The texels of a placed texture arrive by the copy queue, all levels of
    /// them, and what waits for them is called then; a second asking finds the
    /// first on its way, and a later one is the list's.
    #[test]
    fn a_placed_texture_is_filled_ahead_of_the_lists() {
        use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc};
        let Some(host) = crate::host::host() else { return };
        // 256x256 BC7, nine levels.
        let desc = [3u32, 0, 0, 0, 256, 0, 256, 0x9_0001, 98, 1, 0, 0x105, 0, 0];
        let whole = crate::resource::placed_bytes(&desc).unwrap() as usize;
        // SAFETY: memory of our own that stays.
        let at = unsafe { VirtualAlloc(std::ptr::null(), whole, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE) }.cast::<u8>();
        // SAFETY: as above.
        unsafe { (0..whole).for_each(|i| at.add(i).write((i * 13 + i / 509) as u8)) };
        let texture = crate::resource::texture_at(at as u64, &desc).unwrap();
        crate::resource::want_level(texture, 0);
        let copy = crate::resource::host_copy(texture).unwrap();
        if !crate::pool::fresh(&copy.texture) {
            return;
        }
        assert!(!there(texture));
        let Some(Taken::New(job)) = claim(texture, 0, u64::MAX) else { panic!("not taken") };
        let (told, heard) = std::sync::mpsc::channel();
        let also = told.clone();
        let Some(Taken::Known(same)) = claim(texture, 0, u64::MAX) else { panic!("not known") };
        assert!(Arc::ptr_eq(&job, &same));
        job.then(move || told.send(1).unwrap());
        same.then(move || also.send(2).unwrap());
        send(&job);
        let wait = std::time::Duration::from_secs(20);
        assert_eq!((heard.recv_timeout(wait), heard.recv_timeout(wait)), (Ok(1), Ok(2)));
        assert!(there(texture) && claim(texture, 0, u64::MAX).is_none());
        // Level 0 as the card has it, and as the layout says.
        let layout = crate::resource::texture_memory(texture)
            .and_then(|(_, d)| crate::resource::texture_layout(&d).map(|t| t.planes[0].layout.clone()))
            .unwrap();
        let (pitch, rows) = (1024usize, 64usize);
        let mut expected = vec![0u8; pitch * rows];
        // SAFETY: the memory above.
        let tiled = unsafe { std::slice::from_raw_parts(at, whole) };
        layout.detile(tiled, 0, 0, &mut expected, pitch, pitch * rows).unwrap();
        let back = host.read_back_buffer((pitch * rows) as u64).unwrap();
        let list = host.new_list().unwrap();
        list.close();
        list.reset();
        let footprint = D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
            Offset: 0,
            Footprint: D3D12_SUBRESOURCE_FOOTPRINT {
                Format: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT(98),
                Width: 256,
                Height: 256,
                Depth: 1,
                RowPitch: pitch as u32,
            },
        };
        let to = D3D12_TEXTURE_COPY_LOCATION {
            // SAFETY: a borrowed pointer the location never releases.
            pResource: unsafe { std::mem::transmute_copy(&back) },
            Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { PlacedFootprint: footprint },
        };
        let from = D3D12_TEXTURE_COPY_LOCATION {
            // SAFETY: as above.
            pResource: unsafe { std::mem::transmute_copy(&copy.texture) },
            Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: 0 },
        };
        // SAFETY: an open list, live resources; the mapping spans the buffer.
        unsafe {
            list.list.CopyTextureRegion(&to, 0, 0, 0, &from, None);
            list.close();
            host.execute(&[&list]);
            let mut data = std::ptr::null_mut();
            back.Map(0, None, Some(&mut data)).unwrap();
            let seen = std::slice::from_raw_parts(data.cast::<u8>(), pitch * rows);
            assert!(seen == expected.as_slice(), "level 0's blocks");
            back.Unmap(0, None);
        }
    }
}
