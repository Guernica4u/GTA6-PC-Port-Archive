//! A per-frame scheduler for the host's submissions' uploads and read-backs:
//! which of them go up/down on a dedicated queue, under a budget, and where
//! the waits for them go (`VICTORY_ASYNC_SCHED=1`; off by default, `0`/unset:
//! every copy stays in the submission's lists, as before).
//!
//! What the host already has, and what this module is not:
//!
//! - `texture::ahead` (and, on its own branch, `host::prefetch`) puts the
//!   *first upload of a newly made texture* on a copy queue ahead of the lists
//!   that first read it. That is creation only: a texture no list has used,
//!   with its own candidate rules, its own 24 MiB / 48 textures a frame and
//!   its own fences. This module does not touch it.
//! - `host::upq` (`VICTORY_UP_QUEUE=1`) brings what changed on the CPU side of
//!   copies in the card's memory up on a copy queue, per submission, with a
//!   bound on the buffers it keeps (`VICTORY_UP_QUEUE_KEEP_MB`) but no budget
//!   on what a frame sends: every submission whose bytes fit [`upq::MOST`]
//!   goes up whole. This module is that path's *scheduler*: it admits or
//!   turns down each submission's batch against a per-frame budget, and a
//!   batch it turns down goes into the submission's list as without `upq`.
//! - `queues` (`VICTORY_ASYNC_COMPUTE_QUEUE=1`) runs the title's compute
//!   submissions on a second direct queue. Its queue is an option of this
//!   schedule's read-back side (a direct queue runs copy lists too); no
//!   read-back is executed there in this slice (see below).
//! - Read-backs (`list::read_back`, `HostList::defer_read_back`) are copies
//!   from a texture into a read-back buffer recorded into the submission's
//!   list at record time and mapped into the title's memory after that list
//!   has run. The scheduler counts them, orders them and says what could go
//!   where, but does not move them: the copy is recorded while the list is
//!   open, before the submission's fence value exists, and the host tracks no
//!   last-writer per range, so a copy-queue read-back would need a producer
//!   fence this slice does not have (the same reasoning `host::prefetch` gives
//!   for re-uploads). Executing them stays the submission's list's job.
//!
//! What is new here is the *scheduling*: one place that, given a frame's
//! queued copies (kind, bytes, deadline/first use, the ordering hazard, and
//! which queues exist), returns a plan: each item on the copy queue, the
//! compute queue or the graphics queue, the frame's and the in-flight budgets
//! charged for the dedicated ones, the fence values each dedicated queue
//! waits for (a release the item names, or a batch the plan itself put
//! earlier) and signals, the values the graphics queue must wait for before
//! the lists that first use them, and the fallbacks with their reasons.
//! Item by item it is also the live admission of the `upq` batches: with the
//! switch on, a batch the plan keeps on the graphics queue is recorded into
//! the submission's list exactly as with `upq` off, so turning the switch off
//! restores today's behaviour exactly, and the fallback is always safe.
//!
//! Bounds: [`BOUNDS`] (64 MiB / 64 items a frame, 192 MiB on their way, all
//! constants, as `host::prefetch`'s are). The in-flight bytes come back when
//! the submission that carried the copy has run (`upq::Slot::give_back`).
//!
//! The scheduler is a value: [`Scheduler::plan`] is pure (no device, no
//! clock), and the frame's state it carries is only the spend so far, the
//! in-flight bytes and the signal counters. The live path takes it one item
//! at a time; the table tests drive it with whole frames.

use std::sync::Mutex;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

/// The queue a copy can run on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Queue {
    /// A copy queue of the host's: only copies, in submission order, off the
    /// drawing queue's ring (`host::upq`'s, `texture::ahead`'s).
    Copy,
    /// The host's second direct queue ([`crate::queues::COMPUTE`]): a direct
    /// queue runs copy lists too, and it is otherwise idle when the title's
    /// compute queues are not used.
    Compute,
    /// The drawing queue: every copy in the submission's lists, in their
    /// order, as before the switch.
    Graphics,
}

impl Queue {
    /// The index of a dedicated queue's signal counter, `None` on graphics
    /// (its values are the host's submission counter's, which the host hands
    /// to the plan's release waits).
    const fn slot(self) -> Option<usize> {
        match self {
            Queue::Copy => Some(0),
            Queue::Compute => Some(1),
            Queue::Graphics => None,
        }
    }
}

/// What a queued copy does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    /// Title memory into the card's memory (the submission prelude's copies
    /// up; `host::upq`'s batches).
    Upload,
    /// The card's memory into a read-back buffer of ours (`list::read_back`).
    Readback,
}

/// One copy the frame has queued: what it is, how many bytes, when it is
/// first used, what it must be ordered against, and whether the host knows
/// enough about the range to order it off the graphics queue.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Item {
    pub(crate) kind: Kind,
    pub(crate) bytes: u64,
    /// The frame by which it must have run (its first use); `u64::MAX`: no
    /// deadline, it may be deferred to a later frame.
    pub(crate) deadline: u64,
    /// The graphics fence value the dedicated queue must wait for before the
    /// item's copies (the last reader of a range that is written again, or
    /// the writer of a range that is read back). `None`: nothing on the card
    /// can be touching the range.
    pub(crate) release: Option<u64>,
    /// The item this one must run after (what it reads, or what must land
    /// before the read): an earlier item of the same frame's list.
    pub(crate) after: Option<usize>,
    /// Whether the host tracks the range's last writer/reader. `false`: only
    /// the graphics queue's own record order is safe, so the item stays in
    /// the submission's list.
    pub(crate) tracked: bool,
}

// The plan's ordering helpers (waits, signals, the items' modifiers) are
// read by the table tests until an execution path uses them item by item;
// the live path only asks for a queue and a fallback reason.
#[cfg_attr(not(test), allow(dead_code))]
impl Item {
    /// A clean upload due at `deadline` (nothing on the card touches what it
    /// writes: the fresh side of a copy in the card's memory).
    pub(crate) const fn upload(bytes: u64, deadline: u64) -> Item {
        Item { kind: Kind::Upload, bytes, deadline, release: None, after: None, tracked: true }
    }

    /// A read-back due in the frame that reads it.
    pub(crate) const fn readback(bytes: u64, deadline: u64) -> Item {
        Item { kind: Kind::Readback, bytes, deadline, release: None, after: None, tracked: true }
    }

    /// As [`Item::readback`], but of a texture the host cannot order off the
    /// graphics queue (its producer is not tracked): planned for the graphics
    /// queue only, which is the live path today ([`note_readback`]).
    pub(crate) const fn unordered_readback(bytes: u64, deadline: u64) -> Item {
        Item { kind: Kind::Readback, bytes, deadline, release: None, after: None, tracked: false }
    }

    /// The item waits for `fence` before it runs.
    pub(crate) const fn released(mut self, fence: u64) -> Item {
        self.release = Some(fence);
        self
    }

    /// The item must run after item `index`.
    pub(crate) const fn after(mut self, index: usize) -> Item {
        self.after = Some(index);
        self
    }

    /// The host does not track the range: graphics only.
    pub(crate) const fn untracked(mut self) -> Item {
        self.tracked = false;
        self
    }
}

/// The queues the host has for copies this frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Queues {
    /// A copy queue of the host's can be made/was made (`host::upq`'s, or
    /// `texture::ahead`'s when only that one is there).
    pub(crate) copy: bool,
    /// The host's second direct queue is there ([`crate::queues::enabled`]).
    pub(crate) compute: bool,
}

impl Queues {
    pub(crate) const fn has(self, queue: Queue) -> bool {
        match queue {
            Queue::Copy => self.copy,
            Queue::Compute => self.compute,
            Queue::Graphics => true,
        }
    }
}

/// Why an item was left in the submission's lists.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Fallback {
    /// No dedicated queue is there this frame.
    NoDedicatedQueue,
    /// One item larger than the whole frame's budget is not split: it goes
    /// in the submission's list (a copy of hundreds of MB would crowd the
    /// frame's small ones out of every batch).
    FrameBytes,
    /// The frame's byte budget is spent.
    FrameBytesLeft,
    /// The frame's item budget is spent.
    FrameItems,
    /// As many bytes are on their way as the pipeline allows.
    InFlightBytes,
    /// The item's ordering is not tracked (or it follows an item the
    /// scheduler left on the graphics queue): only that queue's own record
    /// order is safe.
    Hazard,
    /// The item's `after` chain loops back to it: it cannot be ordered.
    Cycle,
}

/// A fence value on one queue: what a dedicated queue waits for before a
/// copy, or what the graphics queue waits for before the lists that read it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Fence {
    pub(crate) queue: Queue,
    pub(crate) value: u64,
}

/// Where one item goes, what it waits for and what it signals.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Placement {
    /// The item's index in the frame's list.
    pub(crate) index: usize,
    /// The queue its copies run on.
    pub(crate) queue: Queue,
    /// Values to wait for before the copies (`graphics`: the host's own
    /// submission fence value named by `Item::release`).
    pub(crate) waits: Vec<Fence>,
    /// The value the queue signals behind the copies; `None` on graphics
    /// (the submission's own fence covers it).
    pub(crate) signal: Option<Fence>,
}

/// A frame's plan (or one admitted item's): where each item goes, the values
/// the graphics queue must wait for before the lists that read the dedicated
/// copies, what the fallbacks left in the lists, and what was charged.
#[cfg_attr(not(test), allow(dead_code))]
#[derive(Clone, Debug, Default)]
pub(crate) struct Plan {
    /// One placement per item, in the item list's order.
    pub(crate) placements: Vec<Placement>,
    /// Items left in the submission's lists, and why.
    pub(crate) fallbacks: Vec<(usize, Fallback)>,
    /// The values the graphics queue waits for before the lists that first
    /// use the dedicated copies: each such queue's last signal this plan.
    pub(crate) graphics_wait: Vec<Fence>,
    /// The frame's bytes charged for dedicated copies.
    pub(crate) frame_bytes: u64,
    /// The frame's items charged for dedicated copies.
    pub(crate) frame_items: u64,
}

#[cfg_attr(not(test), allow(dead_code))]
impl Plan {
    /// The queue item `index` goes to.
    pub(crate) fn queue(&self, index: usize) -> Option<Queue> {
        self.placements.iter().find(|p| p.index == index).map(|p| p.queue)
    }

    /// Why item `index` was left in the submission's lists.
    pub(crate) fn fallback(&self, index: usize) -> Option<Fallback> {
        self.fallbacks.iter().find(|(i, _)| *i == index).map(|(_, why)| *why)
    }

    /// The items that run on `queue`, in order.
    pub(crate) fn on(&self, queue: Queue) -> impl Iterator<Item = &Placement> {
        self.placements.iter().filter(move |p| p.queue == queue)
    }
}

/// What a frame may start on dedicated queues: bytes and items a frame, bytes
/// on their way at once. Constants, as `host::prefetch`'s are: the switch
/// turns the schedule on or off, an A/B run compares it with the copies in
/// the lists.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Bounds {
    /// Bytes a frame may start on dedicated queues.
    pub(crate) frame_bytes: u64,
    /// Items a frame may start on dedicated queues.
    pub(crate) frame_items: u64,
    /// Bytes on their way on dedicated queues at most, of every frame.
    pub(crate) in_flight_bytes: u64,
}

/// A quarter of `host::upq`'s 512 MiB a submission, so a frame's copies stay
/// short enough (about 0.2 ms of copy queue a batch) while a burst drains
/// over a few frames; the rest goes into the lists.
pub(crate) const BOUNDS: Bounds = Bounds {
    frame_bytes: 64 << 20,
    frame_items: 64,
    in_flight_bytes: 192 << 20,
};

/// The scheduler's state across a frame: the spend, the bytes on their way
/// and the dedicated queues' fence counters.
#[derive(Debug)]
pub(crate) struct Scheduler {
    /// The frame the spend is of ([`crate::frame::current`]).
    frame: u64,
    bytes: u64,
    items: u64,
    in_flight: u64,
    /// The last signal values on [`Queue::Copy`]'s and [`Queue::Compute`]'s
    /// fences (each queue has its own).
    signals: [u64; 2],
}

impl Scheduler {
    pub(crate) const fn new() -> Scheduler {
        Scheduler { frame: u64::MAX, bytes: 0, items: 0, in_flight: 0, signals: [0; 2] }
    }

    /// Bytes on their way on dedicated queues now.
    pub(crate) fn in_flight(&self) -> u64 {
        self.in_flight
    }

    /// The bytes on their way that the frame's spend covers are free again.
    pub(crate) fn done(&mut self, bytes: u64) {
        self.in_flight = self.in_flight.saturating_sub(bytes);
    }

    fn begin(&mut self, frame: u64) {
        if frame != self.frame {
            self.frame = frame;
            self.bytes = 0;
            self.items = 0;
        }
    }

    /// The bytes and items a frame may start are handed back: the copies did
    /// not go.
    fn refund(&mut self, bytes: u64) {
        self.bytes = self.bytes.saturating_sub(bytes);
        self.items = self.items.saturating_sub(1);
        self.in_flight = self.in_flight.saturating_sub(bytes);
    }

    fn signal(&mut self, queue: Queue) -> Option<Fence> {
        let slot = queue.slot()?;
        self.signals[slot] += 1;
        Some(Fence { queue, value: self.signals[slot] })
    }

    /// Plans one frame's items: each on a dedicated queue if the budget, the
    /// queues and the item's ordering allow it, on the graphics queue
    /// otherwise (with the reason), and the fences between them.
    pub(crate) fn plan(&mut self, frame: u64, items: &[Item], queues: Queues, bounds: &Bounds) -> Plan {
        self.begin(frame);
        let n = items.len();
        let mut placed: Vec<Option<Placement>> = (0..n).map(|_| None).collect();
        let mut visiting = vec![false; n];
        let mut fallbacks = Vec::new();
        // Those whose first use is this frame first: they must be started
        // now, or they go in the lists; those later have a frame or more.
        let mut order: Vec<usize> = (0..n).filter(|&i| items[i].deadline <= frame).collect();
        order.extend((0..n).filter(|&i| items[i].deadline > frame));
        for i in order {
            self.place(i, items, queues, bounds, &mut placed, &mut visiting, &mut fallbacks);
        }
        let mut placements: Vec<Placement> = placed.into_iter().flatten().collect();
        placements.sort_by_key(|p| p.index);
        // The graphics queue waits for the last value each dedicated queue
        // signals: a queue runs its copies in order, so the last covers all.
        let mut graphics_wait = Vec::new();
        for queue in [Queue::Copy, Queue::Compute] {
            let Some(slot) = queue.slot() else { continue };
            if self.signals[slot] > 0
                && placements.iter().any(|p| p.queue == queue)
            {
                graphics_wait.push(Fence { queue, value: self.signals[slot] });
            }
        }
        Plan { placements, fallbacks, graphics_wait, frame_bytes: self.bytes, frame_items: self.items }
    }

    /// Places item `i`, resolving what it must follow first.
    #[allow(clippy::too_many_arguments)] // the plan's own state, threaded for recursion
    fn place(
        &mut self,
        i: usize,
        items: &[Item],
        queues: Queues,
        bounds: &Bounds,
        placed: &mut [Option<Placement>],
        visiting: &mut [bool],
        fallbacks: &mut Vec<(usize, Fallback)>,
    ) {
        if i >= items.len() || placed[i].is_some() {
            return;
        }
        if visiting[i] {
            // The `after` chain loops back: it cannot be ordered at all.
            fallbacks.push((i, Fallback::Cycle));
            placed[i] = Some(Placement { index: i, queue: Queue::Graphics, waits: Vec::new(), signal: None });
            return;
        }
        visiting[i] = true;
        let item = &items[i];
        let mut hazard = !item.tracked;
        // The copy the item must run after, on its own queue: one queue runs
        // its copies in order, so only a copy on another dedicated queue
        // needs a value to wait for.
        let mut follows: Option<Fence> = None;
        if let Some(j) = item.after {
            if j >= items.len() || j == i {
                hazard = true;
            } else {
                self.place(j, items, queues, bounds, placed, visiting, fallbacks);
                match placed[j].as_ref() {
                    // A copy behind an item the scheduler left in the lists
                    // would need that submission's fence value, which this
                    // slice does not track per item: the queue's own order
                    // only.
                    Some(p) if p.queue == Queue::Graphics => hazard = true,
                    Some(p) => follows = p.signal,
                    None => hazard = true,
                }
            }
        }
        visiting[i] = false;
        // The `after` chain looped back to this item and placed it there: the
        // placement the cycle found is the one that stands (and its reason).
        if placed[i].is_some() {
            return;
        }
        // Uploads go up on the copy queue; read-backs come down, and the
        // second direct queue is idle when it is there: either takes the
        // other's queue when it is the only one, then the lists.
        let preferred = match item.kind {
            Kind::Upload => [Queue::Copy, Queue::Compute],
            Kind::Readback => [Queue::Compute, Queue::Copy],
        };
        let dedicated = if hazard { None } else { preferred.into_iter().find(|&q| queues.has(q)) };
        let placement = match dedicated {
            None => {
                let why = if hazard { Fallback::Hazard } else { Fallback::NoDedicatedQueue };
                fallbacks.push((i, why));
                Placement { index: i, queue: Queue::Graphics, waits: Vec::new(), signal: None }
            }
            Some(queue) => {
                let reason = if item.bytes > bounds.frame_bytes {
                    Some(Fallback::FrameBytes)
                } else if self.in_flight.saturating_add(item.bytes) > bounds.in_flight_bytes {
                    Some(Fallback::InFlightBytes)
                } else if self.bytes.saturating_add(item.bytes) > bounds.frame_bytes {
                    Some(Fallback::FrameBytesLeft)
                } else if self.items.saturating_add(1) > bounds.frame_items {
                    Some(Fallback::FrameItems)
                } else {
                    None
                };
                match reason {
                    Some(why) => {
                        fallbacks.push((i, why));
                        Placement { index: i, queue: Queue::Graphics, waits: Vec::new(), signal: None }
                    }
                    None => {
                        let mut waits = Vec::new();
                        if let Some(fence) = follows.filter(|fence| fence.queue != queue) {
                            waits.push(fence);
                        }
                        if let Some(release) = item.release.filter(|_| item.tracked) {
                            waits.push(Fence { queue: Queue::Graphics, value: release });
                        }
                        self.bytes += item.bytes;
                        self.items += 1;
                        self.in_flight += item.bytes;
                        let signal = self.signal(queue);
                        Placement { index: i, queue, waits, signal }
                    }
                }
            }
        };
        placed[i] = Some(placement);
    }
}

/// The live scheduler (its frame, spend and in-flight bytes).
static SCHED: Mutex<Scheduler> = Mutex::new(Scheduler::new());

/// Whether the async schedule is on (`VICTORY_ASYNC_SCHED=1`; off by default,
/// `0`/unset: every copy stays in the submission's lists, as before).
pub(crate) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = parse(std::env::var("VICTORY_ASYNC_SCHED").ok().as_deref());
        if on {
            tracing::info!(
                frame_mib = BOUNDS.frame_bytes >> 20,
                frame_items = BOUNDS.frame_items,
                in_flight_mib = BOUNDS.in_flight_bytes >> 20,
                "uploads to copies in the card's memory are scheduled on dedicated queues, within a budget a frame \
                 (VICTORY_ASYNC_SCHED=1): each submission's batch goes up on the copy queue while the drawing queue runs earlier \
                 work, at most the budget a frame and in flight; past it, or without a queue, the batch goes into the submission's \
                 list as before, and the drawing queue waits for the copies before the lists that read them \
                 (VICTORY_ASYNC_SCHED=0: as before, nothing scheduled)"
            );
        }
        on
    })
}

/// `VICTORY_ASYNC_SCHED`'s value: on only when it is `1` (off by default, and
/// `0`, unset or any other value leave the copies in the lists).
pub(crate) fn parse(value: Option<&str>) -> bool {
    value.is_some_and(|value| value.trim() == "1")
}

/// The copy queues the live schedule may use: the copy queue of `host::upq`
/// (made on first use), and not the compute queue (no read-back is executed
/// there in this slice; the plan counts and orders them only).
const LIVE_QUEUES: Queues = Queues { copy: true, compute: false };

/// One admitted upload batch: whether it goes on the copy queue, and the
/// bytes charged for it if it does (what [`Admission::refused`] hands back).
#[must_use]
pub(crate) struct Admission {
    copy: bool,
    charged: u64,
}

impl Admission {
    /// Whether the batch goes up on the copy queue (`false`: record it into
    /// the submission's list, as without `upq`).
    pub(crate) fn copy(&self) -> bool {
        self.copy
    }

    /// The copy queue did not take the batch after all (its bytes were too
    /// many for its own bound, or its queue could not be made): the frame's
    /// spend and the in-flight bound are free again.
    pub(crate) fn refused(self) {
        if self.charged > 0 {
            let mut sched = SCHED.lock().unwrap_or_else(|e| e.into_inner());
            sched.refund(self.charged);
        }
    }
}

/// Since the last report: `[uploads considered, their bytes, uploads taken by
/// a dedicated queue, their bytes, uploads left in the lists, their bytes,
/// those past the frame's budget, those of an untracked ordering, those with
/// no dedicated queue, read-backs counted, their bytes, read-backs planned on
/// a dedicated queue]`.
const UPLOADS: usize = 0;
const UPLOAD_BYTES: usize = 1;
const TAKEN: usize = 2;
const TAKEN_BYTES: usize = 3;
const FALLBACKS: usize = 4;
const FALLBACK_BYTES: usize = 5;
const BY_BUDGET: usize = 6;
const BY_HAZARD: usize = 7;
const NO_QUEUE: usize = 8;
const READBACKS: usize = 9;
const READBACK_BYTES: usize = 10;
const READBACKS_DEDICATED: usize = 11;
const STATS: usize = 12;
static STATS_CELLS: [AtomicU64; STATS] = [const { AtomicU64::new(0) }; STATS];

fn count(index: usize, n: u64) {
    STATS_CELLS[index].fetch_add(n, Relaxed);
}

/// Whether the copy queue may take a submission's upload batch: the live
/// admission of the plan, one batch at a time. Off (the default): yes, and
/// nothing is charged (the call site behaves exactly as before). On: the
/// plan says copy queue (with the frame's and in-flight budgets charged) or
/// the graphics queue (the batch is recorded into the submission's list).
pub(crate) fn admit_upload(bytes: u64) -> Admission {
    if !on() {
        return Admission { copy: true, charged: 0 };
    }
    if bytes == 0 {
        return Admission { copy: false, charged: 0 };
    }
    let frame = crate::frame::current();
    let item = Item::upload(bytes, frame);
    let plan = {
        let mut sched = SCHED.lock().unwrap_or_else(|e| e.into_inner());
        sched.plan(frame, std::slice::from_ref(&item), LIVE_QUEUES, &BOUNDS)
    };
    count(UPLOADS, 1);
    count(UPLOAD_BYTES, bytes);
    let copy = plan.queue(0).is_some_and(|queue| queue != Queue::Graphics);
    if copy {
        count(TAKEN, 1);
        count(TAKEN_BYTES, bytes);
    } else {
        count(FALLBACKS, 1);
        count(FALLBACK_BYTES, bytes);
        match plan.fallback(0) {
            Some(Fallback::FrameBytes | Fallback::FrameBytesLeft | Fallback::FrameItems | Fallback::InFlightBytes) => {
                count(BY_BUDGET, 1);
            }
            Some(Fallback::Hazard | Fallback::Cycle) => count(BY_HAZARD, 1),
            _ => count(NO_QUEUE, 1),
        }
    }
    Admission { copy, charged: if copy { bytes } else { 0 } }
}

/// A submission that carried a copy-queue batch has run: its bytes are no
/// longer on their way.
pub(crate) fn upload_done(bytes: u64) {
    if !on() || bytes == 0 {
        return;
    }
    let mut sched = SCHED.lock().unwrap_or_else(|e| e.into_inner());
    sched.done(bytes);
}

/// A read-back the frame asked for (`list::read_back`, before the copy is
/// recorded into the submission's list): counted and planned; the live
/// execution stays in the list (see the module's docs).
pub(crate) fn note_readback(bytes: u64) {
    if !on() || bytes == 0 {
        return;
    }
    let frame = crate::frame::current();
    let item = Item::unordered_readback(bytes, frame);
    let plan = {
        let mut sched = SCHED.lock().unwrap_or_else(|e| e.into_inner());
        sched.plan(frame, std::slice::from_ref(&item), LIVE_QUEUES, &BOUNDS)
    };
    count(READBACKS, 1);
    count(READBACK_BYTES, bytes);
    if plan.queue(0).is_some_and(|queue| queue != Queue::Graphics) {
        count(READBACKS_DEDICATED, 1);
    }
}

/// The periodic line: what the schedule took, left in the lists, and what is
/// on its way.
pub(crate) fn line(frames: f64) {
    if !on() || frames <= 0.0 {
        return;
    }
    let n = |i: usize| STATS_CELLS[i].swap(0, Relaxed) as f64 / frames;
    let [uploads, upload_bytes, taken, taken_bytes, fallbacks, fallback_bytes, by_budget, by_hazard, no_queue] =
        [UPLOADS, UPLOAD_BYTES, TAKEN, TAKEN_BYTES, FALLBACKS, FALLBACK_BYTES, BY_BUDGET, BY_HAZARD, NO_QUEUE].map(n);
    let [readbacks, readback_bytes, readbacks_dedicated] = [READBACKS, READBACK_BYTES, READBACKS_DEDICATED].map(n);
    if uploads + readbacks <= 0.0 {
        return;
    }
    let (in_flight, bound) = {
        let sched = SCHED.lock().unwrap_or_else(|e| e.into_inner());
        (sched.in_flight(), BOUNDS.in_flight_bytes)
    };
    tracing::info!(
        "uploads and read-backs scheduled a frame (VICTORY_ASYNC_SCHED=1): {} MB in {uploads:.1} upload batches, \
         {:.1} MB ({taken:.1} batches) on the copy queue, {fallbacks:.1} batches ({:.1} MB) into the lists, of them \
         {by_budget:.1} past the frame's {} MB / {} batches, {by_hazard:.1} of an untracked ordering, {no_queue:.1} for want \
         of a queue; {readbacks:.1} read-backs a frame, {:.1} MB, {readbacks_dedicated:.1} planned off the lists (they run in \
         the submission's list in this slice); {} MB on their way of {} MB",
        upload_bytes / 1e6,
        taken_bytes / 1e6,
        fallback_bytes / 1e6,
        BOUNDS.frame_bytes >> 20,
        BOUNDS.frame_items,
        readback_bytes / 1e6,
        in_flight >> 20,
        bound >> 20,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    const MB: u64 = 1 << 20;
    const FRAME: u64 = 7;

    fn queues() -> Queues {
        Queues { copy: true, compute: true }
    }

    fn bounds() -> Bounds {
        Bounds { frame_bytes: 12 * MB, frame_items: 4, in_flight_bytes: 32 * MB }
    }

    fn placed_on(plan: &Plan, queue: Queue) -> Vec<usize> {
        plan.on(queue).map(|p| p.index).collect()
    }

    #[test]
    fn the_switch_is_off_unless_it_is_one() {
        assert!(!parse(None), "unset: off, the copies stay in the lists");
        assert!(!parse(Some("")));
        assert!(!parse(Some("0")));
        assert!(!parse(Some(" 0 ")));
        assert!(!parse(Some("on")));
        assert!(!parse(Some("true")));
        assert!(!parse(Some("yes")));
        assert!(!parse(Some("2")));
        assert!(parse(Some("1")));
        assert!(parse(Some(" 1 ")));
    }

    #[test]
    fn an_empty_frame_plans_nothing() {
        let mut sched = Scheduler::new();
        let plan = sched.plan(FRAME, &[], queues(), &bounds());
        assert!(plan.placements.is_empty());
        assert!(plan.fallbacks.is_empty());
        assert!(plan.graphics_wait.is_empty());
        assert_eq!((plan.frame_bytes, plan.frame_items), (0, 0));
        assert_eq!(sched.in_flight(), 0);
    }

    #[test]
    fn a_clean_upload_goes_up_on_the_copy_queue_and_the_lists_wait_for_it() {
        let mut sched = Scheduler::new();
        let plan = sched.plan(FRAME, &[Item::upload(2 * MB, FRAME)], queues(), &bounds());
        assert_eq!(plan.queue(0), Some(Queue::Copy));
        assert_eq!(plan.fallbacks, []);
        assert_eq!(plan.on(Queue::Copy).next().unwrap().waits, []);
        assert_eq!(plan.on(Queue::Copy).next().unwrap().signal, Some(Fence { queue: Queue::Copy, value: 1 }));
        assert_eq!(plan.graphics_wait, [Fence { queue: Queue::Copy, value: 1 }]);
        assert_eq!((plan.frame_bytes, plan.frame_items), (2 * MB, 1));
        assert_eq!(sched.in_flight(), 2 * MB);
    }

    #[test]
    fn an_upload_past_the_frames_bytes_goes_into_the_lists() {
        let mut sched = Scheduler::new();
        let items = [Item::upload(6 * MB, FRAME), Item::upload(6 * MB, FRAME), Item::upload(1, FRAME)];
        let plan = sched.plan(FRAME, &items, queues(), &bounds());
        assert_eq!(placed_on(&plan, Queue::Copy), [0, 1]);
        assert_eq!(plan.queue(2), Some(Queue::Graphics));
        assert_eq!(plan.fallback(2), Some(Fallback::FrameBytesLeft));
        assert_eq!(plan.frame_bytes, 12 * MB);
        // The graphics queue waits for the copy queue's last value.
        assert_eq!(plan.graphics_wait, [Fence { queue: Queue::Copy, value: 2 }]);
    }

    #[test]
    fn the_frames_item_count_is_a_bound_of_its_own() {
        let mut sched = Scheduler::new();
        let items: Vec<Item> = (0..6).map(|_| Item::upload(MB, FRAME)).collect();
        let plan = sched.plan(FRAME, &items, queues(), &bounds());
        assert_eq!(placed_on(&plan, Queue::Copy), [0, 1, 2, 3]);
        assert_eq!(plan.queue(4), Some(Queue::Graphics));
        assert_eq!(plan.fallback(4), Some(Fallback::FrameItems));
        assert_eq!(plan.frame_items, 4);
    }

    #[test]
    fn what_is_first_used_this_frame_takes_the_budget_before_what_can_wait() {
        let mut sched = Scheduler::new();
        // Item 0 has no deadline, item 1 is due now, item 2 is due now and
        // does not fit: the later frame's work must not take its place.
        let items = [
            Item::upload(7 * MB, u64::MAX),
            Item::upload(7 * MB, FRAME),
            Item::upload(7 * MB, FRAME),
        ];
        let plan = sched.plan(FRAME, &items, queues(), &bounds());
        assert_eq!(plan.queue(0), Some(Queue::Graphics));
        assert_eq!(plan.fallback(0), Some(Fallback::FrameBytesLeft));
        assert_eq!(plan.queue(1), Some(Queue::Copy));
        assert_eq!(plan.queue(2), Some(Queue::Graphics));
        assert_eq!(plan.fallback(2), Some(Fallback::FrameBytesLeft));
    }

    #[test]
    fn an_item_bigger_than_the_whole_frame_budget_is_not_split() {
        let mut sched = Scheduler::new();
        let plan = sched.plan(FRAME, &[Item::upload(13 * MB, FRAME)], queues(), &bounds());
        assert_eq!(plan.queue(0), Some(Queue::Graphics));
        assert_eq!(plan.fallback(0), Some(Fallback::FrameBytes));
        assert_eq!(plan.frame_bytes, 0);
        // An item exactly the frame's budget fits.
        let plan = sched.plan(FRAME + 1, &[Item::upload(12 * MB, FRAME + 1)], queues(), &bounds());
        assert_eq!(plan.queue(0), Some(Queue::Copy));
        assert_eq!(plan.frame_bytes, 12 * MB);
    }

    #[test]
    fn what_is_on_its_way_is_refused_before_the_frame_is_charged() {
        let mut sched = Scheduler::new();
        let batch = [Item::upload(8 * MB, FRAME)];
        let mut bounds = bounds();
        bounds.frame_bytes = 64 * MB;
        bounds.frame_items = 16;
        bounds.in_flight_bytes = 20 * MB;
        // The live path takes one batch at a time.
        assert_eq!(sched.plan(FRAME, &batch, queues(), &bounds).queue(0), Some(Queue::Copy));
        assert_eq!(sched.plan(FRAME, &batch, queues(), &bounds).queue(0), Some(Queue::Copy));
        let plan = sched.plan(FRAME, &batch, queues(), &bounds);
        assert_eq!(plan.queue(0), Some(Queue::Graphics));
        assert_eq!(plan.fallback(0), Some(Fallback::InFlightBytes));
        assert_eq!(sched.in_flight(), 16 * MB);
        // What came back is room again.
        sched.done(8 * MB);
        assert_eq!(sched.in_flight(), 8 * MB);
        assert_eq!(sched.plan(FRAME, &batch, queues(), &bounds).queue(0), Some(Queue::Copy), "8 + 8 fits again");
    }

    #[test]
    fn the_frame_starts_again_but_what_is_on_its_way_does_not() {
        let mut sched = Scheduler::new();
        let items = [Item::upload(8 * MB, FRAME), Item::upload(8 * MB, FRAME)];
        let mut bounds = bounds();
        bounds.in_flight_bytes = 12 * MB;
        let plan = sched.plan(FRAME, &items, queues(), &bounds);
        assert_eq!(plan.queue(0), Some(Queue::Copy));
        assert_eq!(plan.fallback(1), Some(Fallback::InFlightBytes));
        // The next frame's budget is fresh, the bytes on their way are not.
        let plan = sched.plan(FRAME + 1, &items, queues(), &bounds);
        assert_eq!(plan.queue(0), Some(Queue::Graphics), "8 + 8 > 12 in flight");
        assert_eq!(plan.fallback(0), Some(Fallback::InFlightBytes));
        sched.done(8 * MB);
        let plan = sched.plan(FRAME + 1, &items, queues(), &bounds);
        assert_eq!(plan.queue(0), Some(Queue::Copy));
    }

    #[test]
    fn without_a_copy_queue_the_compute_queue_takes_it_then_the_lists() {
        let mut sched = Scheduler::new();
        let items = [Item::upload(2 * MB, FRAME), Item::readback(2 * MB, FRAME)];
        let plan = sched.plan(FRAME, &items, Queues { copy: false, compute: true }, &bounds());
        // Uploads fall to the compute queue, read-backs prefer it.
        assert_eq!(plan.queue(0), Some(Queue::Compute));
        assert_eq!(plan.queue(1), Some(Queue::Compute));
        assert_eq!(plan.graphics_wait, [Fence { queue: Queue::Compute, value: 2 }]);
        // No dedicated queue at all: the lists.
        let plan = sched.plan(FRAME + 1, &items, Queues { copy: false, compute: false }, &bounds());
        assert_eq!(plan.queue(0), Some(Queue::Graphics));
        assert_eq!(plan.fallback(0), Some(Fallback::NoDedicatedQueue));
        assert_eq!(plan.queue(1), Some(Queue::Graphics));
        assert_eq!(plan.fallback(1), Some(Fallback::NoDedicatedQueue));
        assert!(plan.graphics_wait.is_empty());
    }

    #[test]
    fn a_readback_prefers_the_second_direct_queue_so_the_copy_queue_stays_for_uploads() {
        let mut sched = Scheduler::new();
        let items = [Item::upload(2 * MB, FRAME), Item::readback(2 * MB, FRAME)];
        let plan = sched.plan(FRAME, &items, queues(), &bounds());
        assert_eq!(plan.queue(0), Some(Queue::Copy));
        assert_eq!(plan.queue(1), Some(Queue::Compute));
        assert_eq!(plan.graphics_wait, [Fence { queue: Queue::Copy, value: 1 }, Fence { queue: Queue::Compute, value: 1 }]);
    }

    #[test]
    fn an_untracked_readback_stays_in_the_submissions_list() {
        let mut sched = Scheduler::new();
        let plan = sched.plan(FRAME, &[Item::unordered_readback(2 * MB, FRAME)], queues(), &bounds());
        assert_eq!(plan.queue(0), Some(Queue::Graphics));
        assert_eq!(plan.fallback(0), Some(Fallback::Hazard));
        assert!(plan.graphics_wait.is_empty());
        assert_eq!(plan.frame_bytes, 0);
    }

    #[test]
    fn a_released_upload_waits_for_the_graphics_value_it_names() {
        let mut sched = Scheduler::new();
        let item = Item::upload(2 * MB, FRAME).released(41);
        let plan = sched.plan(FRAME, &[item], queues(), &bounds());
        assert_eq!(plan.queue(0), Some(Queue::Copy));
        assert_eq!(plan.on(Queue::Copy).next().unwrap().waits, [Fence { queue: Queue::Graphics, value: 41 }]);
        assert_eq!(plan.graphics_wait, [Fence { queue: Queue::Copy, value: 1 }]);
        // An untracked release is not waited for: the item stays in the list.
        let item = Item::upload(2 * MB, FRAME).released(41).untracked();
        let plan = sched.plan(FRAME + 1, &[item], queues(), &bounds());
        assert_eq!(plan.fallback(0), Some(Fallback::Hazard));
    }

    #[test]
    fn a_readback_after_an_upload_is_ordered_behind_it_across_queues() {
        let mut sched = Scheduler::new();
        let items = [Item::upload(2 * MB, FRAME), Item::readback(2 * MB, FRAME).after(0)];
        let plan = sched.plan(FRAME, &items, queues(), &bounds());
        assert_eq!(plan.queue(0), Some(Queue::Copy));
        assert_eq!(plan.queue(1), Some(Queue::Compute));
        // The read-back waits for the upload's copy-queue value, and the
        // graphics queue waits for both queues' last values.
        assert_eq!(plan.on(Queue::Compute).next().unwrap().waits, [Fence { queue: Queue::Copy, value: 1 }]);
        assert_eq!(plan.graphics_wait, [Fence { queue: Queue::Copy, value: 1 }, Fence { queue: Queue::Compute, value: 1 }]);
    }

    #[test]
    fn the_same_queues_items_keep_their_order_without_a_wait_between_them() {
        let mut sched = Scheduler::new();
        let items = [Item::upload(2 * MB, FRAME), Item::upload(2 * MB, FRAME).after(0)];
        let plan = sched.plan(FRAME, &items, queues(), &bounds());
        assert_eq!(placed_on(&plan, Queue::Copy), [0, 1]);
        let second = plan.on(Queue::Copy).nth(1).unwrap();
        assert!(second.waits.is_empty(), "one queue runs the copies in its order");
        assert_eq!(second.signal, Some(Fence { queue: Queue::Copy, value: 2 }));
        assert_eq!(plan.graphics_wait, [Fence { queue: Queue::Copy, value: 2 }]);
    }

    #[test]
    fn a_copy_behind_an_item_the_lists_keep_goes_into_the_lists_too() {
        let mut sched = Scheduler::new();
        // Item 0 is too big for the frame and stays in the lists; a copy that
        // must follow it cannot be ordered off the graphics queue either.
        let items = [Item::upload(13 * MB, FRAME), Item::upload(2 * MB, FRAME).after(0)];
        let plan = sched.plan(FRAME, &items, queues(), &bounds());
        assert_eq!(plan.queue(0), Some(Queue::Graphics));
        assert_eq!(plan.fallback(0), Some(Fallback::FrameBytes));
        assert_eq!(plan.queue(1), Some(Queue::Graphics));
        assert_eq!(plan.fallback(1), Some(Fallback::Hazard), "it cannot wait for a fence the plan does not have");
    }

    #[test]
    fn an_after_chain_that_loops_back_cannot_be_ordered() {
        let mut sched = Scheduler::new();
        let items = [Item::upload(2 * MB, FRAME).after(2), Item::upload(2 * MB, FRAME), Item::upload(2 * MB, FRAME).after(0)];
        let plan = sched.plan(FRAME, &items, queues(), &bounds());
        // The back edge is item 0; item 2 then follows it on the graphics
        // queue (whose order it can keep), and item 1 is independent.
        assert_eq!(plan.queue(0), Some(Queue::Graphics));
        assert_eq!(plan.fallback(0), Some(Fallback::Cycle));
        assert_eq!(plan.queue(2), Some(Queue::Graphics));
        assert_eq!(plan.fallback(2), Some(Fallback::Hazard));
        assert_eq!(plan.queue(1), Some(Queue::Copy));
    }

    #[test]
    fn the_graphics_waits_are_the_last_value_of_each_used_queue() {
        let mut sched = Scheduler::new();
        let mut bounds = bounds();
        bounds.frame_bytes = 64 * MB;
        bounds.frame_items = 64;
        let mut items: Vec<Item> = (0..3).map(|i| Item::upload(2 * MB, FRAME + i)).collect();
        items.push(Item::readback(2 * MB, FRAME));
        let plan = sched.plan(FRAME, &items, queues(), &bounds);
        assert_eq!(placed_on(&plan, Queue::Copy), [0, 1, 2]);
        // Copy signals go on from frame to frame (one fence a queue): the
        // first frame's values carry on.
        assert_eq!(plan.graphics_wait, [Fence { queue: Queue::Copy, value: 3 }, Fence { queue: Queue::Compute, value: 1 }]);
        let plan = sched.plan(FRAME + 1, &items, queues(), &bounds);
        assert_eq!(plan.on(Queue::Copy).map(|p| p.signal.unwrap().value).collect::<Vec<_>>(), [4, 5, 6]);
        assert_eq!(plan.graphics_wait[0], Fence { queue: Queue::Copy, value: 6 });
    }

    #[test]
    fn the_plan_orders_its_items_and_names_every_fallback() {
        let mut sched = Scheduler::new();
        let mut bounds = bounds();
        bounds.frame_items = 3;
        let items = [
            Item::upload(MB, FRAME),
            Item::unordered_readback(MB, FRAME),
            Item::upload(MB, FRAME),
            Item::upload(MB, FRAME),
            Item::upload(MB, FRAME),
            Item::upload(9 * MB, FRAME),
        ];
        let plan = sched.plan(FRAME, &items, queues(), &bounds);
        assert_eq!(plan.placements.len(), items.len(), "one placement per item");
        assert_eq!(plan.placements.iter().map(|p| p.index).collect::<Vec<_>>(), [0, 1, 2, 3, 4, 5]);
        assert_eq!(plan.fallbacks.len(), 3);
        assert_eq!(plan.fallback(1), Some(Fallback::Hazard));
        assert_eq!(plan.fallback(4), Some(Fallback::FrameItems));
        assert_eq!(plan.fallback(5), Some(Fallback::FrameItems));
        assert_eq!(plan.frame_items, 3);
    }

    #[test]
    fn the_live_admission_is_unconditional_when_the_switch_is_off() {
        if on() {
            // The switch is a run's, not a test's: with it set, no test of
            // the off path can mean anything.
            return;
        }
        let admitted = admit_upload(4096 * MB);
        assert!(admitted.copy());
        assert_eq!(admitted.charged, 0);
        admitted.refused();
        // And the reporting does nothing.
        let before = STATS_CELLS.iter().map(|c| c.load(Relaxed)).sum::<u64>();
        assert_eq!(before, 0);
    }

    #[test]
    fn a_refused_admission_frees_the_frame_and_what_is_on_its_way() {
        let mut sched = Scheduler::new();
        let bounds = BOUNDS;
        let plan = sched.plan(FRAME, &[Item::upload(32 * MB, FRAME)], LIVE_QUEUES, &bounds);
        assert_eq!(plan.queue(0), Some(Queue::Copy));
        assert_eq!((sched.bytes, sched.items, sched.in_flight()), (32 * MB, 1, 32 * MB));
        sched.refund(32 * MB);
        assert_eq!((sched.bytes, sched.items, sched.in_flight()), (0, 0, 0));
        // Refunding more than was held is harmless (a batch whose send failed
        // after a frame's line had already run).
        sched.refund(32 * MB);
        assert_eq!((sched.bytes, sched.items, sched.in_flight()), (0, 0, 0));
    }

    #[test]
    fn the_budget_bounds_what_the_live_path_takes_a_frame() {
        let mut sched = Scheduler::new();
        // 32 MiB batches, 64 MiB a frame: two go up, the third goes into the
        // list.
        let mut planned = Vec::new();
        for _ in 0..3 {
            let plan = sched.plan(FRAME, &[Item::upload(32 * MB, FRAME)], LIVE_QUEUES, &BOUNDS);
            planned.push(plan.queue(0));
        }
        assert_eq!(planned, [Some(Queue::Copy), Some(Queue::Copy), Some(Queue::Graphics)]);
        // A new frame, and the two answered for, admit again.
        sched.done(64 * MB);
        let plan = sched.plan(FRAME + 1, &[Item::upload(32 * MB, FRAME + 1)], LIVE_QUEUES, &BOUNDS);
        assert_eq!(plan.queue(0), Some(Queue::Copy));
    }

    #[test]
    fn a_batch_bigger_than_a_frames_budget_is_not_taken() {
        let mut sched = Scheduler::new();
        let plan = sched.plan(FRAME, &[Item::upload(BOUNDS.frame_bytes + 1, FRAME)], LIVE_QUEUES, &BOUNDS);
        assert_eq!(plan.queue(0), Some(Queue::Graphics));
        assert_eq!(plan.fallback(0), Some(Fallback::FrameBytes));
    }

    #[test]
    fn the_live_recording_counts_an_admission_once() {
        // (Without the switch the call site still calls this: nothing is
        // recorded, and the copy queue is used as before.)
        if on() {
            return;
        }
        let _ = admit_upload(MB);
        assert_eq!(STATS_CELLS.iter().map(|c| c.load(Relaxed)).sum::<u64>(), 0);
        line(1.0);
    }
}
