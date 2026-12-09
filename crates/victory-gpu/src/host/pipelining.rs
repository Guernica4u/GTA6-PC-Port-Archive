//! Bounded multi-frame pipelining (`VICTORY_FRAME_PIPELINE=1`; off by default).
//!
//! # What is left to pipeline
//!
//! The title's frame is already sent to the card without a wait for each
//! submission ([`super::late`], the "flights" of the line) and, at
//! [`super::late_free_present`], the present is sent ahead too: the title
//! records and submits frame N+1 while the card still runs frame N. What is
//! *not* bounded is how far ahead it can get: the flights are capped by
//! their host lists ([`super::late_most`], 512 by default), which is several
//! frames, and every settle point ([`super::Host::settle`] from
//! `late_blocked`, a stale range, the sweep, a value wait) waits for the
//! card to run *everything* in the air, at whatever moment mid-frame the
//! title's own work reaches it. The title thread's waits are thus real but
//! unevenly placed, and how many frames may be in flight depends on list
//! counts rather than frames.
//!
//! This module adds the missing policy layer: a small state machine of
//! frame slots (`depth` in flight at most, 2 by default) with the host
//! fence values of each frame. At the first submission of a frame it
//! decides whether the frame may start while earlier frames are still
//! pending ([`Begin::Opened`]) or the card must be waited for first
//! ([`Begin::Backpressure`] — exactly today's wait, a settle of the whole
//! line). In-order completion per queue and per list is not changed: the
//! machine never reorders anything, it only decides when the submitting
//! thread waits.
//!
//! # What it does not do
//!
//! It does not create the asynchronous machinery: [`super::late`] must be
//! on and the present sent ahead ([`super::late_free_present`]), else the
//! switch does nothing (and says so once). It does not replace the hazard
//! checks that already exist (`FlightTouch`/`super::Host::order` for
//! cross-queue overlap, `late_blocked`/`stale_under_flights` for title
//! memory read under a flight's writes): a frame's aggregate touch summary
//! is kept so that a submission whose descriptors or buffers a pending
//! frame's work may still read is serialized ([`Hazard`], the conservative
//! fallback), and everything the machine cannot prove about a frame keeps
//! it from overlapping that frame.
//!
//! # Limits
//!
//! * Latency can grow by one frame (up to `depth` frames of GPU work may be
//!   ahead of the picture shown); it must be measured, not assumed better.
//! * On a GPU-bound frame the title thread now waits at the frame boundary
//!   (a settle of the line, today's wait) instead of at a list-count cap.
//! * With the dual compute queue on (`VICTORY_ASYNC_COMPUTE_QUEUE=1`) a
//!   frame whose aggregate touch summary shows uploads, cross-queue syncs or
//!   writes cannot be proven disjoint from the next frame's unknown work and
//!   the frame boundary serializes (the conservative fallback). The default
//!   single-host-queue arrangement is FIFO on the card, so the overlap is
//!   provable and the pipeline stays open.
//! * A title that presents a frame number that does not move forward, or a
//!   swap chain resize, or a removed device, disarms the machine: all
//!   decisions then fall back to the ordering before this switch.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::time::Duration;

use super::FlightTouch;

/// Frames in flight a switch value of `1` asks for (2 is what the runs this
/// slice was written for call for: frame N+1 submitted while N presents, no
/// further).
const DEFAULT_DEPTH: usize = 2;

/// Most frames in flight any switch value may ask for. More than this is
/// not "pipelining" any more, it is a queue.
const MOST_DEPTH: usize = 4;

/// Slots kept beyond the depth: a frame whose GPU work is done but whose
/// present has not been marked yet (the title may present later than it
/// submits) is not in flight any more, and does not hold up the next frame,
/// but its slot is kept until its present comes or it is reaped.
const SPARE_SLOTS: usize = 2;

/// What the pipeline knows about a frame's GPU work, for one host queue:
/// the fence value signalled behind the frame's last submission on it.
const GRAPHICS: usize = crate::queues::GRAPHICS;
const COMPUTE: usize = crate::queues::COMPUTE;

/// The decision at the first submission of a frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Begin {
    /// The frame's slot is new: the frame starts while the frames before it
    /// may still be on the card.
    Opened,
    /// A later submission of the frame the machine is already on (or of an
    /// older frame, from a thread that is behind): the lists keep their
    /// order on the card.
    Open,
    /// A frame is already in flight (or an older one's work cannot be
    /// proven disjoint): the card is waited for first, exactly as before
    /// this switch. The string is the reason (for the debug log).
    Backpressure(&'static str),
    /// Nothing is decided: the pipeline is off or disarmed.
    Pass,
}

/// What a present did to the machine.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Present {
    /// The frame was noted; the pipeline goes on.
    Shown,
    /// The title presented a frame not newer than one already shown: the
    /// machine disarms (the copy of a frame is chosen by the existing
    /// `FINISHED` guard, but the policy cannot be kept on an order it does
    /// not understand), and the present goes on as before this switch.
    Stale,
    /// The pipeline is off or disarmed.
    Pass,
}

/// A frame's aggregate touch summary against another frame's, strongest
/// first. The table is what the conservative fallback of the live gate is
/// derived from (see [`Pipeline::overlap_blocked`]); a [`Hazard`] other
/// than `Disjoint` means the frames cannot be proven safe to overlap.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Hazard {
    /// Both frames only read the same textures and buffers, or name
    /// different ones.
    Disjoint,
    /// A write of one frame overlaps a read of the other.
    ReadWrite,
    /// A write of each overlaps the other's write.
    WriteWrite,
    /// A texture both frames name is written by at least one of them
    /// (render target, unordered access, depth write, copy destination or
    /// state transition).
    TextureState,
    /// One of the frames uploaded CPU->GPU bytes (upload memory, a texture's
    /// memory): the upload's staging memory is not known here to outlive the
    /// other frame's use of what is reading it.
    Uploads,
    /// One of the frames contained a cross-queue GPU wait or borrow between
    /// the two host queues: its ordering is the queue's own, and an overlap
    /// cannot be proven from the touch summary alone.
    CrossQueueSync,
    /// No touch summary was kept for the older frame, so nothing can be
    /// proven (the conservative answer); also for a frame in flight whose
    /// writes cannot be proven disjoint from the next frame's unknown work.
    Unprovable,
}

impl Hazard {
    /// Whether the pair can share the card without an ordering wait we would
    /// have to insert ourselves.
    pub(super) const fn provable(self) -> bool {
        matches!(self, Self::Disjoint)
    }

    /// A short reason for the stats/debug lines.
    const fn reason(self) -> &'static str {
        match self {
            Self::Disjoint => "disjoint work",
            Self::ReadWrite => "a write of one frame and a read of the other",
            Self::WriteWrite => "a write of each frame",
            Self::TextureState => "a texture both frames write or transition",
            Self::Uploads => "uploads without a proven lifetime",
            Self::CrossQueueSync => "cross-queue syncs of a frame still in flight",
            Self::Unprovable => "writes with no older frame's summary to compare",
        }
    }
}

/// The hazard classification table for two frames' touch summaries. The
/// strongest hazard wins: a cross-queue sync is not made provable by
/// disjoint ranges, and an upload is not made provable by read-only
/// textures.
pub(super) fn classify(prior: &FlightTouch, next: &FlightTouch) -> Hazard {
    if prior.has_sync || next.has_sync {
        return Hazard::CrossQueueSync;
    }
    if prior.has_uploads || next.has_uploads {
        return Hazard::Uploads;
    }
    if FlightTouch::textures_conflict(&prior.textures, &next.textures) {
        return Hazard::TextureState;
    }
    if FlightTouch::ranges_overlap(&prior.writes, &next.writes) {
        return Hazard::WriteWrite;
    }
    if FlightTouch::ranges_overlap(&prior.writes, &next.reads)
        || FlightTouch::ranges_overlap(&prior.reads, &next.writes)
    {
        return Hazard::ReadWrite;
    }
    Hazard::Disjoint
}

/// One frame slot: the frame it is, the last fence value signalled behind
/// its submissions on each host queue, what its work touches (when the dual
/// queue keeps summaries at all), whether the card has run it and whether
/// its present was issued.
struct Slot {
    frame: u64,
    fences: [u64; 2],
    /// A settle waited for everything in the air since this slot's last
    /// send: its work is done on the card whatever the fence values say.
    settled: bool,
    /// The present of the frame was issued (its copy is on the queue).
    presented: bool,
    /// The frame's aggregate touch summary, when the dual queue keeps one.
    touch: Option<FlightTouch>,
}

impl Slot {
    fn new(frame: u64) -> Self {
        Self {
            frame,
            fences: [0; 2],
            settled: false,
            presented: false,
            touch: None,
        }
    }

    /// Whether the card has run the frame's work: either a settle has waited
    /// for it, or both host queues' fences behind it have been reached.
    fn done(&self, completed: [u64; 2]) -> bool {
        self.settled
            || (self.fences[GRAPHICS] <= completed[GRAPHICS]
                && self.fences[COMPUTE] <= completed[COMPUTE])
    }

    fn note_sent(&mut self, queue: usize, fence: u64) {
        self.fences[queue] = self.fences[queue].max(fence);
        self.settled = false;
    }

    fn note_touch(&mut self, touch: &FlightTouch) {
        match &mut self.touch {
            None => self.touch = Some(touch.clone()),
            Some(all) => {
                all.textures.extend_from_slice(&touch.textures);
                all.reads.extend_from_slice(&touch.reads);
                all.writes.extend_from_slice(&touch.writes);
                all.has_uploads |= touch.has_uploads;
                all.has_sync |= touch.has_sync;
            }
        }
    }
}

/// The bounded pipelining state machine. Pure: no environment, no globals,
/// no GPU. Every decision is the state's alone, so the tests can drive it
/// through every corner (accept, wait, backpressure, teardown) without a
/// card or a title.
pub(super) struct Pipeline {
    /// `false`: today's ordering, every decision passes through.
    enabled: bool,
    /// Why the machine stopped deciding (`None`: deciding or off).
    disarmed: Option<&'static str>,
    /// Most frames in flight.
    depth: usize,
    slots: VecDeque<Slot>,
    /// The newest frame whose present was issued (`None`: none yet).
    last_presented: Option<u64>,
    /// Since the last [`Pipeline::line_snapshot`]: frames opened, frames
    /// retired, backpressure waits, submissions of a frame older than the
    /// newest one (another thread still on the previous frame), presents
    /// skipped over (a frame number not seen), and slots reaped because their
    /// present never came.
    opened: u64,
    retired: u64,
    backpressure: u64,
    older: u64,
    skipped: u64,
    reaped: u64,
    /// The most slots in flight seen since the last snapshot.
    high: usize,
    /// Whether the environment was looked at once (the machine starts off).
    resolved: bool,
}

impl Pipeline {
    /// The pipeline off: every decision passes through (the default).
    pub(super) const fn off() -> Self {
        Self {
            enabled: false,
            disarmed: None,
            depth: DEFAULT_DEPTH,
            slots: VecDeque::new(),
            last_presented: None,
            opened: 0,
            retired: 0,
            backpressure: 0,
            older: 0,
            skipped: 0,
            reaped: 0,
            high: 0,
            resolved: true,
        }
    }

    /// An armed pipeline of `depth` slots.
    pub(super) fn armed(depth: usize) -> Self {
        Self {
            enabled: true,
            depth: depth.clamp(1, MOST_DEPTH),
            ..Self::off()
        }
    }

    /// The machine the environment asks for (an unresolved one until
    /// [`Pipeline::resolve`] is called: off, so nothing happens even if a
    /// caller forgets it).
    pub(super) const fn unresolved() -> Self {
        Self {
            enabled: false,
            disarmed: None,
            depth: DEFAULT_DEPTH,
            slots: VecDeque::new(),
            last_presented: None,
            opened: 0,
            retired: 0,
            backpressure: 0,
            older: 0,
            skipped: 0,
            reaped: 0,
            high: 0,
            resolved: false,
        }
    }

    /// Resolves an unresolved machine from `depth` (`None`: off).
    fn resolve(&mut self, depth: Option<usize>) {
        if self.resolved {
            return;
        }
        self.resolved = true;
        if let Some(depth) = depth {
            *self = Self::armed(depth);
        }
    }

    /// Whether the pipeline is deciding (armed and not disarmed).
    pub(super) const fn on(&self) -> bool {
        self.enabled && self.disarmed.is_none()
    }

    /// Stops deciding for good, clearing the slots: every decision from here
    /// on is today's ordering. Returns whether this was the first disarm (so
    /// the caller logs once).
    pub(super) fn disarm(&mut self, why: &'static str) -> bool {
        if self.disarmed.is_some() || !self.enabled {
            return false;
        }
        self.disarmed = Some(why);
        drop(std::mem::take(&mut self.slots));
        true
    }

    /// The first submission of `frame` (or one of its later submissions):
    /// whether it may start while earlier frames are pending.
    pub(super) fn begin(&mut self, frame: u64, completed: [u64; 2]) -> Begin {
        if !self.on() {
            return Begin::Pass;
        }
        self.retire(completed);
        match self.slots.back().map(|b| b.frame) {
            // A later submission of the frame the machine is on, or a
            // submission from another thread still on an older frame (the
            // lists keep their order on the card: no slot is opened).
            Some(last) if frame <= last => {
                if frame < last {
                    self.older += 1;
                }
                Begin::Open
            }
            _ => {
                if let Some(why) = self.overlap_blocked(completed) {
                    self.backpressure += 1;
                    return Begin::Backpressure(why);
                }
                self.open(frame);
                Begin::Opened
            }
        }
    }

    /// Opens `frame`'s slot after the card was waited for, without deciding
    /// again: the settle has drained the line, so the frame starts with
    /// nothing of ours in the air. Never backpressures (a frame boundary
    /// after a settle cannot be met again by the same frame).
    pub(super) fn begin_after_settle(&mut self, frame: u64, completed: [u64; 2]) -> Begin {
        if !self.on() {
            return Begin::Pass;
        }
        self.settle_all();
        self.retire(completed);
        match self.slots.back().map(|b| b.frame) {
            Some(last) if frame <= last => Begin::Open,
            _ => {
                self.open(frame);
                Begin::Opened
            }
        }
    }

    /// A submission of `frame` went to `queue` behind fence value `fence`.
    pub(super) fn sent(
        &mut self,
        frame: u64,
        queue: usize,
        fence: u64,
        touch: Option<&FlightTouch>,
    ) {
        if !self.on() {
            return;
        }
        let Some(slot) = self.slots.iter_mut().find(|s| s.frame == frame) else {
            return;
        };
        slot.note_sent(queue, fence);
        if let Some(touch) = touch {
            slot.note_touch(touch);
            // The summary was extended or started: keep it in the form the
            // classifier reads (sorted, joined).
            if let Some(all) = slot.touch.as_mut() {
                all.finalize();
            }
        }
    }

    /// The card was waited for: everything that was in the air has run.
    pub(super) fn settle_all(&mut self) {
        if !self.on() {
            return;
        }
        for slot in &mut self.slots {
            slot.settled = true;
        }
    }

    /// The present of `frame` was issued.
    pub(super) fn presented(&mut self, frame: u64) -> Present {
        if !self.on() {
            return Present::Pass;
        }
        if let Some(last) = self.last_presented
            && frame <= last
        {
            self.disarm("a present of a frame not newer than the one before it");
            return Present::Stale;
        }
        self.last_presented = Some(frame);
        if let Some(slot) = self.slots.iter_mut().find(|s| s.frame == frame) {
            slot.presented = true;
            // A frame number the machine never saw the submissions of: it
            // adds to the skipped count of the next frame it does see.
        } else if let Some(last) = self.slots.back().map(|b| b.frame)
            && frame > last
            && frame > last + 1
        {
            self.skipped += frame - last - 1;
        }
        self.retire([u64::MAX; 2]);
        Present::Shown
    }

    /// The swap chain's buffers were made again: the slots name fences of an
    /// ordering that is over. Stays armed.
    pub(super) fn resized(&mut self) {
        self.slots.clear();
    }

    /// The hazard of `next` (the current submission's touch summary) against
    /// the frames still in flight before it. `frame`: the submitting frame.
    pub(super) fn hazard(&mut self, frame: u64, next: &FlightTouch) -> Option<Hazard> {
        if !self.on() {
            return None;
        }
        let mut worst: Option<Hazard> = None;
        for slot in &self.slots {
            if slot.frame >= frame {
                continue;
            }
            let h = match &slot.touch {
                None => Hazard::Disjoint,
                Some(prior) => classify(prior, next),
            };
            if !h.provable() && worst.is_none_or(|w| rank(h) > rank(w)) {
                worst = Some(h);
            }
        }
        worst
    }

    /// Whether the next frame's work can be taken while the frames in the
    /// line are still in flight; `Some(reason)` when it cannot be proven.
    fn overlap_blocked(&self, completed: [u64; 2]) -> Option<&'static str> {
        let in_flight = self.slots.iter().filter(|s| !s.done(completed)).count();
        if in_flight >= self.depth {
            return Some("the frames in flight are at the depth");
        }
        // A frame's aggregate summary cannot be proven disjoint from a frame
        // whose summaries are not kept: the conservative answer.
        for slot in self.slots.iter().filter(|s| !s.done(completed)) {
            if let Some(touch) = &slot.touch
                && let Some(h) = unknown_frame_hazard(touch)
            {
                return Some(h.reason());
            }
        }
        None
    }

    /// Retires the front frames whose card work is done and present issued,
    /// in the order they were opened (a later frame never retires first).
    fn retire(&mut self, completed: [u64; 2]) {
        while let Some(front) = self.slots.front() {
            if !(front.done(completed) && front.presented) {
                break;
            }
            self.slots.pop_front();
            self.retired += 1;
        }
        // Frames whose present never came (a title that stopped presenting,
        // or presented a frame the machine never saw): keep the deque
        // bounded, drop the oldest with a count.
        while self.slots.len() > self.depth + SPARE_SLOTS {
            self.slots.pop_front();
            self.reaped += 1;
        }
    }

    fn open(&mut self, frame: u64) {
        self.slots.push_back(Slot::new(frame));
        self.opened += 1;
        // Frames whose present never came (a title that stopped presenting, or
        // presented a frame the machine never saw): keep the deque bounded.
        while self.slots.len() > self.depth + SPARE_SLOTS {
            self.slots.pop_front();
            self.reaped += 1;
        }
        let in_flight = self.slots.iter().filter(|s| !s.presented).count();
        self.high = self.high.max(in_flight);
    }

    /// The machine's counters, for the stats line; resets the since-last-line
    /// ones.
    pub(super) fn line_snapshot(&mut self, frames: f64) -> LineSnapshot {
        LineSnapshot {
            depth: self.depth,
            in_flight: self.slots.iter().filter(|s| !s.presented).count(),
            slots: self.slots.len(),
            high: std::mem::take(&mut self.high),
            opened: std::mem::take(&mut self.opened),
            retired: std::mem::take(&mut self.retired),
            backpressure: std::mem::take(&mut self.backpressure),
            older: std::mem::take(&mut self.older),
            skipped: std::mem::take(&mut self.skipped),
            reaped: std::mem::take(&mut self.reaped),
            frames,
        }
    }
}

/// The rank of a hazard, so [`Pipeline::hazard`] names the strongest one.
const fn rank(h: Hazard) -> u8 {
    match h {
        Hazard::Disjoint => 0,
        Hazard::ReadWrite => 1,
        Hazard::WriteWrite => 2,
        Hazard::TextureState => 3,
        Hazard::Uploads => 4,
        Hazard::CrossQueueSync => 5,
        Hazard::Unprovable => 6,
    }
}

/// The hazard of a frame's touch summary against a frame whose own summary
/// is not known: anything that can only be ordered by the card's own queue
/// (uploads, cross-queue syncs, writes) is not provable, other reads and
/// state transitions are. This is the conservative column of the table in
/// [`classify`] (see the module docs for when it applies).
fn unknown_frame_hazard(touch: &FlightTouch) -> Option<Hazard> {
    if touch.has_sync {
        Some(Hazard::CrossQueueSync)
    } else if touch.has_uploads {
        Some(Hazard::Uploads)
    } else if !touch.writes.is_empty() || touch.textures.iter().any(|&(_, mutated)| mutated) {
        Some(Hazard::Unprovable)
    } else {
        None
    }
}

/// The per-line numbers of the pipeline, taken and reset by [`line`].
pub(super) struct LineSnapshot {
    pub(super) depth: usize,
    pub(super) in_flight: usize,
    pub(super) slots: usize,
    pub(super) high: usize,
    pub(super) opened: u64,
    pub(super) retired: u64,
    pub(super) backpressure: u64,
    pub(super) older: u64,
    pub(super) skipped: u64,
    pub(super) reaped: u64,
    pub(super) frames: f64,
}

/// The global machine: off until the environment is read once at the first
/// call, and off for good after a [`disarm`].
static PIPELINE: Mutex<Pipeline> = Mutex::new(Pipeline::unresolved());

/// Whether the switch was read; its table is the depth.
static DEPTH: OnceLock<Option<usize>> = OnceLock::new();

/// Set when the machine stopped deciding (so [`on`] does not take the lock
/// on every submission just to find out).
static DISARMED: AtomicBool = AtomicBool::new(false);

/// The switch's set depth and whether it was read as on. `None`: off.
fn configured() -> Option<usize> {
    *DEPTH.get_or_init(|| {
        let depth = depth_from(std::env::var("VICTORY_FRAME_PIPELINE").ok().as_deref())?;
        if std::env::var_os("VICTORY_GPU_TIMING").is_some() {
            tracing::warn!("VICTORY_FRAME_PIPELINE=1 does nothing in the GPU timing run (it waits for every submission)");
            return None;
        }
        if !super::late() {
            tracing::warn!(
                "VICTORY_FRAME_PIPELINE={depth} does nothing without submissions sent ahead: it needs \
                 VICTORY_LATE_WAIT (the relay turns submissions sent ahead on), and leaves today's ordering"
            );
            return None;
        }
        if !super::late_free_present() {
            tracing::warn!(
                "VICTORY_FRAME_PIPELINE={depth} does nothing unless presents are sent ahead too \
                 (VICTORY_LATE_WAIT=3): the title still waits for the card at each present, and leaves today's ordering"
            );
            return None;
        }
        tracing::info!(
            depth,
            "bounded frame pipelining (VICTORY_FRAME_PIPELINE={depth}): a frame's submissions start while the \
             frames in flight are still on the card, up to {depth}, and the title thread waits at the frame boundary \
             when the card falls behind; VICTORY_FRAME_PIPELINE=0 or unset keeps today's ordering"
        );
        Some(depth)
    })
}

/// The switch's value: `None` for off/unset/`0`/`off`, the frames in flight
/// depth for `1`/`on`/`true` (the default depth) and for `1..=4`, and off
/// with a warning for anything else. Pure, for the tests.
fn depth_from(spec: Option<&str>) -> Option<usize> {
    let spec = spec?.trim();
    if spec.is_empty() || spec.eq_ignore_ascii_case("off") || spec.eq_ignore_ascii_case("false") {
        return None;
    }
    if spec == "0" {
        return None;
    }
    if spec.eq_ignore_ascii_case("on") || spec.eq_ignore_ascii_case("true") {
        return Some(DEFAULT_DEPTH);
    }
    match spec.parse::<usize>() {
        // `1` is the switch on at the default depth: depth 1 would be today
        // (no frame may start while another is on the card), and that is what
        // leaving the switch unset already gives.
        Ok(1) => Some(DEFAULT_DEPTH),
        Ok(d) if d <= MOST_DEPTH => Some(d),
        _ => {
            tracing::warn!(
                spec = %spec,
                "VICTORY_FRAME_PIPELINE: expected `1` (on, {DEFAULT_DEPTH} frames in flight) or `2`-`{MOST_DEPTH}` \
                 (that many); leaving today's ordering"
            );
            None
        }
    }
}

/// The machine, resolved once from the environment.
fn global() -> MutexGuard<'static, Pipeline> {
    let mut pipeline = PIPELINE.lock().unwrap_or_else(|e| e.into_inner());
    if !pipeline.resolved {
        pipeline.resolve(configured());
    }
    pipeline
}

/// Whether the pipeline is deciding.
pub(super) fn on() -> bool {
    if DISARMED.load(Ordering::Relaxed) {
        return false;
    }
    // (Reading the switch once here keeps the submission path from taking the
    // lock on a build that has it off.)
    if configured().is_none() {
        return false;
    }
    global().on()
}

/// The first submission of `frame` (see [`Pipeline::begin`]).
pub(super) fn begin(frame: u64, completed: [u64; 2]) -> Begin {
    if !on() {
        return Begin::Pass;
    }
    let mut pipeline = global();
    let decision = pipeline.begin(frame, completed);
    if let Begin::Opened = decision {
        // The line of "frames opened" is the one to watch for the bound:
        // one a frame is what this switch is about.
        tracing::debug!(
            target: "victory_gpu::frame",
            frame,
            depth = pipeline.depth,
            "frame pipeline: frame opened while the earlier frames are on the card"
        );
    }
    decision
}

/// [`Pipeline::begin_after_settle`].
pub(super) fn begin_after_settle(frame: u64, completed: [u64; 2]) -> Begin {
    if !on() {
        return Begin::Pass;
    }
    let mut pipeline = global();
    let decision = pipeline.begin_after_settle(frame, completed);
    if let Begin::Opened = decision {
        tracing::debug!(
            target: "victory_gpu::frame",
            frame,
            depth = pipeline.depth,
            "frame pipeline: frame opened after the card was waited for"
        );
    }
    decision
}

/// A submission of `frame` went to `queue` behind `fence`.
pub(super) fn sent(frame: u64, queue: usize, fence: u64, touch: Option<&FlightTouch>) {
    if !on() {
        return;
    }
    global().sent(frame, queue, fence, touch);
}

/// The card was waited for: everything in the air has run.
pub(super) fn settled() {
    if !on() {
        return;
    }
    global().settle_all();
}

/// The present of `frame` was issued.
pub(super) fn presented(frame: u64) -> Present {
    if !on() {
        return Present::Pass;
    }
    let done = global().presented(frame);
    if done == Present::Stale {
        // The title's presents are the one order the machine relies on: a
        // frame not newer than one shown means the host is looking at a
        // frame graph it does not understand, and today's ordering takes
        // over for good.
        disarm("a present of a frame not newer than the one before it");
    }
    done
}

/// The hazard of a submission's touch summary against the frames in flight.
pub(super) fn hazard(frame: u64, next: &FlightTouch) -> Option<Hazard> {
    if !on() {
        return None;
    }
    global().hazard(frame, next)
}

/// The swap chain's buffers were made again.
pub(super) fn resize() {
    if !on() {
        return;
    }
    global().resized();
}

/// The card was removed or a failure is about to end the run: the machine
/// stops deciding (and lets go of the slots).
pub(super) fn teardown(why: &'static str) {
    if !on() {
        return;
    }
    disarm(why);
}

fn disarm(why: &'static str) {
    let was_deciding = !DISARMED.swap(true, Ordering::Relaxed);
    // (The machine may already have stopped itself, as a stale present does:
    // the switch above is then the only state left to keep in step.)
    let first = global().disarm(why);
    if was_deciding || first {
        tracing::warn!(
            why,
            "bounded frame pipelining (VICTORY_FRAME_PIPELINE) disarmed: submits follow today's ordering from here"
        );
    }
}

/// Since the last stats line: the submitting thread's waits. `[0]` waiting
/// for the submission lock, `[1]` the pipeline's backpressure settle, `[2]`
/// the present path's waits (the previous present, then the `Present` call
/// itself), `[3]` presents counted for the average.
static WAITS: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];

pub(super) fn note_lock_wait(wait: Duration) {
    WAITS[0].fetch_add(wait.as_micros() as u64, Ordering::Relaxed);
}

pub(super) fn note_pipeline_wait(wait: Duration) {
    WAITS[1].fetch_add(wait.as_micros() as u64, Ordering::Relaxed);
}

pub(super) fn note_present_wait(wait: Duration) {
    WAITS[2].fetch_add(wait.as_micros() as u64, Ordering::Relaxed);
}

pub(super) fn note_present() {
    WAITS[3].fetch_add(1, Ordering::Relaxed);
}

/// The pipeline's periodic stats line (`VICTORY_FRAME_PIPELINE`): the frames
/// in flight, the waits the title thread made at submit and at present, and
/// what the machine decided since the last line. Silent when off.
pub(super) fn line(frames: f64) {
    if !on() {
        return;
    }
    let s = global().line_snapshot(frames);
    let [lock_us, pipeline_us, present_us, presents] =
        WAITS.each_ref().map(|n| n.swap(0, Ordering::Relaxed));
    tracing::info!(
        target: victory_core::logging::STATS_TARGET,
        "frame pipeline (VICTORY_FRAME_PIPELINE, depth {}): in_flight={} (slots {}), submit_wait_us={:.0} (lock {:.0}, \
         backpressure {:.0}) in {:.1} waits, present_wait_us={:.0} in {presents} presents, \
         frames opened per frame {:.1} and retired {:.1}, skipped frames {}, slots reaped {}",
        s.depth,
        s.in_flight,
        s.slots,
        (lock_us + pipeline_us) as f64 / s.frames,
        lock_us as f64 / s.frames,
        pipeline_us as f64 / s.frames,
        s.backpressure as f64 / s.frames,
        present_us as f64 / s.frames,
        s.opened as f64 / s.frames,
        s.retired as f64 / s.frames,
        s.skipped,
        s.reaped,
    );
    tracing::debug!(
        target: "victory_gpu::frame",
        depth = s.depth,
        in_flight = s.in_flight,
        high = s.high,
        opened = s.opened,
        retired = s.retired,
        backpressure = s.backpressure,
        older = s.older,
        skipped = s.skipped,
        reaped = s.reaped,
        "frame pipeline per line"
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn touch(
        textures: &[(usize, bool)],
        reads: &[(usize, usize, usize)],
        writes: &[(usize, usize, usize)],
    ) -> FlightTouch {
        let mut t = FlightTouch {
            textures: textures.to_vec(),
            reads: reads.to_vec(),
            writes: writes.to_vec(),
            has_uploads: false,
            has_sync: false,
        };
        t.finalize();
        t
    }

    const NONE: [u64; 2] = [0, 0];

    #[test]
    fn default_off_is_pass_through_everywhere() {
        let mut p = Pipeline::off();
        assert_eq!(p.begin(1, NONE), Begin::Pass);
        p.sent(1, GRAPHICS, 4, None);
        assert_eq!(p.presented(1), Present::Pass);
        assert!(!p.on());
        assert!(!p.disarm("test"));
        assert_eq!(p.begin(2, [u64::MAX; 2]), Begin::Pass);
    }

    #[test]
    fn two_frames_start_while_the_first_is_on_the_card_and_the_third_waits() {
        let mut p = Pipeline::armed(2);
        // Frame 1 starts with nothing in flight, and its work is sent.
        assert_eq!(p.begin(1, NONE), Begin::Opened);
        p.sent(1, GRAPHICS, 10, None);
        // Frame 2 starts while frame 1's work is still on the card.
        assert_eq!(p.begin(2, NONE), Begin::Opened);
        p.sent(2, GRAPHICS, 20, None);
        // Frame 3 may not: two frames are in flight, so the card is waited
        // for first (today's ordering for that boundary).
        assert_eq!(
            p.begin(3, NONE),
            Begin::Backpressure("the frames in flight are at the depth")
        );
        // After the settle (everything done) the frame opens at once.
        assert_eq!(p.begin_after_settle(3, NONE), Begin::Opened);
        // And the next frame starts while 3 is in flight.
        assert_eq!(p.begin(4, NONE), Begin::Opened);
    }

    #[test]
    fn a_frame_is_in_flight_only_until_its_fences_are_reached() {
        let mut p = Pipeline::armed(2);
        p.begin(1, NONE);
        p.sent(1, GRAPHICS, 10, None);
        p.sent(1, COMPUTE, 11, None);
        p.begin(2, NONE);
        p.sent(2, GRAPHICS, 20, None);
        // Frame 1's graphics fence reached but not its compute: still in
        // flight, so two frames are (frame 1 and 2) and no third may start.
        assert!(matches!(p.begin(3, [10, 0]), Begin::Backpressure(_)));
        // Both reached: frame 1 is not in flight any more (its present is
        // still to come, which only holds its slot, not the depth), so the
        // third frame starts.
        assert_eq!(p.begin(3, [10, 11]), Begin::Opened);
        assert_eq!(p.slots.front().unwrap().frame, 1);
        // Its present then retires it, and frame 2 stays.
        assert_eq!(p.presented(1), Present::Shown);
        assert_eq!(p.slots.front().unwrap().frame, 2);
    }

    #[test]
    fn retirement_is_in_order_even_when_a_later_frame_finishes_first() {
        let mut p = Pipeline::armed(2);
        p.begin(1, NONE);
        p.sent(1, GRAPHICS, 30, None);
        p.begin(2, NONE);
        p.sent(2, GRAPHICS, 20, None);
        // Frame 2's fence is reached but frame 1's is not: nothing retires
        // (the front of the line is frame 1), and frame 2 is not in flight,
        // so a third frame starts.
        assert_eq!(p.begin(3, [20, 0]), Begin::Opened);
        assert_eq!(p.slots.front().unwrap().frame, 1);
        assert_eq!(p.retired, 0);
        // A present of frame 1 (the card orders the copy after its work) is
        // what lets it go; frame 2 then follows it, never before.
        assert_eq!(p.presented(1), Present::Shown);
        assert_eq!(p.retired, 1);
        assert_eq!(p.slots.front().unwrap().frame, 2);
        assert_eq!(p.presented(2), Present::Shown);
        assert_eq!(p.retired, 2);
        assert_eq!(p.slots.front().unwrap().frame, 3);
    }

    #[test]
    fn a_settle_makes_every_frame_in_the_air_done_and_the_next_frame_opens() {
        let mut p = Pipeline::armed(2);
        p.begin(1, NONE);
        p.sent(1, GRAPHICS, 9, None);
        p.begin(2, NONE);
        p.sent(2, GRAPHICS, 9, None);
        p.settle_all();
        // The settle waited for the card: the depth no longer holds the
        // boundary, even though no fence was asked for.
        assert_eq!(p.begin_after_settle(3, NONE), Begin::Opened);
    }

    #[test]
    fn a_present_that_does_not_move_forward_disarms() {
        let mut p = Pipeline::armed(2);
        p.begin(1, NONE);
        assert_eq!(p.presented(1), Present::Shown);
        p.begin(2, NONE);
        assert_eq!(p.presented(2), Present::Shown);
        // The same frame again, or an older one: the machine stops deciding.
        assert_eq!(p.presented(2), Present::Stale);
        assert!(!p.on());
        assert_eq!(p.begin(3, NONE), Begin::Pass);
        assert_eq!(p.presented(3), Present::Pass);
    }

    #[test]
    fn teardown_disarms_and_forgets_the_frames() {
        let mut p = Pipeline::armed(2);
        p.begin(1, NONE);
        p.begin(2, NONE);
        assert!(p.disarm("device removed"));
        assert!(!p.on());
        assert_eq!(p.slots.len(), 0);
        assert_eq!(p.begin(3, NONE), Begin::Pass);
        // A second teardown is not an event.
        assert!(!p.disarm("device removed again"));
    }

    #[test]
    fn resize_forgets_the_slots_but_stays_armed() {
        let mut p = Pipeline::armed(2);
        p.begin(1, NONE);
        p.sent(1, GRAPHICS, 5, None);
        p.resized();
        assert_eq!(p.slots.len(), 0);
        assert!(p.on());
        assert_eq!(p.begin(1, NONE), Begin::Opened);
    }

    #[test]
    fn a_late_submission_from_another_thread_does_not_open_a_slot() {
        let mut p = Pipeline::armed(2);
        p.begin(2, NONE);
        // A thread still submitting frame 1's lists after frame 2 began.
        assert_eq!(p.begin(1, NONE), Begin::Open);
        assert_eq!(p.slots.len(), 1);
        assert_eq!(p.older, 1);
    }

    #[test]
    fn a_frame_whose_overlap_cannot_be_proven_serializes_at_the_boundary() {
        let mut p = Pipeline::armed(2);
        p.begin(1, NONE);
        // A cross-queue sync in the frame in flight: the next frame's overlap
        // is not provable, so the boundary waits.
        let mut synced = touch(&[], &[], &[]);
        synced.has_sync = true;
        p.sent(1, GRAPHICS, 5, Some(&synced));
        assert_eq!(
            p.begin(2, NONE),
            Begin::Backpressure(Hazard::CrossQueueSync.reason())
        );
    }

    #[test]
    fn a_frame_of_plain_reads_and_writes_also_serializes_before_an_unknown_frame() {
        let mut p = Pipeline::armed(2);
        p.begin(1, NONE);
        let writes = touch(&[], &[], &[(0x1000, 0x1000, 0x2000)]);
        p.sent(1, GRAPHICS, 5, Some(&writes));
        assert_eq!(
            p.begin(2, NONE),
            Begin::Backpressure(Hazard::Unprovable.reason())
        );
    }

    #[test]
    fn without_touch_summaries_the_single_queue_overlap_is_provable() {
        // The default host arrangement: one host queue, FIFO on the card, no
        // cross-queue work to prove. The summary is absent and the pipeline
        // stays open.
        let mut p = Pipeline::armed(2);
        p.begin(1, NONE);
        p.sent(1, GRAPHICS, 5, None);
        assert_eq!(p.begin(2, NONE), Begin::Opened);
    }

    #[test]
    fn a_submission_whose_touch_a_pending_frame_may_read_is_a_hazard() {
        let mut p = Pipeline::armed(2);
        p.begin(1, NONE);
        let pending = touch(
            &[(0x200, true), (0x100, false)],
            &[(0xA, 0, 128)],
            &[(0xB, 64, 128)],
        );
        p.sent(1, GRAPHICS, 5, Some(&pending));
        p.begin(2, NONE);
        // A texture frame 1 writes, read by a submission of frame 2.
        let next = touch(&[(0x200, false)], &[], &[]);
        assert_eq!(p.hazard(2, &next), Some(Hazard::TextureState));
        // A read of a buffer frame 1 writes.
        let next = touch(&[], &[(0xB, 100, 120)], &[]);
        assert_eq!(p.hazard(2, &next), Some(Hazard::ReadWrite));
        // A write over what frame 1 reads.
        let next = touch(&[], &[], &[(0xA, 64, 66)]);
        assert_eq!(p.hazard(2, &next), Some(Hazard::ReadWrite));
        // Both write the same range.
        let next = touch(&[], &[], &[(0xB, 70, 80)]);
        assert_eq!(p.hazard(2, &next), Some(Hazard::WriteWrite));
        // Read-only sharing and disjoint ranges are provable.
        let next = touch(&[(0x100, false)], &[(0xA, 0, 128)], &[(0xB, 128, 256)]);
        assert_eq!(p.hazard(2, &next), None);
    }

    #[test]
    fn hazard_classification_table() {
        // (prior, next, expected) — the strongest hazard of the pair.
        let writes_tex = |key: usize| touch(&[(key, true)], &[], &[]);
        let reads_tex = |key: usize| touch(&[(key, false)], &[], &[]);
        let writes_buf = |key: usize, lo: usize, hi: usize| touch(&[], &[], &[(key, lo, hi)]);
        let reads_buf = |key: usize, lo: usize, hi: usize| touch(&[], &[(key, lo, hi)], &[]);
        let uploads = || {
            let mut t = touch(&[], &[], &[]);
            t.has_uploads = true;
            t
        };
        let syncs = || {
            let mut t = touch(&[], &[], &[]);
            t.has_sync = true;
            t
        };
        let rows: Vec<(&str, FlightTouch, FlightTouch, Hazard)> = vec![
            (
                "read-only sharing",
                reads_tex(1),
                reads_tex(1),
                Hazard::Disjoint,
            ),
            (
                "disjoint buffers",
                writes_buf(1, 0, 64),
                writes_buf(1, 64, 128),
                Hazard::Disjoint,
            ),
            (
                "prior writes, next reads",
                writes_buf(1, 0, 64),
                reads_buf(1, 32, 40),
                Hazard::ReadWrite,
            ),
            (
                "next writes, prior reads",
                reads_buf(1, 0, 64),
                writes_buf(1, 32, 40),
                Hazard::ReadWrite,
            ),
            (
                "both write one range",
                writes_buf(1, 0, 64),
                writes_buf(1, 32, 40),
                Hazard::WriteWrite,
            ),
            (
                "shared written texture",
                writes_tex(1),
                reads_tex(1),
                Hazard::TextureState,
            ),
            ("uploads", writes_buf(1, 0, 64), uploads(), Hazard::Uploads),
            (
                "cross-queue syncs",
                syncs(),
                writes_buf(1, 0, 64),
                Hazard::CrossQueueSync,
            ),
            // The table is ordered: the strongest hazard names the row.
            (
                "syncs beat writes",
                syncs(),
                writes_buf(1, 0, 64),
                Hazard::CrossQueueSync,
            ),
            (
                "uploads beat textures",
                uploads(),
                writes_tex(1),
                Hazard::Uploads,
            ),
        ];
        for (name, prior, next, want) in rows {
            assert_eq!(classify(&prior, &next), want, "{name}");
        }
        assert!(Hazard::Disjoint.provable());
        for h in [
            Hazard::ReadWrite,
            Hazard::WriteWrite,
            Hazard::TextureState,
            Hazard::Uploads,
            Hazard::CrossQueueSync,
            Hazard::Unprovable,
        ] {
            assert!(!h.provable(), "{h:?}");
            assert!(!h.reason().is_empty());
        }
    }

    #[test]
    fn the_switch_value_is_read_as_off_on_and_a_depth() {
        // Unset and every way of turning it off.
        for off in [
            None,
            Some(""),
            Some("0"),
            Some("off"),
            Some("false"),
            Some(" OFF "),
        ] {
            assert_eq!(depth_from(off), None, "{off:?}");
        }
        // On at the default depth.
        for on in [Some("1"), Some("on"), Some("true"), Some(" ON ")] {
            assert_eq!(depth_from(on), Some(DEFAULT_DEPTH), "{on:?}");
        }
        // A depth of its own.
        assert_eq!(depth_from(Some("2")), Some(2));
        assert_eq!(depth_from(Some("3")), Some(3));
        assert_eq!(depth_from(Some(&MOST_DEPTH.to_string())), Some(MOST_DEPTH));
        // Past what the machine allows (or not a number): off, with a warning.
        assert_eq!(depth_from(Some("5")), None);
        assert_eq!(depth_from(Some("many")), None);
        assert_eq!(depth_from(Some("-1")), None);
    }

    #[test]
    fn the_slots_beyond_the_depth_are_bounded_when_a_present_never_comes() {
        let mut p = Pipeline::armed(2);
        for frame in 1..=(2 + SPARE_SLOTS as u64 + 3) {
            p.begin(frame, NONE);
            p.settled_for_test();
        }
        assert!(p.slots.len() <= 2 + SPARE_SLOTS);
        assert!(p.reaped > 0);
    }

    #[test]
    fn the_line_names_the_frames_in_flight_and_the_two_waits() {
        let mut p = Pipeline::armed(2);
        p.begin(1, NONE);
        p.begin(2, NONE);
        let s = p.line_snapshot(1.0);
        assert_eq!(s.depth, 2);
        assert_eq!(s.in_flight, 2);
        assert_eq!(s.opened, 2);
        // Counters are taken by the snapshot, not read twice.
        let s = p.line_snapshot(1.0);
        assert_eq!((s.opened, s.retired), (0, 0));
    }

    impl Pipeline {
        /// Test shorthand for "a settle waited for the card".
        fn settled_for_test(&mut self) {
            self.settle_all();
        }
    }

    /// The hooks on a real card, with the switch on: the machine is armed,
    /// frames open and present through a real submission each (a list of ours
    /// with a copy, run synchronously so the test itself waits for the card),
    /// the completed host fences retire them, a resize forgets the slots, and
    /// a teardown makes every later decision today's. The late submission
    /// path itself (the lists of the title, prepared and sent without a wait)
    /// is what the existing `card_steps` device tests drive; this test is
    /// about the pipeline's hooks around a real device. Kept out of the
    /// default run: it needs a card and the switches (`VICTORY_FRAME_PIPELINE=1`
    /// with `VICTORY_LATE_WAIT=3` or `VICTORY_RELAY=1`).
    #[test]
    #[ignore = "wants VICTORY_FRAME_PIPELINE=1 VICTORY_LATE_WAIT=3 (or VICTORY_RELAY=1) and a process of its own"]
    fn a_real_card_submits_with_the_pipeline_armed() {
        if std::env::var_os("VICTORY_FRAME_PIPELINE").is_none() {
            // A test process without the switch: the run-through does not
            // apply (the pure tests above cover the machine itself).
            return;
        }
        assert!(
            on(),
            "VICTORY_FRAME_PIPELINE=1 with VICTORY_LATE_WAIT=3 (or VICTORY_RELAY=1) should arm the pipeline"
        );
        let Some(host) = super::super::host() else {
            return;
        };
        assert!(
            super::super::late_free_present(),
            "set VICTORY_LATE_WAIT=3 (or VICTORY_RELAY=1) with VICTORY_FRAME_PIPELINE=1"
        );
        let (source, data) = host.upload_buffer(1 << 16).expect("an upload buffer");
        let dest = host.uav_buffer(1 << 16).expect("a default-heap buffer");
        // The upload heap is mapped by the CPU: a few bytes into it so the
        // copy has something known to move.
        // SAFETY: inside the mapping of a 64 KiB upload buffer.
        unsafe { std::ptr::copy_nonoverlapping([0x5au8; 64].as_ptr(), data, 64) };
        let run = || {
            let list = host.new_list().expect("a host list");
            // SAFETY: a closed list; live buffers of 64 KiB. The source is in
            // the upload heap's copy-source state and the destination in
            // COMMON (promoted to copy destination by the copy).
            unsafe { list.list.CopyBufferRegion(&dest, 0, &source, 0, 4096) };
            list.close();
            host.execute(&[&list]);
        };
        // Frame 1: the machine opens the slot before the submission, the card
        // runs it (the synchronous path waits), and the present is noted.
        let completed = host.completed_values();
        assert_eq!(begin(1, completed), Begin::Opened);
        run();
        settled();
        assert_eq!(presented(1), Present::Shown);
        // Frame 2 opens at the frame boundary: frame 1's fence was reached
        // and its present noted, so its slot retired in order.
        let completed = host.completed_values();
        assert_eq!(begin(2, completed), Begin::Opened);
        run();
        settled();
        assert_eq!(presented(2), Present::Shown);
        line(1.0);
        // A resize forgets the slots but the machine stays armed.
        resize();
        assert!(on(), "a resize keeps the machine armed");
        assert_eq!(begin(3, host.completed_values()), Begin::Opened);
        run();
        // A teardown stops the machine for good: every later decision is the
        // ordering before the switch.
        teardown("the test is over");
        assert!(!on(), "the teardown is for good");
        assert_eq!(begin(4, [u64::MAX; 2]), Begin::Pass);
        assert_eq!(presented(4), Present::Pass);
    }
}
