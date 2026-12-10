//! Bounded multi-frame pipelining (`VICTORY_FRAME_PIPELINE`; on by default at
//! depth [`DEFAULT_DEPTH`], `=0` opts out).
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
//!
//! # A present issued is not the card done
//!
//! A frame whose present is sent ahead ([`super::late_free_present`]) has its
//! copy queued, not finished: the copy runs on the card later, behind the
//! frame's submissions. The machine keeps the two facts apart: that the
//! present was issued ([`Slot::presented`]) and that the host queues' fences
//! behind the frame's work — including the present's own copy, whose fence is
//! noted like a submission's — have really completed ([`Slot::done`]). Only
//! the second one retires a slot, and it is only ever learned from
//! [`super::Host::completed_values`]: no hook passes a made-up completion, and
//! `u64::MAX` (which would make every fence look done) is refused outright.
//! A frame whose present is issued but whose GPU work is still on the card
//! therefore stays in flight and counts against the depth, so the bound the
//! switch exists for is actually enforced.
//!
//! A settle is held to the same standard. [`Pipeline::settle_verified`] marks
//! a slot's work done only when the host queues' real completed values
//! ([`super::Host::completed_values`], from `GetCompletedValue`) cover its
//! fences; a settle whose wait failed or was skipped therefore leaves the
//! frames it did not cover in flight, still counted by the depth limit. (The
//! host that cannot set its wait goes through its error path and ends the run:
//! it never goes on as if the card had run.)

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::time::Duration;

use super::FlightTouch;

/// Frames in flight when the switch is on at its default: unset, `1`, `on`,
/// `true` or a blank value (2 is what the runs this slice was written for call
/// for: frame N+1 submitted while N presents, no further).
const DEFAULT_DEPTH: usize = 2;

/// Most frames in flight any switch value may ask for. More than this is
/// not "pipelining" any more, it is a queue.
const MOST_DEPTH: usize = 4;

/// Slots kept beyond the depth: a frame whose GPU work is done but whose
/// present has not been marked yet (the title may present later than it
/// submits) is not in flight any more, and does not hold up the next frame,
/// but its slot is kept until its present comes or it is reaped.
const SPARE_SLOTS: usize = 2;

/// A fence value that is never a real completion: `u64::MAX` would make every
/// slot look done, exactly the false retirement this machine must not do. The
/// host's fences count submissions from 1, so this value is unreachable.
const NEVER_COMPLETED: u64 = u64::MAX;

/// The fences as they start: the completion observation used when a caller
/// supplies none (a made-up `[u64::MAX; 2]`), so nothing looks done.
const EMPTY_COMPLETED: [u64; 2] = [0, 0];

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
/// its GPU work on each host queue (its own submissions and the list of ours
/// that copies it to the back buffer), what its work touches (when the dual
/// queue keeps summaries at all), whether the card has run it, and whether
/// its present was issued. The last two are separate facts: a present issued
/// ahead is a queued copy, not finished GPU work.
struct Slot {
    frame: u64,
    /// The last fence signalled behind the frame's work on each host queue.
    /// Never `u64::MAX`: only real signalled values are noted.
    fences: [u64; 2],
    /// A settle observed the host queues' completed values covering this
    /// slot's fences: its work is done on the card from then on, even when a
    /// later caller sees fewer completions.
    settled: bool,
    /// The present of the frame was issued (its copy is on the queue). It
    /// says nothing about whether that copy has run.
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

    /// Whether the card has run the frame's work: either a settle has seen
    /// the host queues' completed values cover its fences, or both host
    /// queues' fences behind it have been reached by the completion observed
    /// now.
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
    /// Completions refused because they were not a real host fence
    /// observation (`u64::MAX` and the like): always 0 in a correct run, and
    /// the counter the regression test reads.
    refused: u64,
    /// The most frames the fence-based depth counted at a frame boundary (or
    /// a present) since the last snapshot: the high water a gate can check
    /// against the depth to prove the queue really reached it.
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
            refused: 0,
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
            refused: 0,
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
        let completed = self.observed(completed);
        self.retire(completed);
        self.note_depth(completed);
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

    /// Opens `frame`'s slot after the card was waited for and the host
    /// queues' completed values verified it, without deciding again: the
    /// settle has drained the line, so the frame starts with nothing of ours
    /// in the air. Never backpressures (a frame boundary after a settle
    /// cannot be met again by the same frame).
    pub(super) fn begin_after_settle(&mut self, frame: u64, completed: [u64; 2]) -> Begin {
        if !self.on() {
            return Begin::Pass;
        }
        let completed = self.observed(completed);
        self.settle_verified(completed);
        self.retire(completed);
        self.note_depth(completed);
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

    /// The card was waited for; `completed` are the host queues' fence values
    /// observed after the wait (`GetCompletedValue`). A slot is marked
    /// settled only when those values verify its own fences: a settle whose
    /// wait failed or was skipped leaves the frames it did not cover in
    /// flight, so the depth limit still holds the next frame. A made-up
    /// completion settles nothing.
    fn settle_verified(&mut self, completed: [u64; 2]) {
        if !self.on() || !is_real_completed(completed) {
            return;
        }
        for slot in &mut self.slots {
            if slot.fences[GRAPHICS] <= completed[GRAPHICS]
                && slot.fences[COMPUTE] <= completed[COMPUTE]
            {
                slot.settled = true;
            }
        }
    }

    /// The present of `frame` was issued (its copy is queued); `completed` are
    /// the host queues' fence values observed after queueing it. Issuing the
    /// present is recorded by itself: the slot is retired only if those real
    /// fence values say the card has run the frame's work, never because a
    /// present came (a present sent ahead runs on the card later).
    pub(super) fn presented(&mut self, frame: u64, completed: [u64; 2]) -> Present {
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
        // The retirement attempt uses the completion observed after the
        // present was queued: real values only, and a frame still on the card
        // stays in flight for the depth limit to count.
        let completed = self.observed(completed);
        self.retire(completed);
        self.note_depth(completed);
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

    /// The frames whose GPU work the card has not run yet, from the real
    /// completion values: what the depth limit counts and what the stats
    /// line reports as `in_flight_real`.
    fn frames_in_flight(&self, completed: [u64; 2]) -> usize {
        self.slots.iter().filter(|s| !s.done(completed)).count()
    }

    /// `completed` when it is a real host fence observation, else the empty
    /// one (the fences as they start, `[0, 0]`: nothing observed is done).
    /// A made-up completion is counted in `refused` and never used: it must
    /// not make a frame look done, and it must not open the depth limit.
    fn observed(&mut self, completed: [u64; 2]) -> [u64; 2] {
        if is_real_completed(completed) {
            completed
        } else {
            self.refused += 1;
            EMPTY_COMPLETED
        }
    }

    /// The slots whose present has not been issued yet: bookkeeping, not
    /// depth (a present issued ahead is queued GPU work and still counts).
    fn slots_awaiting_present(&self) -> usize {
        self.slots.iter().filter(|s| !s.presented).count()
    }

    /// Records the fence-based depth seen now, so the stats line's `high`
    /// proves the queue really reached the depth the switch asks for (the
    /// one-second sample alone could come between two frames).
    fn note_depth(&mut self, completed: [u64; 2]) {
        self.high = self.high.max(self.frames_in_flight(completed));
    }

    /// Retires the front frames whose card work is done and present issued,
    /// in the order they were opened (a later frame never retires first).
    ///
    /// `completed` must be the host queues' real fence values, as
    /// [`Pipeline::observed`] delivers them; a direct caller's made-up
    /// completion retires nothing.
    fn retire(&mut self, completed: [u64; 2]) {
        if !is_real_completed(completed) {
            return;
        }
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
    }

    /// The machine's counters, for the stats line; resets the since-last-line
    /// ones. Retires first against the real completion values passed in: a
    /// presented frame whose fence has been reached since the present path
    /// observed it should not stay in the line's count for a second.
    pub(super) fn line_snapshot(&mut self, frames: f64, completed: [u64; 2]) -> LineSnapshot {
        let completed = self.observed(completed);
        self.retire(completed);
        self.note_depth(completed);
        LineSnapshot {
            depth: self.depth,
            in_flight_real: self.frames_in_flight(completed),
            in_flight: self.slots_awaiting_present(),
            slots: self.slots.len(),
            high: std::mem::take(&mut self.high),
            opened: std::mem::take(&mut self.opened),
            retired: std::mem::take(&mut self.retired),
            backpressure: std::mem::take(&mut self.backpressure),
            older: std::mem::take(&mut self.older),
            skipped: std::mem::take(&mut self.skipped),
            reaped: std::mem::take(&mut self.reaped),
            refused: std::mem::take(&mut self.refused),
            frames,
        }
    }
}

/// Whether `completed` are a real observation of the host queues' fences: not
/// the sentinel fence value that no completion can reach.
const fn is_real_completed(completed: [u64; 2]) -> bool {
    completed[0] != NEVER_COMPLETED && completed[1] != NEVER_COMPLETED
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
    /// The frames whose GPU fences were not reached yet: the fence-based
    /// depth the limiter enforces.
    pub(super) in_flight_real: usize,
    /// The slots whose present was not issued yet: bookkeeping only.
    pub(super) in_flight: usize,
    pub(super) slots: usize,
    /// The most `in_flight_real` seen since the last line.
    pub(super) high: usize,
    pub(super) opened: u64,
    pub(super) retired: u64,
    pub(super) backpressure: u64,
    pub(super) older: u64,
    pub(super) skipped: u64,
    pub(super) reaped: u64,
    /// Made-up completions refused (`u64::MAX`): always 0 in a correct run.
    pub(super) refused: u64,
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
            tracing::warn!(
                "frame pipelining (VICTORY_FRAME_PIPELINE) does nothing in the GPU timing run (it waits for every \
                 submission); VICTORY_FRAME_PIPELINE=0 makes this explicit"
            );
            return None;
        }
        if !super::late() {
            tracing::warn!(
                "frame pipelining (VICTORY_FRAME_PIPELINE={depth}) does nothing without submissions sent ahead: it needs \
                 VICTORY_LATE_WAIT (the relay turns submissions sent ahead on), and leaves today's ordering"
            );
            return None;
        }
        if !super::late_free_present() {
            tracing::warn!(
                "frame pipelining (VICTORY_FRAME_PIPELINE={depth}) does nothing unless presents are sent ahead too \
                 (VICTORY_LATE_WAIT=3): the title still waits for the card at each present, and leaves today's ordering"
            );
            return None;
        }
        tracing::info!(
            depth,
            "bounded frame pipelining (VICTORY_FRAME_PIPELINE, on by default at depth {depth}): a frame's submissions \
             start while the frames in flight are still on the card, up to {depth}, and the title thread waits at the \
             frame boundary when the card falls behind; VICTORY_FRAME_PIPELINE=0 (or off/false) keeps today's ordering"
        );
        Some(depth)
    })
}

/// The switch's value: frames in flight, or `None` for "leave today's
/// ordering". The switch is **on by default** (the repo's default-on rule):
/// unset, blank, `1`, `on` and `true` all mean on at [`DEFAULT_DEPTH`], and
/// `2`–`4` ask for that many frames in flight. `0`, `off` and `false` opt
/// out. An unrecognised value also leaves today's ordering, with a warning
/// (rather than guessing a depth). Pure, for the tests.
fn depth_from(spec: Option<&str>) -> Option<usize> {
    let Some(spec) = spec.map(str::trim) else {
        // Unset: on (the default-on rule), at the default depth.
        return Some(DEFAULT_DEPTH);
    };
    if spec.is_empty() {
        // A blank value is an unset one in a launcher's environment.
        return Some(DEFAULT_DEPTH);
    }
    if spec == "0" || spec.eq_ignore_ascii_case("off") || spec.eq_ignore_ascii_case("false") {
        return None;
    }
    if spec.eq_ignore_ascii_case("on") || spec.eq_ignore_ascii_case("true") {
        return Some(DEFAULT_DEPTH);
    }
    match spec.parse::<usize>() {
        // `1` is the switch on at the default depth: depth 1 would be today
        // (no frame may start while another is on the card), and that is what
        // `=0` already gives.
        Ok(0) => None,
        Ok(1) => Some(DEFAULT_DEPTH),
        Ok(d) if d <= MOST_DEPTH => Some(d),
        _ => {
            tracing::warn!(
                spec = %spec,
                "VICTORY_FRAME_PIPELINE: expected unset, `1` or `on` (on, {DEFAULT_DEPTH} frames in flight), \
                 `2`-`{MOST_DEPTH}` (that many), or `0`/`off`/`false` (today's ordering); leaving today's ordering"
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

/// The card was waited for. The proof is the host queues' completed values
/// observed now (`GetCompletedValue`): a slot is marked done only when its
/// fences are covered by them, so a failed or skipped wait cannot retire a
/// frame or open the depth limit.
pub(super) fn settled() {
    if !on() {
        return;
    }
    let completed = super::host().map_or(EMPTY_COMPLETED, |host| host.completed_values());
    global().settle_verified(completed);
}

/// The present of `frame` was issued; `completed` are the host queues' fence
/// values observed after its copy was queued (the present path's own
/// observation, before anything waits: this must never block).
pub(super) fn presented(frame: u64, completed: [u64; 2]) -> Present {
    if !on() {
        return Present::Pass;
    }
    let done = global().presented(frame, completed);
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
/// really in flight (fence-based, what the depth limit counts) and their high
/// water, the bookkeeping slots beside them, the waits the title thread made
/// at submit and at present, and what the machine decided since the last
/// line. Silent when off.
pub(super) fn line(frames: f64) {
    if !on() {
        return;
    }
    // The real host fence values observed now (no wait: the stats thread must
    // not block the card): they retire what finished since the present path's
    // own observation and give the line its fence-based depth.
    let completed = super::host().map_or([0; 2], |host| host.completed_values());
    let s = global().line_snapshot(frames, completed);
    let [lock_us, pipeline_us, present_us, presents] =
        WAITS.each_ref().map(|n| n.swap(0, Ordering::Relaxed));
    tracing::info!(
        target: victory_core::logging::STATS_TARGET,
        "frame pipeline (VICTORY_FRAME_PIPELINE, depth {}): in_flight_real={} (high {}), slots={} ({} present not \
         issued), submit_wait_us={:.0} (lock {:.0}, backpressure {:.0}) in {:.1} waits, present_wait_us={:.0} in \
         {presents} presents, frames opened per frame {:.1} and retired {:.1}, skipped frames {}, slots reaped {}, \
         fake completions refused {}",
        s.depth,
        s.in_flight_real,
        s.high,
        s.slots,
        s.in_flight,
        (lock_us + pipeline_us) as f64 / s.frames,
        lock_us as f64 / s.frames,
        pipeline_us as f64 / s.frames,
        s.backpressure as f64 / s.frames,
        present_us as f64 / s.frames,
        s.opened as f64 / s.frames,
        s.retired as f64 / s.frames,
        s.skipped,
        s.reaped,
        s.refused,
    );
    tracing::debug!(
        target: "victory_gpu::frame",
        depth = s.depth,
        in_flight_real = s.in_flight_real,
        in_flight = s.in_flight,
        high = s.high,
        opened = s.opened,
        retired = s.retired,
        backpressure = s.backpressure,
        older = s.older,
        skipped = s.skipped,
        reaped = s.reaped,
        refused = s.refused,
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
        assert_eq!(p.presented(1, NONE), Present::Pass);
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
        // After the settle (the queues' completed values cover both fences)
        // the frame opens at once.
        assert_eq!(p.begin_after_settle(3, [20, 0]), Begin::Opened);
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
        assert_eq!(p.presented(1, [10, 11]), Present::Shown);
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
        // The presents alone do not retire anything: their frames' work is
        // still on the card (frame 1's fence 30 is behind the observed 20).
        assert_eq!(p.presented(1, [20, 0]), Present::Shown);
        assert_eq!(p.presented(2, [20, 0]), Present::Shown);
        assert_eq!(p.retired, 0);
        assert_eq!(p.slots.front().unwrap().frame, 1);
        // A real completion (frame 1's fence 30) lets frame 1 go, and frame 2
        // (fence 20, already reached) follows it, never before.
        assert_eq!(p.begin(4, [30, 0]), Begin::Opened);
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
        p.settle_verified([9, 0]);
        // The settle verified the card's completion: the depth no longer
        // holds the boundary, even though no fence was asked for.
        assert_eq!(p.begin_after_settle(3, [9, 0]), Begin::Opened);
    }

    #[test]
    fn a_settle_that_cannot_verify_the_card_cannot_admit_the_third_frame() {
        // The audit's failure path: the host settled, but the wait could not
        // be set (or was skipped), so the host queues' observed completions
        // do not cover the frames' fences. The settle must not mark a slot
        // done on the strength of the wait alone: at depth two the queue is
        // still occupied and frame three is backpressured.
        let mut p = Pipeline::armed(2);
        p.begin(1, NONE);
        p.sent(1, GRAPHICS, 10, None);
        p.begin(2, NONE);
        p.sent(2, GRAPHICS, 20, None);
        p.settle_verified(NONE);
        assert_eq!(p.frames_in_flight(NONE), 2);
        assert_eq!(p.slots.len(), 2);
        assert_eq!(
            p.begin(3, NONE),
            Begin::Backpressure("the frames in flight are at the depth")
        );
        // A made-up completion is refused outright, as for the other hooks.
        p.settle_verified([u64::MAX; 2]);
        assert_eq!(p.frames_in_flight(NONE), 2);
        assert_eq!(
            p.begin(3, NONE),
            Begin::Backpressure("the frames in flight are at the depth")
        );
        // Only a verified settle (the fences really reached) marks both done,
        // and only then does frame three open.
        p.settle_verified([20, 0]);
        assert_eq!(p.frames_in_flight([20, 0]), 0);
        assert_eq!(p.begin(3, [20, 0]), Begin::Opened);
    }

    #[test]
    fn a_present_that_does_not_move_forward_disarms() {
        let mut p = Pipeline::armed(2);
        p.begin(1, NONE);
        assert_eq!(p.presented(1, NONE), Present::Shown);
        p.begin(2, NONE);
        assert_eq!(p.presented(2, NONE), Present::Shown);
        // The same frame again, or an older one: the machine stops deciding.
        assert_eq!(p.presented(2, NONE), Present::Stale);
        assert!(!p.on());
        assert_eq!(p.begin(3, NONE), Begin::Pass);
        assert_eq!(p.presented(3, NONE), Present::Pass);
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
        // Unset and blank: on by default, at the default depth (the repo's
        // default-on rule, with an opt-out switch).
        for on in [None, Some(""), Some("  ")] {
            assert_eq!(depth_from(on), Some(DEFAULT_DEPTH), "{on:?}");
        }
        // Every way of opting out.
        for off in [Some("0"), Some("off"), Some("false"), Some(" OFF ")] {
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
        p.sent(1, GRAPHICS, 10, None);
        p.begin(2, NONE);
        p.sent(2, GRAPHICS, 20, None);
        let s = p.line_snapshot(1.0, NONE);
        assert_eq!(s.depth, 2);
        // Bookkeeping: neither present was issued yet.
        assert_eq!(s.in_flight, 2);
        // Fence-based: both frames' real fences are behind the observed 0.
        assert_eq!(s.in_flight_real, 2);
        assert_eq!(s.high, 2);
        assert_eq!(s.refused, 0);
        assert_eq!(s.opened, 2);
        // Counters are taken by the snapshot, not read twice.
        let s = p.line_snapshot(1.0, NONE);
        assert_eq!((s.opened, s.retired), (0, 0));
    }

    #[test]
    fn a_present_issued_ahead_does_not_retire_a_frame_whose_fence_is_behind() {
        // The reviewer's regression: a present that is queued (not finished)
        // must not make the frame look done, must stay counted by the depth
        // limit, and the third frame must get backpressure at depth two.
        let mut p = Pipeline::armed(2);
        p.begin(1, NONE);
        p.sent(1, GRAPHICS, 10, None);
        // The present of frame 1 is issued ahead while its fence is behind.
        assert_eq!(p.presented(1, NONE), Present::Shown);
        p.begin(2, NONE);
        p.sent(2, GRAPHICS, 20, None);
        assert_eq!(p.presented(2, NONE), Present::Shown);
        // Both slots are still here and both frames are in flight by their
        // fences, even though both presents were marked.
        assert_eq!(p.slots.len(), 2);
        assert_eq!(p.retired, 0);
        assert_eq!(p.frames_in_flight(NONE), 2);
        assert_eq!(p.slots_awaiting_present(), 0);
        // Depth two is reached: the third frame is backpressured.
        assert_eq!(
            p.begin(3, NONE),
            Begin::Backpressure("the frames in flight are at the depth")
        );
        assert_eq!(p.backpressure, 1);
        // The real completion of frame 1's fence retires frame 1 only; frame
        // 2's fence (20) is still behind, so it stays in flight.
        assert_eq!(p.begin(3, [10, 0]), Begin::Opened);
        assert_eq!(p.retired, 1);
        assert_eq!(p.slots.front().unwrap().frame, 2);
        assert_eq!(p.frames_in_flight([10, 0]), 1);
        // The line's observation retires frame 2 when its graphics fence (20)
        // is reached: completion is the host fences, `[GRAPHICS, COMPUTE]`.
        // (The counter is cumulative since the last line: frame 1 from the
        // boundary above, frame 2 here.)
        let s = p.line_snapshot(1.0, [20, 20]);
        assert_eq!(s.retired, 2);
        assert_eq!(s.in_flight_real, 0);
    }

    #[test]
    fn u64_max_is_never_accepted_as_a_completion() {
        let mut p = Pipeline::armed(2);
        p.begin(1, NONE);
        p.sent(1, GRAPHICS, 10, None);
        // A present that claims every fence is done is recorded as issued, but
        // the made-up completion is refused: the frame stays in flight.
        assert_eq!(p.presented(1, [u64::MAX; 2]), Present::Shown);
        assert_eq!(p.retired, 0);
        assert_eq!(p.refused, 1);
        assert_eq!(p.slots.len(), 1);
        assert_eq!(p.frames_in_flight(NONE), 1);
        // A boundary that claims it too retires nothing and does not open the
        // depth limit: with two frames' fences behind, the third waits.
        p.begin(2, NONE);
        p.sent(2, GRAPHICS, 20, None);
        assert_eq!(p.presented(2, NONE), Present::Shown);
        assert_eq!(
            p.begin(3, [u64::MAX; 2]),
            Begin::Backpressure("the frames in flight are at the depth")
        );
        assert_eq!(p.retired, 0);
        assert_eq!(p.refused, 2);
        assert_eq!(p.slots.len(), 2);
        // The same for the stats line's observation.
        let s = p.line_snapshot(1.0, [u64::MAX; 2]);
        assert_eq!((s.retired, s.refused), (0, 3));
        assert_eq!(s.in_flight_real, 2);
        // Only the real host fences move anything: the graphics fence has
        // reached 20, so frames 1 and 2 (both presented) retire in order.
        assert_eq!(p.begin(4, [20, 0]), Begin::Opened);
        assert_eq!(p.retired, 2);
    }

    #[test]
    fn the_stats_high_water_reports_the_depth_the_queue_reached() {
        let mut p = Pipeline::armed(2);
        p.begin(1, NONE);
        p.sent(1, GRAPHICS, 10, None);
        assert_eq!(p.begin(2, NONE), Begin::Opened);
        p.sent(2, GRAPHICS, 20, None);
        // The frame boundary that backpressures is the one that proves the
        // queue really reached depth two.
        assert!(matches!(p.begin(3, NONE), Begin::Backpressure(_)));
        let s = p.line_snapshot(1.0, NONE);
        assert_eq!(s.in_flight_real, 2);
        assert_eq!(s.high, 2);
    }

    impl Pipeline {
        /// Test shorthand for "a settle verified that nothing a slot has
        /// sent is still on the card" (all frames here are sent nothing).
        fn settled_for_test(&mut self) {
            self.settle_verified(NONE);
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
    /// default run: it needs a card and the switches (`VICTORY_LATE_WAIT=3` or
    /// `VICTORY_RELAY=1`; the frame pipeline itself is on by default at depth
    /// 2, so `VICTORY_FRAME_PIPELINE` must not be `0`).
    #[test]
    #[ignore = "wants VICTORY_LATE_WAIT=3 (or VICTORY_RELAY=1) and a card, and a process of its own"]
    fn a_real_card_submits_with_the_pipeline_armed() {
        if std::env::var("VICTORY_FRAME_PIPELINE").is_ok_and(|v| v == "0") {
            // The switch is opted out in this process: the run-through does
            // not apply (the pure tests above cover the machine itself).
            return;
        }
        assert!(
            on(),
            "the frame pipeline should be armed (on by default; VICTORY_LATE_WAIT=3 or VICTORY_RELAY=1 needed)"
        );
        let Some(host) = super::super::host() else {
            return;
        };
        assert!(
            super::super::late_free_present(),
            "set VICTORY_LATE_WAIT=3 (or VICTORY_RELAY=1) for the frame pipeline's present path"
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
        assert_eq!(presented(1, host.completed_values()), Present::Shown);
        // Frame 2 opens at the frame boundary: frame 1's fence was reached
        // and its present noted, so its slot retired in order.
        let completed = host.completed_values();
        assert_eq!(begin(2, completed), Begin::Opened);
        run();
        settled();
        assert_eq!(presented(2, host.completed_values()), Present::Shown);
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
        assert_eq!(presented(4, NONE), Present::Pass);
    }
}
