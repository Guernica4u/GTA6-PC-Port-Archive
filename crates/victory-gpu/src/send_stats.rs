//! `VICTORY_QUEUE_STATS`: where the lane's time in a submission goes
//! (`stats: send`), in milliseconds a frame. Each part is the lane's own
//! time in it, nested parts taken out: the parts add up to the lane's time
//! in its submissions (`worked_send_ms` of `stats: lane_stood`), and the
//! line says by how much they do not (`gap_ms`).
//!
//! Only the lane's submissions are counted (`Job::Run` and `Job::Joined`),
//! not a present's copy nor a submission waited for by another thread.

use std::cell::Cell;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use crate::clock::Instant;

/// A part of a submission's time on the lane.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Part {
    /// In the lane's job, outside the parts below.
    Other,
    Lock,
    /// Looking whether flights write what it reads (a wait for them is
    /// [`Part::LandOther`]), the heaps' records asked for.
    Flights,
    Sweep,
    /// Gathering what to ask the write watch, and the asking.
    Ask,
    /// The copies and textures brought up to date in front of the steps.
    Front,
    /// The lists' steps, outside the parts that follow.
    Steps,
    StepCopy,
    StepPlaced,
    StepRun,
    /// Fills of upload memory, wherever they are done.
    Fill,
    /// Textures brought up to date during or after the steps.
    Tex,
    /// Copies brought up to date during or after the steps.
    Flush,
    /// `PreludeUpload::finish_refresh` of the lists' uploads.
    Finish,
    /// The preludes recorded.
    Prelude,
    /// The last refreshes, outside fills, textures and copies.
    Last,
    Card,
    /// The wait for the heaps' records.
    Heaps,
    /// The slots that waited for a texture made, the records told.
    Waiting,
    /// `ExecuteCommandLists` and the signal behind them.
    Execute,
    /// What is in the air noted.
    Noting,
    /// The wait while 256 lists are in the air.
    LandMost,
    /// Other waits for flights to land.
    LandOther,
    /// Landed lists reset and given back.
    Reset,
}

const PARTS: usize = 24;

const NAMES: [&str; PARTS] = [
    "other",
    "lock",
    "flights",
    "sweep",
    "ask",
    "front",
    "steps",
    "step_copy",
    "step_placed",
    "step_run",
    "fill",
    "tex",
    "flush",
    "finish",
    "prelude",
    "last",
    "card",
    "heaps",
    "waiting",
    "execute",
    "noting",
    "land_most",
    "land_other",
    "reset",
];

static NANOS: [AtomicU64; PARTS] = [const { AtomicU64::new(0) }; PARTS];

/// Counts a frame, see [`Count`].
static COUNTS: [AtomicU64; COUNT_KINDS] = [const { AtomicU64::new(0) }; COUNT_KINDS];

#[derive(Clone, Copy)]
pub(crate) enum Count {
    /// The lane's submissions, and their nanoseconds whole.
    Submissions,
    WorkedNanos,
    Steps,
    Copies,
    Refreshes,
    Uploads,
    FirstUploads,
    /// Nanoseconds the lane waited for a texture's or the preludes' locks.
    LockWaitNanos,
    /// Nanoseconds of the refreshes in front, all threads: textures, copies.
    FrontTexNanos,
    FrontBufNanos,
    /// Bytes the refreshes at submission read: of staging buffers a texture
    /// pass made (picked by index), of others.
    TexStageBytes,
    TexOtherBytes,
}

const COUNT_KINDS: usize = 12;

/// From a texture pass's staging buffer made to its first refresh at a
/// submission, milliseconds: up to 2, 5, 10, 20, more.
static STAGE_TO_SEND: [AtomicU64; 5] = [const { AtomicU64::new(0) }; 5];

thread_local! {
    /// The part this thread's time goes to now, and since when; `None`: not
    /// a lane's submission.
    static AT: Cell<Option<(Part, Instant)>> = const { Cell::new(None) };
}

pub(crate) fn on() -> bool {
    crate::queuestats::level() != 0
}

fn add_nanos(part: Part, since: Instant, now: Instant) {
    NANOS[part as usize].fetch_add(now.duration_since(since).as_nanos() as u64, Relaxed);
}

/// A lane's submission begins on this thread; true if it is counted.
pub(crate) fn begin() -> bool {
    if !on() {
        return false;
    }
    AT.set(Some((Part::Other, Instant::now())));
    true
}

/// The lane's submission begun with [`begin`] is over.
pub(crate) fn end(began: Instant) {
    let now = Instant::now();
    if let Some((part, since)) = AT.take() {
        add_nanos(part, since, now);
    }
    add(Count::Submissions, 1);
    add(
        Count::WorkedNanos,
        now.duration_since(began).as_nanos() as u64,
    );
}

/// From now on this thread's time goes to `part`: the part before, if the
/// thread is counted.
pub(crate) fn switch(part: Part) -> Option<Part> {
    let (was, since) = AT.get()?;
    let now = Instant::now();
    add_nanos(was, since, now);
    AT.set(Some((part, now)));
    Some(was)
}

/// Whether this thread is in a counted submission.
pub(crate) fn counting() -> bool {
    AT.get().is_some()
}

/// Time goes to `part` until it is dropped, then back to the part before.
#[must_use]
pub(crate) struct In(Option<Part>);

pub(crate) fn enter(part: Part) -> In {
    In(switch(part))
}

impl Drop for In {
    fn drop(&mut self) {
        if let Some(was) = self.0 {
            switch(was);
        }
    }
}

pub(crate) fn add(count: Count, n: u64) {
    COUNTS[count as usize].fetch_add(n, Relaxed);
}

/// `lock()`, its wait counted when this thread is counted.
pub(crate) fn lock_wait<T>(lock: impl FnOnce() -> T) -> T {
    if !counting() {
        return lock();
    }
    let started = Instant::now();
    let held = lock();
    add(Count::LockWaitNanos, started.elapsed().as_nanos() as u64);
    held
}

/// A piece of the refreshes in front, on whatever thread: its time is
/// counted when it is dropped, if `timed`.
pub(crate) struct FrontItem(Option<(Instant, bool)>);

pub(crate) fn front_item(timed: bool, texture: bool) -> FrontItem {
    FrontItem(timed.then(|| (Instant::now(), texture)))
}

impl Drop for FrontItem {
    fn drop(&mut self) {
        if let Some((started, texture)) = self.0 {
            add(
                if texture {
                    Count::FrontTexNanos
                } else {
                    Count::FrontBufNanos
                },
                started.elapsed().as_nanos() as u64,
            );
        }
    }
}

fn span_of(ms: f64) -> usize {
    match ms {
        x if x < 2.0 => 0,
        x if x < 5.0 => 1,
        x if x < 10.0 => 2,
        x if x < 20.0 => 3,
        _ => 4,
    }
}

/// A texture pass's staging buffer made at `made` has its first refresh
/// at a submission now.
pub(crate) fn stage_to_send(made: Instant) {
    let ms = made.elapsed().as_secs_f64() * 1000.0;
    STAGE_TO_SEND[span_of(ms)].fetch_add(1, Relaxed);
}

/// What the line says of the parts against the lane's own measure.
#[derive(Debug, PartialEq)]
struct Check {
    parts: f64,
    gap: f64,
    valid: bool,
}

fn check(parts: &[f64], worked: f64) -> Check {
    let sum: f64 = parts.iter().sum();
    let gap = worked - sum;
    Check {
        parts: sum,
        gap,
        valid: gap.abs() <= 0.5,
    }
}

/// Once a second with `stats: lane_stood`, whose `worked_send_ms` is
/// `worked` (milliseconds a frame).
pub(crate) fn line(frames: f64, worked: f64) {
    if !on() || frames <= 0.0 {
        return;
    }
    let ms: Vec<f64> = NANOS
        .iter()
        .map(|n| n.swap(0, Relaxed) as f64 / 1e6 / frames)
        .collect();
    let c: Vec<f64> = COUNTS.iter().map(|n| n.swap(0, Relaxed) as f64).collect();
    let spans: Vec<String> = STAGE_TO_SEND
        .iter()
        .map(|n| n.swap(0, Relaxed).to_string())
        .collect();
    let checked = check(&ms, worked);
    let per = |count: Count| crate::two(c[count as usize] / frames);
    let nanos = |count: Count| crate::two(c[count as usize] / 1e6 / frames);
    let mb = |count: Count| crate::two(c[count as usize] / 1048576.0 / frames);
    let parts: Vec<String> = NAMES
        .iter()
        .zip(&ms)
        .map(|(name, ms)| format!("{name}_ms={}", crate::two(*ms)))
        .collect();
    tracing::info!(
        target: "stats",
        "send worked_send_ms={} parts_ms={} gap_ms={} valid={} own_ms={} {} submissions={} steps={} copies={} refreshes={} uploads={} first_uploads={} lock_wait_ms={} front_tex_cpu_ms={} front_buf_cpu_ms={} tex_stage_mb={} tex_other_mb={} stage_to_send={}",
        crate::two(worked),
        crate::two(checked.parts),
        crate::two(checked.gap),
        checked.valid,
        nanos(Count::WorkedNanos),
        parts.join(" "),
        per(Count::Submissions),
        per(Count::Steps),
        per(Count::Copies),
        per(Count::Refreshes),
        per(Count::Uploads),
        per(Count::FirstUploads),
        nanos(Count::LockWaitNanos),
        nanos(Count::FrontTexNanos),
        nanos(Count::FrontBufNanos),
        mb(Count::TexStageBytes),
        mb(Count::TexOtherBytes),
        spans.join("/"),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parts_against_the_lane_s_measure() {
        assert_eq!(
            check(&[1.0, 2.0, 0.25], 3.5),
            Check {
                parts: 3.25,
                gap: 0.25,
                valid: true
            }
        );
        assert!(!check(&[1.0], 2.0).valid);
        assert!(!check(&[3.0], 2.0).valid, "more than the lane's own time");
    }

    #[test]
    fn nested_parts_count_once_and_go_back() {
        let began = Instant::now();
        assert!(
            switch(Part::Steps).is_none(),
            "not counted outside a submission"
        );
        AT.set(Some((Part::Other, began)));
        let was = switch(Part::Steps);
        assert_eq!(was, Some(Part::Other));
        {
            let _fill = enter(Part::Fill);
            assert_eq!(AT.get().map(|a| a.0), Some(Part::Fill));
            {
                let _tex = enter(Part::Tex);
                assert_eq!(AT.get().map(|a| a.0), Some(Part::Tex));
            }
            assert_eq!(AT.get().map(|a| a.0), Some(Part::Fill));
        }
        assert_eq!(AT.get().map(|a| a.0), Some(Part::Steps));
        AT.set(None);
    }

    #[test]
    fn stage_spans() {
        assert_eq!(
            [0.5, 2.0, 4.9, 5.0, 12.0, 25.0].map(span_of),
            [0, 1, 1, 2, 3, 4]
        );
    }
}
