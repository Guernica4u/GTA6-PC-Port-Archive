//! How long host pipelines stay in memory for the draws that use them
//! (`VICTORY_PIPELINE_KEEP_N`), and what they cost while they do
//! (`VICTORY_PIPELINE_KEEP_LOG`).
//!
//! A host pipeline is made on first use and kept for the draws after it: the
//! driver's PSO and its root signature hold the compiled program, and a load
//! from the pipeline library is 0.3 to 1 ms where a compile is hundreds
//! ([`super::make`]). That is what lets the title's first world frame run. It
//! is also how a long run keeps tens of thousands of them: the title creates
//! some 85,000 pipelines and draws with the ones the place needs, and every
//! place it has left keeps its own in memory to the end. LARP's
//! `pipeline/created` policy is the reference for the bookkeeping that makes
//! them findable across runs; larp-amd #101 argues the other side, for
//! keeping them resident.
//!
//! `VICTORY_PIPELINE_KEEP_N=<frames>` (0 or unset: keep everything, as
//! before) lets a pipeline no draw has asked for in that many frames go from
//! memory: the `Pending` forgets the host pipeline its first use filled in,
//! and the next draw makes it again through exactly that first-use path, which
//! loads it from the pipeline library instead of compiling it. A frame drops
//! at most [`DROPS_PER_FRAME`], so a frame that first finds a whole world aged
//! out never takes the hitches of freeing thousands of PSOs at once; the scan
//! walks a window of the drawn pipelines each frame for the same reason.
//!
//! `VICTORY_PIPELINE_KEEP_LOG=1` logs, once a second, how many host pipelines
//! are in memory, what they and the library's file cost, how many have not
//! been drawn in 60, 300 or 900 frames, and how many were loaded from the
//! library that second. The counters are the ones already kept: the library's
//! own counts of what came from it ([`super::library`]), and the sweep's count
//! of what it dropped. Nothing walks a pipeline but this scan, and with both
//! switches unset a draw pays nothing for it beyond the slot's read lock.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};

use super::host::HostPipeline;
use super::make::Pending;

/// The most host pipelines one frame may drop: freeing a PSO is a driver
/// call of tens of microseconds, and a world that ages out at once can leave
/// thousands. Sixteen is well under a millisecond and still clears ten
/// thousand in ten seconds.
const DROPS_PER_FRAME: usize = 16;

/// The most drawn pipelines the per-frame scan walks: a window, so one frame
/// never walks the whole run's worth. At 2,048 a frame the 85,000 a long run
/// keeps are looked at about every 40 frames.
const SCAN_PER_FRAME: usize = 2048;

/// `VICTORY_PIPELINE_KEEP_N`: frames a host pipeline may go without a draw
/// before it is dropped from memory (0 or unset: kept, as before).
fn keep_n() -> u64 {
    static N: OnceLock<u64> = OnceLock::new();
    *N.get_or_init(|| {
        let raw = std::env::var("VICTORY_PIPELINE_KEEP_N").ok();
        let frames = parse_keep_n(raw.as_deref());
        if frames > 0 {
            tracing::info!(
                frames,
                "pipelines: a host pipeline not drawn in this many frames leaves memory, and the next draw loads it from the pipeline library (VICTORY_PIPELINE_KEEP_N)"
            );
        } else if raw.as_deref().is_some_and(|v| !matches!(v.trim(), "" | "0")) {
            tracing::warn!(
                value = ?raw,
                "VICTORY_PIPELINE_KEEP_N: expected a count of frames; every host pipeline is kept"
            );
        }
        frames
    })
}

/// A frame count, or 0 for none (`0`, unset, empty or not a number).
fn parse_keep_n(raw: Option<&str>) -> u64 {
    raw.and_then(|v| v.trim().parse().ok()).unwrap_or(0)
}

/// Whether the per-second line is asked for (`VICTORY_PIPELINE_KEEP_LOG=1`).
fn log_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var("VICTORY_PIPELINE_KEEP_LOG").is_ok_and(|v| v.trim() == "1"))
}

/// Whether a draw has to be noted (its frame, its submission) and the
/// pipelines a draw asked for swept: either switch turns that on. Off, a
/// draw pays one relaxed load and nothing else.
pub(crate) fn counting() -> bool {
    keep_n() > 0 || log_on()
}

/// Host pipelines a draw or dispatch has asked for, weakly: the scan walks
/// them, and a pipeline the title has released drops out of it at the next
/// full turn. Registered once per pipeline ([`note`]).
static LIVE: Mutex<Vec<Weak<Pending>>> = Mutex::new(Vec::new());

/// A draw or dispatch is about to ask for `p`: put it in the sweep's list.
pub(crate) fn note(p: &Arc<Pending>) {
    if !counting() {
        return;
    }
    if p.listed.load(Ordering::Relaxed) || p.listed.swap(true, Ordering::Relaxed) {
        return;
    }
    LIVE.lock().unwrap_or_else(|e| e.into_inner()).push(Arc::downgrade(p));
}

/// Whether a resident host pipeline may be dropped at `frame`: `n` frames
/// since a draw last asked for it (`last_draw`), no make of it in flight, and
/// no submission that recorded it still in the air (`drawn_in` is the
/// submission that recording was to become; `finished` the newest all
/// before which have finished).
pub(super) fn may_evict(n: u64, frame: u64, last_draw: u64, in_flight: bool, drawn_in: u64, finished: u64) -> bool {
    if n == 0 || in_flight || drawn_in > finished || last_draw == u64::MAX {
        return false;
    }
    frame.saturating_sub(last_draw) >= n
}

/// How many host pipelines a frame may still drop.
struct Drops {
    frame: u64,
    done: usize,
}

impl Drops {
    const fn new() -> Drops {
        Drops { frame: 0, done: 0 }
    }

    /// What is left of `frame`'s budget (a newer frame starts a fresh one; a
    /// stale one does not reset the newer frame's).
    fn left(&mut self, frame: u64) -> usize {
        if frame > self.frame {
            self.frame = frame;
            self.done = 0;
        }
        DROPS_PER_FRAME.saturating_sub(self.done)
    }

    /// One drop of `frame`'s budget.
    fn take(&mut self, frame: u64) {
        debug_assert!(self.left(frame) > 0);
        self.done += 1;
    }
}

struct Sweep {
    drops: Drops,
    /// The next entry of [`LIVE`] the per-frame scan walks from.
    cursor: usize,
    dropped: u64,
}

static SWEEP: Mutex<Sweep> = Mutex::new(Sweep {
    drops: Drops::new(),
    cursor: 0,
    dropped: 0,
});

/// Host pipelines dropped from memory since the start.
static DROPPED: AtomicU64 = AtomicU64::new(0);

/// Drops up to a frame's worth of host pipelines no draw has asked for in
/// `n` frames; how many it dropped. A pipeline is evicted through
/// [`super::make::evict`], which leaves it exactly as its first use left it:
/// not made, and queued again by the next draw.
fn step(n: u64, frame: u64) -> usize {
    if n == 0 {
        return 0;
    }
    let mut sweep = SWEEP.lock().unwrap_or_else(|e| e.into_inner());
    if sweep.drops.left(frame) == 0 {
        return 0;
    }
    // A window of the pipelines draws have asked for, upgraded under the
    // registry's lock and evicted once it is let go (a draw registering one
    // takes the compiler queue's lock first, and eviction takes it after).
    let batch: Vec<Arc<Pending>> = {
        let mut live = LIVE.lock().unwrap_or_else(|e| e.into_inner());
        if sweep.cursor >= live.len() {
            sweep.cursor = 0;
        }
        let end = (sweep.cursor + SCAN_PER_FRAME).min(live.len());
        let mut batch = Vec::with_capacity(end - sweep.cursor);
        for weak in &live[sweep.cursor..end] {
            if let Some(p) = weak.upgrade() {
                batch.push(p);
            }
        }
        if end == live.len() {
            // A whole turn: pipelines the title has released drop out.
            sweep.cursor = 0;
            live.retain(|weak| weak.strong_count() > 0);
        } else {
            sweep.cursor = end;
        }
        batch
    };
    let mut taken = Vec::new();
    for p in batch {
        if sweep.drops.left(frame) == 0 {
            break;
        }
        if let Some(host) = super::make::evict(&p, frame, n) {
            sweep.drops.take(frame);
            sweep.dropped += 1;
            DROPPED.fetch_add(1, Ordering::Relaxed);
            taken.push(host);
        }
    }
    let dropped = taken.len();
    // The PSOs are freed outside every lock (a driver free is not cheap).
    drop(taken);
    drop(sweep);
    dropped
}

/// What the host pipelines in memory come to at `frame`.
#[derive(Default)]
struct Tally {
    alive: u64,
    /// The Rust side of each host pipeline: the structure, its stages and
    /// its inputs. The driver's own bytes are the library's file, counted
    /// apart ([`super::library::BLOB`]).
    host: u64,
    /// Pipelines not drawn in 60, 300 or 900 frames.
    idle: [u64; 3],
}

fn tally(entries: impl Iterator<Item = (u64, u64)>, frame: u64) -> Tally {
    const IDLE: [u64; 3] = [60, 300, 900];
    let mut tally = Tally::default();
    for (last_draw, bytes) in entries {
        tally.alive += 1;
        tally.host += bytes;
        // (Never: a resident pipeline always has the frame it was kept as
        // its age's start, but a hand-made one need not.)
        let last = if last_draw == u64::MAX { 0 } else { last_draw };
        let age = frame.saturating_sub(last);
        for (i, &limit) in IDLE.iter().enumerate() {
            if age >= limit {
                tally.idle[i] += 1;
            }
        }
    }
    tally
}

/// The bytes of one host pipeline's own structures (not the driver's PSO).
fn host_bytes(host: &HostPipeline) -> u64 {
    (std::mem::size_of::<HostPipeline>()
        + host.stages.capacity() * std::mem::size_of::<super::host::Stage>()
        + host.inputs.capacity() * std::mem::size_of::<super::host::Input>()
        + host.name.capacity()
        + host.state.capacity()) as u64
}

/// Samples every host pipeline in memory (once a second, for the line).
fn sample(frame: u64) -> Tally {
    let pendings: Vec<Arc<Pending>> = {
        let mut live = LIVE.lock().unwrap_or_else(|e| e.into_inner());
        let pendings: Vec<Arc<Pending>> = live.iter().filter_map(Weak::upgrade).collect();
        // (With only the line on, nothing else prunes the pipelines the title
        // has released from the sweep's list.)
        live.retain(|weak| weak.strong_count() > 0);
        pendings
    };
    let entries = pendings.iter().filter_map(|p| {
        let host = p.resident()?;
        Some((p.last_draw.load(Ordering::Relaxed), host_bytes(&host)))
    });
    tally(entries, frame)
}

struct Line {
    at: u64,
    from_library: u64,
    dropped: u64,
}

static LINE: Mutex<Line> = Mutex::new(Line {
    at: 0,
    from_library: 0,
    dropped: 0,
});

/// The per-second line: what the host pipelines in memory cost, and how many
/// have gone long without a draw. One line a second while either switch is
/// on.
fn line(n: u64, frame: u64) {
    let now = crate::host::now_ms();
    let mut line = LINE.lock().unwrap_or_else(|e| e.into_inner());
    if line.at != 0 && now < line.at.saturating_add(1000) {
        return;
    }
    line.at = now;
    // Host pipelines loaded from our library this second: the library's own
    // count of every load (which a first use and a reload after eviction
    // both are), not a second count of them here.
    let from_library = super::library::PATHS[super::library::FROM_LIBRARY][0].load(Ordering::Relaxed)
        + super::library::PATHS[super::library::LIBRARY_COMPILED][0].load(Ordering::Relaxed);
    let reloaded = from_library.saturating_sub(line.from_library);
    line.from_library = from_library;
    let dropped = DROPPED.load(Ordering::Relaxed);
    let dropped_now = dropped.saturating_sub(line.dropped);
    line.dropped = dropped;
    let tally = sample(frame);
    let library = super::library::BLOB.load(Ordering::Relaxed);
    tracing::info!(
        keep_n = n,
        alive = tally.alive,
        bytes = tally.host + library,
        library_bytes = library,
        host_bytes = tally.host,
        not_drawn_60 = tally.idle[0],
        not_drawn_300 = tally.idle[1],
        not_drawn_900 = tally.idle[2],
        reloaded,
        dropped_now,
        dropped,
        "host pipelines in memory: their bytes (the library's file and their own structures), those not drawn for 60, 300 and 900 frames, and those loaded from the library this second (VICTORY_PIPELINE_KEEP_LOG; VICTORY_PIPELINE_KEEP_N drops those not drawn in that many)"
    );
}

/// Once a submission, before the host's sweep: drops a frame's worth of the
/// host pipelines no draw has asked for in `VICTORY_PIPELINE_KEEP_N` frames,
/// and once a second logs what the pipelines in memory cost
/// (`VICTORY_PIPELINE_KEEP_LOG`). Both off: nothing.
pub(crate) fn tick() {
    let n = keep_n();
    if n == 0 && !log_on() {
        return;
    }
    let frame = crate::frame::current();
    if n > 0 {
        step(n, frame);
    }
    line(n, frame);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `VICTORY_PIPELINE_KEEP_N`: a count of frames, and 0 (keep everything)
    /// for unset, empty, zero or anything that is not a number.
    #[test]
    fn the_switch_takes_frames_and_zero_turns_it_off() {
        assert_eq!(parse_keep_n(None), 0);
        assert_eq!(parse_keep_n(Some("0")), 0);
        assert_eq!(parse_keep_n(Some("")), 0);
        assert_eq!(parse_keep_n(Some(" 0 ")), 0);
        assert_eq!(parse_keep_n(Some("-5")), 0);
        assert_eq!(parse_keep_n(Some("every")), 0);
        assert_eq!(parse_keep_n(Some("300")), 300);
        assert_eq!(parse_keep_n(Some(" 60 ")), 60);
    }

    /// The decision: age by the last draw, and neither a make in flight nor
    /// a submission that recorded the draw.
    #[test]
    fn a_pipeline_goes_after_n_frames_without_a_draw_but_not_while_in_flight() {
        // Drawn this frame: kept.
        assert!(!may_evict(300, 1_000, 1_000, false, 0, 0));
        // 299 frames: kept; 300: dropped.
        assert!(!may_evict(300, 1_000, 701, false, 0, 0));
        assert!(may_evict(300, 1_000, 700, false, 0, 0));
        assert!(may_evict(1, 1_000, 999, false, 0, 0));
        // A never-drawn pipeline is not dropped on a decision alone.
        assert!(!may_evict(300, 1_000, u64::MAX, false, 0, 0));
        // 0 keeps everything, however old.
        assert!(!may_evict(0, 10_000, 0, false, 0, 0));
        // A make of it (or of its reload) in flight: not dropped.
        assert!(!may_evict(300, 1_000, 0, true, 0, 0));
        // A submission that recorded its last draw is in the air: not yet.
        assert!(!may_evict(300, 1_000, 0, false, 7, 6));
        // It has finished: dropped.
        assert!(may_evict(300, 1_000, 0, false, 7, 7));
        assert!(!may_evict(300, 1_000, 0, false, u64::MAX, 7));
    }

    /// A frame drops at most [`DROPS_PER_FRAME`], and the next frame starts
    /// with the whole budget again.
    #[test]
    fn a_frame_drops_at_most_sixteen_and_the_next_starts_afresh() {
        let mut drops = Drops::new();
        assert_eq!(drops.left(10), DROPS_PER_FRAME);
        for _ in 0..DROPS_PER_FRAME {
            drops.take(10);
        }
        assert_eq!(drops.left(10), 0);
        assert_eq!(drops.left(11), DROPS_PER_FRAME);
        drops.take(11);
        assert_eq!(drops.left(11), DROPS_PER_FRAME - 1);
        // A stale frame does not reset the newer frame's budget.
        assert_eq!(drops.left(10), DROPS_PER_FRAME - 1);
    }

    /// The line's counts: every resident pipeline is alive and is its
    /// structure's bytes; the idle buckets are 60, 300 and 900 frames since
    /// the last draw.
    #[test]
    fn the_tally_counts_the_frames_since_a_draw() {
        let frame = 1_000;
        let ages = [
            (frame, 100),     // drawn this frame
            (frame - 59, 100),
            (frame - 60, 100),  // 60 frames: the first bucket
            (frame - 299, 100),
            (frame - 300, 100), // 300: the second too
            (frame - 900, 100), // 900: all three
            (0, 100),           // since the start
            (u64::MAX, 100),    // (no age recorded)
        ];
        let t = tally(ages.into_iter(), frame);
        assert_eq!(t.alive, 8);
        assert_eq!(t.host, 800);
        assert_eq!(t.idle, [6, 4, 3]);
    }

    /// Off, the sweep drops nothing and leaves DROPPED alone (as before:
    /// keep everything).
    #[test]
    fn nothing_is_dropped_while_the_switch_is_off() {
        let before = DROPPED.load(Ordering::Relaxed);
        assert_eq!(step(0, 1_000), 0);
        assert_eq!(DROPPED.load(Ordering::Relaxed), before);
    }
}
