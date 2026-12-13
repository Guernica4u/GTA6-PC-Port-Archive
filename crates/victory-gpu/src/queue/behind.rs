//! Submissions prepared and sent by a thread of ours, in order, instead of by
//! the thread of the title that submits them (`VICTORY_ASYNC_SUBMIT=1`).
//!
//! The idea and the argument are fxceless/victory-fork's, commit f85101b6
//! (GPL-3.0-or-later, as this): a profile had the title's render thread inside
//! `queue::execute` for 202 of 292 ms of a frame while its recording threads
//! and the card stood idle, and the title does nothing with the result of that
//! work: it only has to be done before the lists run, in order. (Here, at
//! 77-79 ms a frame: 58 ms of it in the submit calls, the card idle for 37 ms
//! behind them.) What differs from that commit: one line for all queues, kept
//! in the order of the title's calls; the present stands in it too; nobody but
//! our thread runs what is in it.
//!
//! With the switch a submission's lists are taken from the title's lists (as
//! they are for every flight, `crate::list::detach`) and put in the [`Lane`],
//! with what they wait for, the queues' fence waits and signals, and the
//! presents. [`Lane::serve`], on a thread of ours, takes from it whatever is
//! free to run, the oldest first; within a queue the order is the title's,
//! always. What tells the title that work is done (fence values,
//! bottom-of-pipe writes) is told by the flights as before, when the card has
//! run them: later than the title's call by more than before, never earlier.
//!
//! What the title may do between its submit call and the moment our thread
//! prepares the lists, and why that is all right:
//!
//! - Reset or release the lists and allocators: their host sides, upload
//!   memory and draw state were taken out of them.
//! - Write upload memory, descriptors, constants for later lists: those of
//!   lists submitted are the card's to read until a fence behind them is
//!   reached, on the console as here; no fence behind them is reached before
//!   the lists have run ([`signal`] goes into the line behind them).
//! - Signal, wait, present on the queue: in the line behind them.
//! - Write a fence or a value in memory by the CPU: at once; our thread looks
//!   at what it stands at again ([`wake`], and every millisecond).
//! - Map pages (`CopyPageMappingsBatchX`): at once, as before, where the lists
//!   on the card may be reading them too; the bytes of uploads were read when
//!   the lists were recorded.
//! - Ask for something that has to see earlier submissions done (a read-back,
//!   a fence waited for without an event): [`drain`] first.
//! - Release a texture or a view's memory: what is retired waits for what is
//!   in the line too ([`queued`]).
//!
//! The line is bounded: a present returns when the one before it was shown
//! ([`frames_most`]), and a submission when at most [`runs_most`] are in the
//! line.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::{Acquire, Relaxed, SeqCst}};
use std::sync::{Condvar, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

use super::This;

/// One thing in the line: what it stands at, if it does, and what it does.
pub(super) trait Work: Send {
    /// What has to be met before it goes.
    type Ask;
    fn ask(&self) -> Option<Self::Ask>;
    /// Whether there is anything to meet before it goes, without making the
    /// snapshot [`ask`](Self::ask) returns: a snapshot may take ownership
    /// (a fence, a translation's recordings), which a check does not need.
    fn has_ask(&self) -> bool {
        self.ask().is_some()
    }
    fn met(ask: &Self::Ask) -> bool;
    /// Lightweight poll check used while spinning/waiting on `STOOD_VALUE`:
    /// defaults to [`Work::met`], overridden by [`Job`] to skip re-locking
    /// `host::LINE` while `host::line_write_gen()` is unchanged.
    fn met_fast(ask: &Self::Ask) -> bool {
        Self::met(ask)
    }
    /// Whether it is a present: everything before it goes first, met or not.
    fn shows(&self) -> bool;
    /// Whether it is a lightweight fence signal that does not launch GPU work.
    fn is_signal(&self) -> bool {
        false
    }
    /// Whether it is a submission.
    fn runs(&self) -> bool;
    /// Whether it stands for other work, which takes its place in the line
    /// once it is free to go ([`Work::unfold`]).
    fn folded(&self) -> bool {
        false
    }
    fn unfold(self) -> Vec<Self>
    where
        Self: Sized,
    {
        vec![self]
    }
    /// Told just before [`Work::unfold`], with the line's lock not held: what
    /// this stands for is let go of by whoever looks at it ahead of its turn
    /// (`crate::host::prep`), which may take until that is done.
    fn before_unfold(&self) {}
    /// Waits until a folded one is free to go.
    fn settle(_: &Self::Ask) {}
    /// Takes `next`, what its queue was given behind it, along to be done with
    /// it; or gives it back. Whether it is a submission that was taken.
    fn take_along(&mut self, next: Self) -> Result<bool, Self>
    where
        Self: Sized,
    {
        Err(next)
    }
    /// Taking along behind a submission ended before [`Work::take_along`]
    /// was asked: its queue had nothing more in the line (`untranslated`
    /// false), or what came next was lists still being translated.
    fn along_ended(_untranslated: bool) {}
    /// Whether this, refused by [`Work::take_along`], is a wait that work of
    /// another queue already in the line may meet ([`Work::meets`]): the
    /// line then looks for it ([`Lane::borrow_plan`]).
    fn borrows(&self) -> bool {
        false
    }
    /// Whether this submission, done before the wait `wait`, meets it.
    fn meets(&self, _wait: &Self) -> bool {
        false
    }
    /// Whether ready heads of other title queues may be coalesced into the
    /// same host submission when all title queues target one host queue.
    fn join_cross_queue() -> bool {
        false
    }
    /// Whether the other queue's entries up to the one that meets a refused
    /// wait are taken along before it (`VICTORY_JOIN_BORROW`); without it
    /// the line only says what it found ([`Work::borrow_seen`]).
    fn borrow_on() -> bool {
        false
    }
    /// A wait of `queue` ended a taking along; `writer`: the other queue
    /// whose `count`-th entry in the line meets it, if one does.
    fn borrow_seen(_queue: usize, _wait: &Self, _writer: Option<(usize, usize)>) {}
    /// Called just before executing a `Run`/`Joined` entry when the immediate
    /// next entry in the line is a `Present`, so the host send stage can wait
    /// briefly to coalesce the trailing `present_copy` into this submission.
    fn followed_by_present() {}
    /// [`Work::take_along`] is asked for another queue's entries
    /// (`on`), or no longer: what it refuses meanwhile is not what ended
    /// the taking along.
    fn borrowing(_on: bool) {}
    /// What came of taking another queue's entries along for a refused wait:
    /// whether the wait was taken after them.
    fn borrow_done(_taken: bool) {}
    /// Does it. `forced`: its wait was not met.
    fn go(self, forced: bool);
    /// Renderer port #7 (`crate::port_journal`, from renderer patch #4): a mark taken when an entry is
    /// put in the line (by the thread that puts it, before the line's lock):
    /// the round of the heaps' records begun after that. 0: none.
    fn mark_now() -> u64 {
        0
    }
    /// A mark taken when a wait goes or is taken along (on our thread): a
    /// round that begins after.
    fn mark_later() -> u64 {
        0
    }
    /// Whether what its queue has behind this wait may have been written
    /// only just before the wait was met (by the CPU, which writes, then
    /// meets the wait): it was met in memory. A wait met by a bottom-of-pipe
    /// write of a flight or of the submission it is taken along with is the
    /// card's order, not the CPU's.
    fn raises(&self) -> bool {
        true
    }
    /// Told just before [`Work::go`] of a submission: the highest mark of
    /// what it is made of and of the waits its queue went past.
    fn marked(&mut self, _mark: u64) {}
    /// R2 submission prep: called when `queue` passes a wait that may have
    /// been met by the CPU in memory (`raises() == true`), bumping that
    /// queue's wait floor so earlier submit-time asks on `queue` are re-asked.
    fn prep_wait_passed(_queue: usize) {}
    /// What the line stands at while this is the first entry of its queue
    /// and nothing is free to run, for [`STOOD`]: one of the `STOOD_*`
    /// numbers.
    fn stands(&self) -> usize {
        STOOD_OTHER
    }
    /// When the lane stands idle at [`STOOD_LISTS`], lets `victory-submit`
    /// help translate one waiting blocking list from `asks` (stopping between
    /// chunks once `stop()` returns true) instead of sleeping on a 1 ms timer.
    fn help_translating(_asks: &[Self::Ask], _stop: &dyn Fn() -> bool) -> bool {
        false
    }
}

/// Since the last frame-rate line: microseconds our thread stood with
/// nothing to do, by what the queues' first entries stood at, the lowest
/// number of theirs (nothing in the line: the title had not submitted). The
/// card's line (`crate::host`) counts all of it as the title not having
/// submitted; this says how much of it was the translation of lists.
#[cfg(feature = "diagnostics")]
type StoodEmptyHook = Box<dyn Fn(u64, u64) + Send + Sync>;
#[cfg(feature = "diagnostics")]
static STOOD_EMPTY_HOOK: OnceLock<StoodEmptyHook> = OnceLock::new();
#[cfg(feature = "diagnostics")]
static WATCH_ACTIVE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
#[cfg(feature = "diagnostics")]
static WATCH_EPOCH: OnceLock<Instant> = OnceLock::new();
#[cfg(feature = "diagnostics")]
static STOOD_EMPTY_SINCE_US: AtomicU64 = AtomicU64::new(0);

#[cfg(feature = "diagnostics")]
#[inline]
fn watch_now_us() -> u64 {
    WATCH_EPOCH
        .get_or_init(Instant::now)
        .elapsed()
        .as_micros()
        .max(1) as u64
}

#[cfg(feature = "diagnostics")]
#[inline]
fn clear_stood_empty() {
    if STOOD_EMPTY_SINCE_US.load(Relaxed) != 0 {
        STOOD_EMPTY_SINCE_US.store(0, Relaxed);
    }
}

/// Sleeps for `us` microseconds using a high-resolution timer without locking any queue.
#[cfg(feature = "diagnostics")]
pub fn sleep_high_res_us(us: u64) {
    sleep_high_res_or_event_us(us, 0);
}

/// Returns `(still_empty, frame, elapsed_since_entry_ms, pipeline_state_summary)` for a
/// triggered `STOOD_EMPTY` episode identified by `since_us`.
#[cfg(feature = "diagnostics")]
pub fn stood_empty_status(since_us: u64) -> (bool, u64, u64, String) {
    let cur = STOOD_EMPTY_SINCE_US.load(Relaxed);
    let still_empty = cur == since_us && cur != 0;
    let waited_ms = watch_now_us().saturating_sub(since_us) / 1000;
    (
        still_empty,
        crate::frame::current(),
        waited_ms,
        crate::diag_state::pipeline_state_summary(),
    )
}

/// Registers a callback invoked on `"victory-stood-watch"` in `diagnostics` builds when
/// `victory-submit` remains parked in `STOOD_EMPTY` past `VICTORY_STOOD_EMPTY_DUMP_MS`.
#[cfg(feature = "diagnostics")]
pub fn set_stood_empty_hook(hook: impl Fn(u64, u64) + Send + Sync + 'static) {
    let _ = STOOD_EMPTY_HOOK.set(Box::new(hook));
    let dump_ms = stood_empty_dump_ms();
    if dump_ms == 0 {
        return;
    }
    WATCH_ACTIVE.store(true, Relaxed);
    let min_frame = stood_empty_min_frame();
    let max_episodes = stood_empty_max_episodes();
    static WATCHER_STARTED: std::sync::Once = std::sync::Once::new();
    WATCHER_STARTED.call_once(move || {
        let _ = std::thread::Builder::new()
            .name("victory-stood-watch".into())
            .spawn(move || {
                crate::cores::keep_on_other_cores("victory-stood-watch");
                use windows_sys::Win32::System::Threading::{
                    GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_ABOVE_NORMAL,
                };
                // SAFETY: our own thread's pseudo handle.
                unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_ABOVE_NORMAL) };
                let mut episodes = 0u32;
                let mut last_dumped_since = 0u64;
                while episodes < max_episodes {
                    sleep_high_res_or_event_us(500, 0);
                    let since = STOOD_EMPTY_SINCE_US.load(Relaxed);
                    if since != 0 && since != last_dumped_since {
                        let waited_us = watch_now_us().saturating_sub(since);
                        if waited_us >= dump_ms.saturating_mul(1_000)
                            && crate::frame::current() >= min_frame
                        {
                            last_dumped_since = since;
                            episodes += 1;
                            if let Some(hook) = STOOD_EMPTY_HOOK.get() {
                                hook(since, dump_ms);
                            }
                        }
                    }
                }
            });
    });
}

#[cfg(feature = "diagnostics")]
fn stood_empty_dump_ms() -> u64 {
    static MS: OnceLock<u64> = OnceLock::new();
    *MS.get_or_init(|| {
        std::env::var("VICTORY_STOOD_EMPTY_DUMP_MS")
            .ok()
            .and_then(|v| v.trim().parse::<u64>().ok())
            .unwrap_or(0)
    })
}

#[cfg(feature = "diagnostics")]
fn stood_empty_min_frame() -> u64 {
    static FRAME: OnceLock<u64> = OnceLock::new();
    *FRAME.get_or_init(|| {
        std::env::var("VICTORY_STOOD_EMPTY_MIN_FRAME")
            .ok()
            .and_then(|v| v.trim().parse::<u64>().ok())
            .unwrap_or(10_000)
    })
}

#[cfg(feature = "diagnostics")]
fn stood_empty_max_episodes() -> u32 {
    static MAX: OnceLock<u32> = OnceLock::new();
    *MAX.get_or_init(|| {
        std::env::var("VICTORY_STOOD_EMPTY_MAX_EPISODES")
            .ok()
            .and_then(|v| v.trim().parse::<u32>().ok())
            .unwrap_or(6)
            .clamp(1, 32)
    })
}

static STOOD: [AtomicU64; 5] = [const { AtomicU64::new(0) }; 5];
static STOOD_TOTAL: [AtomicU64; 5] = [const { AtomicU64::new(0) }; 5];
const STOOD_EMPTY: usize = 0;
const STOOD_LISTS: usize = 1;

/// Monotonic cumulative `(empty, lists, fence, value, other)` wait totals in microseconds for `SLOW_PRESENT`.
pub(crate) fn stood_totals_us() -> [u64; 5] {
    [
        STOOD_TOTAL[0].load(Relaxed),
        STOOD_TOTAL[1].load(Relaxed),
        STOOD_TOTAL[2].load(Relaxed),
        STOOD_TOTAL[3].load(Relaxed),
        STOOD_TOTAL[4].load(Relaxed),
    ]
}
const STOOD_FENCE: usize = 2;
const STOOD_VALUE: usize = 3;
const STOOD_OTHER: usize = 4;

struct Entry<W> {
    number: u64,
    queue: usize,
    what: W,
    /// [`Work::mark_now`] when it was put in the line.
    mark: u64,
}

struct State<W> {
    /// In the order of the title's calls, whatever queue they were made on.
    items: VecDeque<Entry<W>>,
    /// The number the next entry gets.
    next: u64,
    /// The queue whose entry is being done now (it is no longer in `items`;
    /// what that queue is given stays behind it all the same).
    running: Option<usize>,
    /// Times a look at the line was asked for, and the last of them that a
    /// whole look has followed.
    asked: u64,
    served: u64,
    /// Presents and submissions in the line or being done.
    presents: usize,
    runs: usize,
    /// Threads currently parked in `self.moved.wait(...)`.
    moved_waiters: usize,
    /// Per queue, the highest [`Work::mark_later`] of the waits it went past:
    /// what is behind a wait may have been written only before the wait was
    /// met, not before it was put in the line.
    floors: Vec<(usize, u64)>,
}

impl<W> State<W> {
    fn floor(&self, queue: usize) -> u64 {
        self.floors.iter().find(|f| f.0 == queue).map_or(0, |f| f.1)
    }

    fn raise(&mut self, queue: usize, mark: u64) {
        match self.floors.iter_mut().find(|f| f.0 == queue) {
            Some(f) => f.1 = f.1.max(mark),
            None => self.floors.push((queue, mark)),
        }
    }
}

/// Auto-reset Win32 event paired with a thread-local high-resolution waitable
/// timer so `STOOD_VALUE` waits wake in microseconds on `push`/`wake`/`drain`
/// instead of sleeping blindly for up to 250 us.
pub(crate) struct WakeEvent(OnceLock<usize>);

impl WakeEvent {
    pub(crate) const fn new() -> Self {
        Self(OnceLock::new())
    }

    pub(crate) fn raw(&self) -> usize {
        *self.0.get_or_init(|| {
            use windows_sys::Win32::System::Threading::CreateEventW;
            // SAFETY: unnamed auto-reset event, initially non-signaled.
            let h = unsafe { CreateEventW(std::ptr::null(), 0, 0, std::ptr::null()) };
            h as usize
        })
    }

    pub(crate) fn signal(&self) {
        if let Some(&h) = self.0.get()
            && h != 0
        {
            use windows_sys::Win32::Foundation::HANDLE;
            use windows_sys::Win32::System::Threading::SetEvent;
            // SAFETY: live Win32 event owned by `self` until `Drop`.
            unsafe { SetEvent(h as HANDLE) };
        }
    }

    pub(crate) fn reset(&self) {
        if let Some(&h) = self.0.get()
            && h != 0
        {
            use windows_sys::Win32::Foundation::HANDLE;
            use windows_sys::Win32::System::Threading::ResetEvent;
            // SAFETY: live Win32 event owned by `self` until `Drop`.
            unsafe { ResetEvent(h as HANDLE) };
        }
    }

    pub(crate) fn wait_high_res_us(&self, us: u64) {
        sleep_high_res_or_event_us(us, self.raw());
    }
}

impl Drop for WakeEvent {
    fn drop(&mut self) {
        if let Some(&h) = self.0.get()
            && h != 0
        {
            use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
            // SAFETY: exclusive ownership during `Drop`.
            unsafe { CloseHandle(h as HANDLE) };
        }
    }
}

/// See the module's text.
pub(super) struct Lane<W: Work> {
    state: Mutex<State<W>>,
    /// Lock-free mirror of `state.asked`, checked during bounded `STOOD_VALUE`
    /// spin-waits so arriving work wakes the lane immediately.
    asked_gen: AtomicU64,
    /// True while `serve()` is parked inside a wakeable `STOOD_VALUE` wait.
    value_waiting: AtomicBool,
    /// Event signaled whenever `asked_gen` advances while `value_waiting` is true.
    wake_event: WakeEvent,
    /// Something to look at.
    work: Condvar,
    /// Something was done, or a look at the line ended.
    moved: Condvar,
}

impl<W: Work> Lane<W> {
    pub(super) const fn new() -> Self {
        Lane {
            state: Mutex::new(State {
                items: VecDeque::new(),
                next: 0,
                running: None,
                asked: 0,
                served: 0,
                presents: 0,
                runs: 0,
                moved_waiters: 0,
                floors: Vec::new(),
            }),
            asked_gen: AtomicU64::new(0),
            value_waiting: AtomicBool::new(false),
            wake_event: WakeEvent::new(),
            work: Condvar::new(),
            moved: Condvar::new(),
        }
    }

    #[inline]
    fn notify_value_waiter(&self) {
        if self.value_waiting.load(SeqCst) {
            self.wake_event.signal();
        }
    }

    fn lock(&self) -> MutexGuard<'_, State<W>> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn put(state: &mut State<W>, queue: usize, what: W, mark: u64) {
        state.presents += usize::from(what.shows());
        state.runs += usize::from(what.runs());
        #[cfg(feature = "diagnostics")]
        crate::diag_state::set_lane_counts(state.presents, state.runs);
        let number = state.next;
        state.next += 1;
        state.items.push_back(Entry { number, queue, what, mark });
    }

    /// Whether `queue` currently has a wait (fence or memory value) queued in
    /// the line ahead of a newly arriving submission.
    pub(super) fn has_wait(&self, queue: usize) -> bool {
        self.lock()
            .items
            .iter()
            .any(|e| e.queue == queue && e.what.has_ask() && !e.what.folded())
    }

    /// Adds to the end of the line, and has it looked at.
    pub(super) fn push(&self, queue: usize, what: impl IntoIterator<Item = W>) {
        let what: Vec<W> = what.into_iter().collect();
        let mark = if what.iter().any(W::runs) { W::mark_now() } else { 0 };
        let mut state = self.lock();
        for what in what {
            Self::put(&mut state, queue, what, mark);
        }
        state.asked += 1;
        self.asked_gen.store(state.asked, SeqCst);
        drop(state);
        self.notify_value_waiter();
        self.work.notify_one();
    }

    /// Adds `what` if `queue` has anything in the line or being done (or
    /// `always`); else does `now`, with nothing of the queue's able to come
    /// in between.
    ///
    /// `what` is made only when it is really queued: a job that would not be
    /// put behind anything must not take ownership (a fence reference) for
    /// nothing.
    fn push_behind_lazy(
        &self,
        queue: usize,
        always: bool,
        what: impl FnOnce() -> W,
        now: impl FnOnce(),
    ) {
        let mut state = self.lock();
        if always || state.running == Some(queue) || state.items.iter().any(|e| e.queue == queue) {
            Self::put(&mut state, queue, what(), 0);
        } else {
            now();
        }
        // (A worker at the line has seen `asked` already, or will look
        // again before it sleeps: only a sleeping one has to be woken.)
        let wake = state.asked == state.served;
        state.asked += 1;
        self.asked_gen.store(state.asked, SeqCst);
        drop(state);
        self.notify_value_waiter();
        if wake {
            self.work.notify_one();
        }
    }

    /// [`push_behind_lazy`](Self::push_behind_lazy) of an already-made job.
    #[cfg(test)]
    pub(super) fn push_behind(&self, queue: usize, always: bool, what: W, now: impl FnOnce()) {
        self.push_behind_lazy(queue, always, || what, now);
    }

    /// Has the line looked at: something an entry stands at may have moved.
    pub(super) fn wake(&self) {
        let mut state = self.lock();
        if state.items.is_empty() {
            return;
        }
        state.asked += 1;
        self.asked_gen.store(state.asked, SeqCst);
        drop(state);
        self.notify_value_waiter();
        self.work.notify_one();
    }

    /// Waits until everything in the line that is free to run has been done
    /// (what comes in after this call may not be).
    pub(super) fn drain(&self) {
        let _stall = crate::StallProbe::begin("behind_drain", 0, 0);
        let folded: Vec<W::Ask> =
            self.lock().items.iter().filter(|e| e.what.folded()).filter_map(|e| e.what.ask()).collect();
        folded.iter().for_each(W::settle);
        let mut state = self.lock();
        if state.items.is_empty() && state.running.is_none() {
            return;
        }
        state.asked += 1;
        self.asked_gen.store(state.asked, SeqCst);
        let ticket = state.asked;
        self.notify_value_waiter();
        self.work.notify_one();
        if state.served < ticket {
            state.moved_waiters += 1;
            while state.served < ticket {
                state = self.moved.wait(state).unwrap_or_else(|e| e.into_inner());
            }
            state.moved_waiters -= 1;
        }
    }

    /// Waits until at most `most` presents are in the line.
    pub(super) fn wait_presents(&self, most: usize) {
        let _stall = crate::StallProbe::begin("behind_wait_presents", most, 0);
        #[cfg(feature = "diagnostics")]
        crate::diag_state::bump_wait_presents();
        let mut state = self.lock();
        if state.presents > most {
            state.moved_waiters += 1;
            while state.presents > most {
                state = self.moved.wait(state).unwrap_or_else(|e| e.into_inner());
            }
            state.moved_waiters -= 1;
        }
    }

    /// Waits until at most `most` submissions are in the line, or what is
    /// left of it stands at something.
    pub(super) fn wait_runs(&self, most: usize) {
        let _stall = crate::StallProbe::begin("behind_wait_runs", most, 0);
        #[cfg(feature = "diagnostics")]
        crate::diag_state::bump_wait_runs();
        let mut state = self.lock();
        if state.runs > most && state.served < state.asked {
            state.moved_waiters += 1;
            while state.runs > most && state.served < state.asked {
                state = self.moved.wait(state).unwrap_or_else(|e| e.into_inner());
            }
            state.moved_waiters -= 1;
        }
    }

    #[inline]
    fn poll_value_waits(value_waits: &[W::Ask], checked_line_gen: &mut Option<u64>) -> bool {
        let g = crate::host::line_write_gen();
        if *checked_line_gen != Some(g) {
            *checked_line_gen = Some(g);
            value_waits.iter().any(|ask| W::met(ask))
        } else {
            value_waits.iter().any(|ask| W::met_fast(ask))
        }
    }

    /// Bounded spin (<= 16 us PAUSE-only) + wakeable high-res wait (<= 1 ms) for
    /// `STOOD_VALUE` waits. Returns `(relocked_state, should_break)`.
    fn wait_stood_value<'a>(
        &'a self,
        state: MutexGuard<'a, State<W>>,
        value_waits: &[W::Ask],
    ) -> (MutexGuard<'a, State<W>>, bool) {
        let seen_asked = state.asked;
        drop(state);
        let mut checked_line_gen: Option<u64> = None;
        let spin_start = Instant::now();
        let mut met = false;
        let mut pause_iters = 16u32;
        let mut paused_total = 0u32;
        let mut elapsed = Duration::ZERO;
        #[cfg(feature = "diagnostics")]
        crate::diag_state::set_submit(crate::diag_state::SubmitState::SpinVal);
        while elapsed < Duration::from_micros(16) {
            if self.asked_gen.load(Acquire) != seen_asked
                || Self::poll_value_waits(value_waits, &mut checked_line_gen)
            {
                met = true;
                break;
            }
            for _ in 0..pause_iters {
                std::hint::spin_loop();
            }
            paused_total = paused_total.saturating_add(pause_iters);
            pause_iters = (pause_iters * 2).min(128);
            if paused_total >= 256 {
                paused_total = 0;
                elapsed = spin_start.elapsed();
            }
        }
        let state = self.lock();
        if met || state.asked != state.served {
            return (state, true);
        }
        if state.items.is_empty() {
            return (state, false);
        }
        drop(state);
        // Still waiting on a CPU-written memory value: poll up to 1 ms in
        // <= 250 us wakeable high-res timer slices so `push`/`wake`/`drain`
        // breaks out immediately instead of overshooting up to 250 us or 1-2 ms.
        #[cfg(feature = "diagnostics")]
        crate::diag_state::set_submit(crate::diag_state::SubmitState::WaitVal);
        let deadline = Instant::now() + Duration::from_millis(1);
        loop {
            self.value_waiting.store(true, SeqCst);
            if self.asked_gen.load(SeqCst) != seen_asked
                || Self::poll_value_waits(value_waits, &mut checked_line_gen)
            {
                self.value_waiting.store(false, Relaxed);
                break;
            }
            let Some(rem) = deadline.checked_duration_since(Instant::now()) else {
                self.value_waiting.store(false, Relaxed);
                break;
            };
            let slice_us = (rem.as_micros() as u64).clamp(1, 250);
            self.wake_event.wait_high_res_us(slice_us);
            self.value_waiting.store(false, Relaxed);
            if self.asked_gen.load(Acquire) != seen_asked
                || Self::poll_value_waits(value_waits, &mut checked_line_gen)
            {
                break;
            }
        }
        (self.lock(), true)
    }

    /// Looks at the line for as long as the process runs.
    fn serve(&self) -> ! {
        let mut spun_value = false;
        let mut last_asked_served = (u64::MAX, u64::MAX);
        let mut seen: Vec<usize> = Vec::new();
        let mut seen_q: Vec<usize> = Vec::new();
        let mut value_waits: Vec<W::Ask> = Vec::new();
        let mut list_asks: Vec<W::Ask> = Vec::new();
        loop {
            let (asked, limit) = {
                let mut state = self.lock();
                // What it stands at, if it stands: of the queues' first
                // entries, lists being translated before a fence, before a
                // value in memory, before the rest.
                let standing = (state.asked == state.served).then(|| {
                    seen.clear();
                    let mut why = if state.items.is_empty() { STOOD_EMPTY } else { STOOD_OTHER };
                    for e in &state.items {
                        if !seen.contains(&e.queue) {
                            seen.push(e.queue);
                            why = why.min(e.what.stands());
                        }
                    }
                    (why, Instant::now())
                });
                while state.asked == state.served {
                    if (state.asked, state.served) != last_asked_served {
                        last_asked_served = (state.asked, state.served);
                        spun_value = false;
                    }
                    if state.items.is_empty() {
                        #[cfg(feature = "diagnostics")]
                        {
                            crate::diag_state::set_submit(crate::diag_state::SubmitState::IdleEmpty);
                            if WATCH_ACTIVE.load(Relaxed) && STOOD_EMPTY_SINCE_US.load(Relaxed) == 0
                            {
                                let _ = STOOD_EMPTY_SINCE_US.compare_exchange(
                                    0,
                                    watch_now_us(),
                                    Relaxed,
                                    Relaxed,
                                );
                            }
                        }
                        state = self.work.wait(state).unwrap_or_else(|e| e.into_inner());
                    } else {
                        #[cfg(feature = "diagnostics")]
                        clear_stood_empty();
                        // When standing on a CPU-written memory value wait, do
                        // a brief bounded spin (<= 16 us) with the lane lock
                        // released to avoid Windows 1 ms timer overshoot
                        // before falling back to wakeable waits / `wait_timeout(1ms)`.
                        if !spun_value {
                            seen_q.clear();
                            value_waits.clear();
                            for e in &state.items {
                                if !seen_q.contains(&e.queue) {
                                    seen_q.push(e.queue);
                                    if e.what.stands() == STOOD_VALUE
                                        && let Some(ask) = e.what.ask()
                                    {
                                        value_waits.push(ask);
                                    }
                                }
                            }
                            if !value_waits.is_empty() {
                                spun_value = true;
                                let (back, done) = self.wait_stood_value(state, &value_waits);
                                state = back;
                                if done {
                                    break;
                                }
                                continue;
                            }
                        }
                        // When standing on untranslated lists (`STOOD_LISTS`),
                        // let `victory-submit` help translate a waiting list
                        // that actually blocks a queue head (avoiding pulling
                        // an unrelated later list while the blocking head is
                        // finishing on a `victory-thin` worker).
                        seen_q.clear();
                        list_asks.clear();
                        for e in &state.items {
                            if !seen_q.contains(&e.queue) {
                                seen_q.push(e.queue);
                                if e.what.stands() == STOOD_LISTS
                                    && let Some(ask) = e.what.ask()
                                {
                                    list_asks.push(ask);
                                }
                            }
                        }
                        #[cfg(windows)]
                        let _submit_wait = (!list_asks.is_empty()).then(crate::list::thin::SubmitWaitGuard::new);
                        if !list_asks.is_empty() {
                            #[cfg(feature = "diagnostics")]
                            crate::diag_state::set_submit(crate::diag_state::SubmitState::HelpLists);
                            let seen_asked = state.asked;
                            drop(state);
                            let helped =
                                W::help_translating(&list_asks, &|| self.asked_gen.load(Acquire) != seen_asked);
                            state = self.lock();
                            if helped || state.asked != state.served {
                                break;
                            }
                            if state.items.is_empty() {
                                continue;
                            }
                        }
                        // It stands at something the CPU may write without
                        // a call of ours.
                        #[cfg(feature = "diagnostics")]
                        crate::diag_state::set_submit(crate::diag_state::SubmitState::WaitWork);
                        let (back, out) =
                            self.work.wait_timeout(state, Duration::from_millis(1)).unwrap_or_else(|e| e.into_inner());
                        state = back;
                        if out.timed_out() {
                            break;
                        }
                    }
                }
                #[cfg(feature = "diagnostics")]
                {
                    clear_stood_empty();
                    crate::diag_state::set_submit(crate::diag_state::SubmitState::Look);
                }
                if let Some((why, since)) = standing {
                    let us = since.elapsed().as_micros() as u64;
                    STOOD[why].fetch_add(us, Relaxed);
                    if why < STOOD_TOTAL.len() {
                        STOOD_TOTAL[why].fetch_add(us, Relaxed);
                    }
                }
                (state.asked, state.next)
            };
            self.look(limit);
            let mut state = self.lock();
            state.served = state.served.max(asked);
            let wake = state.moved_waiters > 0;
            drop(state);
            if wake {
                self.moved.notify_all();
            }
        }
    }

    /// Does what is free to run of the entries before number `limit`.
    pub(super) fn look(&self, limit: u64) {
        while self.step(limit) {}
    }

    /// The parts of `entry`, which stands for them, in place `at`.
    fn unfold(state: &mut State<W>, at: usize, entry: Entry<W>) {
        let (number, queue, runs, mark) = (entry.number, entry.queue, usize::from(entry.what.runs()), entry.mark);
        let parts = entry.what.unfold();
        state.runs -= runs;
        state.runs += parts.iter().filter(|p| p.runs()).count();
        #[cfg(feature = "diagnostics")]
        crate::diag_state::set_lane_counts(state.presents, state.runs);
        for (i, what) in parts.into_iter().enumerate() {
            state.items.insert(at + i, Entry { number, queue, what, mark });
        }
    }

    /// Puts `entry` back at its place: before the first entry that came
    /// after it, or that is behind it in its own queue (parts of one
    /// submission share its number).
    fn reinsert(state: &mut State<W>, entry: Entry<W>) {
        let at = state
            .items
            .iter()
            .position(|e| e.number > entry.number || (e.number == entry.number && e.queue == entry.queue))
            .unwrap_or(state.items.len());
        state.items.insert(at, entry);
    }

    /// For `wait`, which `queue` stands at: another queue whose entries in
    /// the line, from its first, meet it with a submission
    /// ([`Work::meets`]); that queue and how many of its entries, up to and
    /// with that submission. Only entries before `limit` and before the
    /// first present in the line (a frame's work stays before its present),
    /// none still being translated, at most [`BORROW_DEPTH`] of a queue.
    fn borrow_plan(state: &State<W>, queue: usize, wait: &W, limit: u64) -> Option<(usize, usize)> {
        let present = state.items.iter().take_while(|e| e.number < limit).find(|e| e.what.shows()).map_or(limit, |e| e.number);
        // Per other queue: entries walked, and whether its walk stopped.
        let mut walked: Vec<(usize, usize, bool)> = Vec::new();
        for e in state.items.iter().take_while(|e| e.number < present) {
            if e.queue == queue {
                continue;
            }
            let at = match walked.iter().position(|w| w.0 == e.queue) {
                Some(at) => at,
                None => {
                    walked.push((e.queue, 0, false));
                    walked.len() - 1
                }
            };
            let w = &mut walked[at];
            if w.2 {
                continue;
            }
            if e.what.folded() || w.1 >= BORROW_DEPTH {
                w.2 = true;
                continue;
            }
            w.1 += 1;
            if e.what.runs() && e.what.meets(wait) {
                return Some((e.queue, w.1));
            }
        }
        None
    }

    /// `wait`, of `queue`, was refused by `taking` ([`Work::take_along`]):
    /// says what of another queue in the line would meet it, and with
    /// [`Work::borrow_on`] takes that queue's entries along up to it (each
    /// as [`Work::take_along`] allows, in their queue's order), then the wait
    /// again. `Ok`: the wait was taken; `Err`: it was not (it is given
    /// back; what was taken of the other queue stays taken, in its order).
    /// `runs` and `mark` grow by what was taken.
    /// Pops the next entry of `queue` before `limit` for coalescing behind
    /// `taking`. Refuses to pop a wait (`borrows()` or non-folded `ask()`)
    /// unless a compatible `Run` behind it on `queue` will join `taking`.
    fn pop_along(&self, queue: usize, limit: u64, _taking: &W, allow_folded: bool) -> Result<(usize, Entry<W>), bool> {
        let is_wait = |w: &W| w.borrows() || (w.ask().is_some() && !w.folded());
        let mut state = self.lock();
        let Some(at) = state.items.iter().position(|e| e.queue == queue && e.number < limit) else {
            return Err(false);
        };
        if state.items[at].what.folded() && !allow_folded {
            return Err(true);
        }
        if is_wait(&state.items[at].what) {
            let cand = state
                .items
                .iter()
                .skip(at + 1)
                .take_while(|e| e.number < limit)
                .filter(|e| e.queue == queue)
                .find(|e| !is_wait(&e.what));
            match cand {
                Some(c) if !c.what.folded() && c.what.runs() => {}
                Some(c) => return Err(c.what.folded()),
                None => return Err(false),
            }
        }
        Ok((at, state.items.remove(at).ok_or(false)?))
    }

    /// When all title queues target one host queue (`W::join_cross_queue()`),
    /// pops the oldest ready head of another queue (`other != queue`) strictly
    /// before `limit` and before the first `Present` (`shows()`), preserving
    /// per-queue FIFO order and refusing to orphan waits ahead of incompatible runs.
    fn pop_along_other(&self, queue: usize, limit: u64, _taking: &W) -> Option<(usize, Entry<W>)> {
        let is_wait = |w: &W| w.borrows() || (w.ask().is_some() && !w.folded());
        let mut state = self.lock();
        let present = state
            .items
            .iter()
            .take_while(|e| e.number < limit)
            .find(|e| e.what.shows())
            .map_or(limit, |e| e.number);
        let mut seen: Vec<usize> = vec![queue];
        let mut chosen: Option<usize> = None;
        for (idx, e) in state.items.iter().enumerate() {
            if e.number >= present {
                break;
            }
            if seen.contains(&e.queue) {
                continue;
            }
            seen.push(e.queue);
            if e.what.shows() {
                continue;
            }
            if e.what.folded() {
                let free = e.what.ask().is_none_or(|ask| W::met(&ask));
                if free {
                    chosen = Some(idx);
                    break;
                }
                continue;
            }
            if let Some(ask) = e.what.ask()
                && !W::met(&ask)
            {
                continue;
            }
            if is_wait(&e.what) || !e.what.runs() {
                // Only pull a signal or already-met wait from another queue when
                // a `Run` immediately follows it on that same queue.
                let cand = state
                    .items
                    .iter()
                    .skip(idx + 1)
                    .take_while(|n| n.number < present)
                    .filter(|n| n.queue == e.queue)
                    .find(|n| !is_wait(&n.what) && (n.what.runs() || n.what.folded() || n.what.shows()));
                if let Some(c) = cand
                    && !c.what.folded()
                    && c.what.runs()
                {
                    chosen = Some(idx);
                    break;
                }
                continue;
            }
            chosen = Some(idx);
            break;
        }
        chosen.and_then(|at| state.items.remove(at).map(|e| (at, e)))
    }

    fn borrow(&self, taking: &mut W, queue: usize, wait: W, limit: u64, runs: &mut usize, mark: &mut u64) -> Result<(), W> {
        let plan = Self::borrow_plan(&self.lock(), queue, &wait, limit);
        W::borrow_seen(queue, &wait, plan);
        let Some((other, count)) = plan.filter(|_| W::borrow_on()) else {
            return Err(wait);
        };
        W::borrowing(true);
        let mut all = true;
        for _ in 0..count {
            let next = {
                let mut state = self.lock();
                let at = state.items.iter().position(|e| e.queue == other && e.number < limit);
                at.and_then(|at| state.items.remove(at))
            };
            let Some(Entry { number, queue: theirs_queue, what, mark: theirs }) = next else {
                all = false;
                break;
            };
            if what.folded() {
                Self::reinsert(&mut self.lock(), Entry { number, queue: theirs_queue, what, mark: theirs });
                all = false;
                break;
            }
            let waits = what.has_ask() && what.raises();
            match taking.take_along(what) {
                Ok(run) => {
                    *runs += usize::from(run);
                    let floor = self.lock().floor(theirs_queue);
                    *mark = (*mark).max(theirs).max(floor);
                    if waits {
                        let later = W::mark_later();
                        self.lock().raise(theirs_queue, later);
                        W::prep_wait_passed(theirs_queue);
                    }
                }
                Err(what) => {
                    Self::reinsert(&mut self.lock(), Entry { number, queue: theirs_queue, what, mark: theirs });
                    all = false;
                    break;
                }
            }
        }
        let back = if all {
            match taking.take_along(wait) {
                Ok(run) => {
                    *runs += usize::from(run);
                    W::borrowing(false);
                    W::borrow_done(true);
                    return Ok(());
                }
                Err(wait) => wait,
            }
        } else {
            wait
        };
        W::borrowing(false);
        W::borrow_done(false);
        Err(back)
    }

    /// Does one entry: the oldest that is the first of its queue and free to
    /// run. Whether there was one. Only one thread calls this.
    fn step(&self, limit: u64) -> bool {
        // Each queue's first entry, oldest first.
        let mut heads: Vec<(u64, usize, Option<W::Ask>, bool)> = Vec::new();
        // Whether one of them stands for others not known yet.
        let mut folded = false;
        {
            let state = self.lock();
            for e in state.items.iter().take_while(|e| e.number < limit) {
                if !heads.iter().any(|h| h.1 == e.queue) {
                    heads.push((e.number, e.queue, e.what.ask(), e.what.shows()));
                    folded |= e.what.folded();
                }
            }
        }
        let Some(&(first, ..)) = heads.first() else {
            return false;
        };
        let ready = heads.iter().find(|(number, _, ask, shows)| match ask {
            Some(ask) => W::met(ask),
            // A present comes behind everything given before it.
            None => !shows || *number == first || !super::forces(),
        });
        let (number, forced) = match ready {
            Some(head) => (head.0, false),
            None => {
                // Nothing is free to run. With a present in the line the
                // oldest goes on regardless: a wait is not kept across
                // frames (`super::present`). (Not while there is work whose
                // parts are not known: it may be what is waited for.)
                if folded {
                    return false;
                }
                let state = self.lock();
                if !super::forces() || !state.items.iter().any(|e| e.number < limit && e.what.shows()) {
                    return false;
                }
                (first, true)
            }
        };
        let mut entry = {
            let mut state = self.lock();
            let Some(at) = state.items.iter().position(|e| e.number == number) else {
                return false;
            };
            let Some(entry) = state.items.remove(at) else {
                return false;
            };
            state.running = Some(entry.queue);
            entry
        };
        let (shows, mut runs) = (entry.what.shows(), usize::from(entry.what.runs()));
        // The highest mark of what it is made of (renderer port #7).
        let mut mark = entry.mark;
        if entry.what.has_ask() && !entry.what.folded() && entry.what.raises() {
            // A wait that goes: what its queue has behind it was written
            // before it was met, which is now at the latest.
            let later = W::mark_later();
            self.lock().raise(entry.queue, later);
            W::prep_wait_passed(entry.queue);
        }
        if entry.what.folded() {
            // Its parts take its place: behind everything before it, before
            // everything after it (they share its number; the first of them
            // is found first).
            entry.what.before_unfold();
            let mut state = self.lock();
            state.running = None;
            let at = state.items.iter().position(|e| e.number > entry.number).unwrap_or(state.items.len());
            Self::unfold(&mut state, at, entry);
            let wake = state.moved_waiters > 0;
            drop(state);
            if wake {
                self.moved.notify_all();
            }
            return true;
        }
        // What follows it in its queue, if that can go with it. (Nobody else
        // takes anything out, and what comes in goes to the end.)
        let mut same_done = false;
        let mut eff_limit = limit;
        while runs > 0 && !forced {
            let (at, next) = if !same_done {
                match self.pop_along(entry.queue, eff_limit, &entry.what, true) {
                    Ok(pair) => pair,
                    Err(untranslated) => {
                        if !untranslated
                            && W::join_cross_queue()
                            && let Some(pair) = self.pop_along_other(entry.queue, eff_limit, &entry.what)
                        {
                            pair
                        } else {
                            W::along_ended(untranslated);
                            break;
                        }
                    }
                }
            } else if W::join_cross_queue() {
                let Some(pair) = self.pop_along_other(entry.queue, eff_limit, &entry.what) else {
                    break;
                };
                pair
            } else {
                break;
            };
            // (Back where it was: parts of one submission share a number.)
            if next.what.folded() {
                let free = next.what.ask().is_none_or(|ask| W::met(&ask));
                if free {
                    next.what.before_unfold();
                }
                let mut state = self.lock();
                if free {
                    Self::unfold(&mut state, at, next);
                    continue;
                }
                state.items.insert(at, next);
                drop(state);
                W::along_ended(true);
                break;
            }
            let Entry { number, queue, what, mark: theirs } = next;
            let waits = what.has_ask() && what.raises();
            match entry.what.take_along(what) {
                Ok(run) => {
                    runs += usize::from(run);
                    let floor = self.lock().floor(queue);
                    mark = mark.max(theirs).max(floor);
                    if waits {
                        let later = W::mark_later();
                        self.lock().raise(queue, later);
                        W::prep_wait_passed(queue);
                    }
                }
                Err(what) if what.borrows() => {
                    // A wait: another queue's work in the line may meet it.
                    match self.borrow(&mut entry.what, queue, what, limit, &mut runs, &mut mark) {
                        Ok(()) => {
                            mark = mark.max(theirs);
                            if waits {
                                let later = W::mark_later();
                                self.lock().raise(queue, later);
                                W::prep_wait_passed(queue);
                            }
                        }
                        Err(what) => {
                            // (Entries may have been taken out meanwhile.)
                            Self::reinsert(&mut self.lock(), Entry { number, queue, what, mark: theirs });
                            break;
                        }
                    }
                }
                Err(what) => {
                    let is_present = what.shows();
                    self.lock().items.insert(at, Entry { number, queue, what, mark: theirs });
                    if is_present && queue == entry.queue && W::join_cross_queue() {
                        eff_limit = eff_limit.min(number);
                        same_done = true;
                        continue;
                    }
                    break;
                }
            }
        }
        if runs > 0 {
            let state = self.lock();
            let floor = state.floor(entry.queue);
            let next_is_present = state
                .items
                .iter()
                .find(|e| !e.what.is_signal())
                .is_some_and(|e| e.what.shows());
            drop(state);
            if next_is_present {
                W::followed_by_present();
            }
            entry.what.marked(mark.max(floor));
        }
        #[cfg(feature = "diagnostics")]
        crate::diag_state::set_submit(crate::diag_state::SubmitState::JobGo);
        entry.what.go(forced);
        {
            let mut state = self.lock();
            state.running = None;
            state.presents -= usize::from(shows);
            state.runs -= runs;
            #[cfg(feature = "diagnostics")]
            {
                crate::diag_state::set_lane_counts(state.presents, state.runs);
                crate::diag_state::set_submit(crate::diag_state::SubmitState::Look);
            }
            let wake = state.moved_waiters > 0;
            drop(state);
            if wake {
                self.moved.notify_all();
            }
        }
        true
    }
}

/// Sleeps for up to `us` microseconds using a thread-local Windows
/// high-resolution waitable timer (`CREATE_WAITABLE_TIMER_HIGH_RESOLUTION`),
/// waking immediately if `event` (an auto-reset Win32 event handle, or `0`)
/// is signaled.
fn sleep_high_res_or_event_us(us: u64, event: usize) {
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::System::Threading::{
        CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, CreateWaitableTimerExW, INFINITE, SetWaitableTimer,
        TIMER_ALL_ACCESS, WaitForMultipleObjects, WaitForSingleObject,
    };
    struct HighResTimer(HANDLE);
    impl Drop for HighResTimer {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: handle owned exclusively by this thread-local.
                unsafe { CloseHandle(self.0) };
            }
        }
    }
    thread_local! {
        static TIMER: HighResTimer = {
            // SAFETY: null security attributes and unnamed high-res timer.
            let h = unsafe {
                CreateWaitableTimerExW(
                    std::ptr::null(),
                    std::ptr::null(),
                    CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
                    TIMER_ALL_ACCESS,
                )
            };
            HighResTimer(h)
        };
    }
    let due_100ns = -(us.saturating_mul(10) as i64);
    let waited = TIMER.with(|t| {
        if t.0.is_null() {
            return false;
        }
        // SAFETY: live thread-local waitable timer handle with relative due time;
        // `event` (when non-zero) is owned by `WakeEvent` for the duration of this call.
        unsafe {
            if SetWaitableTimer(t.0, &due_100ns, 0, None, std::ptr::null(), 0) != 0 {
                if event != 0 {
                    let handles = [event as HANDLE, t.0];
                    let _ = WaitForMultipleObjects(2, handles.as_ptr(), 0, INFINITE);
                } else {
                    let _ = WaitForSingleObject(t.0, INFINITE);
                }
                true
            } else {
                false
            }
        }
    });
    if !waited {
        std::thread::sleep(Duration::from_micros(us));
    }
}

type Recordings = std::sync::Arc<[std::sync::Arc<crate::list::thin::Recording>]>;

/// What the title's queues put in the line.
enum Job {
    /// The queue waits for the fence (its address) to reach the value.
    Wait(crate::fence::FenceRef, u64),
    /// A part of a submission waits for a memory value.
    Value(crate::list::ValueWait),
    /// A submission, or a part of one: the lists' host sides and the order
    /// they run in.
    Run(usize, Vec<crate::list::Detached>, Vec<usize>),
    /// A submission whose lists are being translated ([`crate::list::thin`]):
    /// the parts of it are known when they are; carries its R2 / M4 prep handle.
    Lists(usize, Recordings, std::sync::Arc<crate::host::prep::SubmissionPrep>),
    /// Parts taken along with a submission ([`crate::host::joins`]): where they
    /// begin in the order (and whether a GPU-satisfied wait or cross-queue
    /// borrow separates them from the previous part), plus signals behind them.
    Joined(
        usize,
        Vec<crate::list::Detached>,
        Vec<usize>,
        Vec<(usize, bool)>,
        Vec<(crate::fence::FenceRef, u64)>,
    ),
    /// A signal of the queue's.
    Signal(crate::fence::FenceRef, u64),
    /// A slot emptied by [`std::mem::replace`] while a job is taken out
    /// ([`Work::take_along`]); never goes into the line.
    Empty,
    /// A frame is shown: the base texture (and optional overlay plane) and the states their lists leave them in.
    Present(
        Option<(std::sync::Arc<crate::resource::HostTexture>, u32)>,
        Option<(std::sync::Arc<crate::resource::HostTexture>, u32)>,
        super::Shown,
    ),
}

// SAFETY: D3D12 objects are free-threaded; a job is touched by whoever put it
// in the line and then, once it is taken out, by our thread alone (the flights
// it becomes are handed to other threads the same way).
unsafe impl Send for Job {}

enum Ask {
    /// A wait owned for as long as the look at it takes: the fence cannot
    /// be released from under it while a met test runs.
    Wait(crate::fence::FenceRef, u64),
    Value(crate::list::ValueWait),
    Lists(Recordings),
}

impl Work for Job {
    type Ask = Ask;

    fn ask(&self) -> Option<Ask> {
        match self {
            Job::Wait(fence, value) => Some(Ask::Wait(fence.clone(), *value)),
            Job::Value(wait) => Some(Ask::Value(*wait)),
            Job::Lists(_, lists, _) => Some(Ask::Lists(lists.clone())),
            _ => None,
        }
    }

    fn has_ask(&self) -> bool {
        // (No snapshot: `ask` of a wait retains its fence and `ask` of a
        // folded one copies its recordings.)
        matches!(self, Job::Wait(..) | Job::Value(..) | Job::Lists(..))
    }

    fn folded(&self) -> bool {
        matches!(self, Job::Lists(..))
    }

    fn unfold(self) -> Vec<Self> {
        let Job::Lists(queue, recordings, prep) = self else {
            return vec![self];
        };
        let lists: Vec<This> = recordings.iter().map(|r| r.back()).collect();
        let jobs = jobs_of(queue as This, &lists, Some(prep));
        // It stood for one submission not begun.
        let runs = jobs.iter().filter(|j| j.runs()).count() as u64;
        QUEUED.fetch_add(runs, Relaxed);
        QUEUED.fetch_sub(1, Relaxed);
        STATS[RUNS].fetch_add(runs, Relaxed);
        jobs
    }

    fn before_unfold(&self) {
        if let Job::Lists(_, _, prep) = self {
            prep.before_unfold();
        }
    }

    fn settle(ask: &Ask) {
        if let Ask::Lists(recordings) = ask {
            recordings.iter().for_each(|r| r.wait());
        }
    }

    fn mark_now() -> u64 {
        if crate::port_journal::on() { crate::descriptor::round_after_now() } else { 0 }
    }

    fn mark_later() -> u64 {
        // (Asked for now: the round runs while the lane does what is before
        // the part behind the wait.)
        if crate::port_journal::on() { crate::descriptor::round_after_now() } else { 0 }
    }

    fn raises(&self) -> bool {
        // (Without either switch no mark/floor is checked: the memory is not read.)
        if !crate::port_journal::on() && !crate::host::prep::on() {
            return true;
        }
        match self {
            Job::Value(wait) => wait.met(),
            _ => true,
        }
    }

    fn marked(&mut self, mark: u64) {
        crate::port_journal::set_mark(mark);
    }

    fn prep_wait_passed(queue: usize) {
        crate::host::prep::raise_queue_floor(queue);
    }

    fn stands(&self) -> usize {
        match self {
            Job::Lists(..) => STOOD_LISTS,
            Job::Wait(..) => STOOD_FENCE,
            Job::Value(..) => STOOD_VALUE,
            _ => STOOD_OTHER,
        }
    }

    fn help_translating(asks: &[Ask], stop: &dyn Fn() -> bool) -> bool {
        let mut targets = Vec::new();
        for ask in asks {
            if let Ask::Lists(recordings) = ask {
                for r in recordings.iter() {
                    if !r.done() {
                        targets.push(r.clone());
                    }
                }
            }
        }
        crate::list::thin::help_one_matching(&targets, stop)
    }

    fn met(ask: &Ask) -> bool {
        match ask {
            Ask::Wait(fence, value) => crate::fence::completed(fence.as_this()) >= *value,
            Ask::Value(wait) => super::value_met(wait),
            Ask::Lists(recordings) => recordings.iter().all(|r| r.done()),
        }
    }

    fn met_fast(ask: &Ask) -> bool {
        match ask {
            Ask::Wait(fence, value) => crate::fence::completed(fence.as_this()) >= *value,
            Ask::Value(wait) => wait.met(),
            Ask::Lists(recordings) => recordings.iter().all(|r| r.done()),
        }
    }

    fn shows(&self) -> bool {
        matches!(self, Job::Present(..))
    }

    fn is_signal(&self) -> bool {
        matches!(self, Job::Signal(..))
    }

    fn runs(&self) -> bool {
        matches!(self, Job::Run(..) | Job::Joined(..) | Job::Lists(..))
    }

    fn along_ended(untranslated: bool) {
        if crate::host::joins().0 >= 2 {
            JOIN_ENDS[if untranslated { END_UNTRANSLATED } else { END_EMPTY }].fetch_add(1, Relaxed);
        }
    }
    fn followed_by_present() {
        crate::host::mark_followed_by_present();
    }

    fn borrows(&self) -> bool {
        matches!(self, Job::Value(_))
    }

    fn meets(&self, wait: &Job) -> bool {
        let Job::Value(wait) = wait else {
            return false;
        };
        let (lists, order) = match self {
            Job::Run(_, lists, order) | Job::Joined(_, lists, order, ..) => (lists, order),
            _ => return false,
        };
        // The last of its lists that writes there decides, as for the
        // lists of the submission the wait is taken along with.
        order.iter().rev().any(|&i| crate::host::will_meet(lists[i].host(), wait))
    }

    fn join_cross_queue() -> bool {
        crate::host::joins().0 >= 2 && !crate::queues::enabled() && join_cross_queue_on()
    }

    fn borrow_on() -> bool {
        borrow_on()
    }

    fn borrow_seen(queue: usize, wait: &Job, writer: Option<(usize, usize)>) {
        let Job::Value(wait) = wait else {
            return;
        };
        BORROW[B_SEEN].fetch_add(1, Relaxed);
        if let Some((_, count)) = writer {
            BORROW[B_FOUND].fetch_add(1, Relaxed);
            BORROW[B_ENTRIES].fetch_add(count as u64, Relaxed);
        }
        static SAID: AtomicU64 = AtomicU64::new(0);
        if SAID.fetch_add(1, Relaxed) < 24 {
            let kind = |q: usize| super::queue(q as This).kind;
            match writer {
                Some((other, count)) => tracing::info!(
                    ?wait,
                    queue = format_args!("{queue:#x}"),
                    kind = kind(queue),
                    writer = format_args!("{other:#x}"),
                    writer_kind = kind(other),
                    entries = count,
                    "a wait for a memory value ended a pass; another queue's part already in the line writes it (VICTORY_JOIN_BORROW=1 takes it along)"
                ),
                None => tracing::info!(
                    ?wait,
                    queue = format_args!("{queue:#x}"),
                    kind = kind(queue),
                    "a wait for a memory value ended a pass; nothing in the line writes it"
                ),
            }
        }
    }

    fn borrowing(on: bool) {
        BORROWING.set(on);
        if on {
            BORROW_STOPPED_AT.set(usize::MAX);
        }
    }

    fn borrow_done(taken: bool) {
        if taken {
            BORROW[B_TAKEN].fetch_add(1, Relaxed);
            // It did not end the pass after all. (The line may have taken
            // the count meanwhile.)
            let _ = JOIN_ENDS[END_VALUE].fetch_update(Relaxed, Relaxed, |n| Some(n.saturating_sub(1)));
        } else {
            BORROW[B_STOPPED].fetch_add(1, Relaxed);
            if let Some(stop) = BORROW_STOPS.get(BORROW_STOPPED_AT.get()) {
                stop.fetch_add(1, Relaxed);
            }
        }
    }

    fn take_along(&mut self, next: Job) -> Result<bool, Job> {
        let (most, most_lists) = crate::host::joins();
        if most < 2 {
            return Err(next);
        }
        // Nothing but waits and signals that a submission may follow.
        let (count, lists, signals) = match self {
            Job::Run(_, lists, order) => (1, (&*lists, &*order), &[][..]),
            Job::Joined(_, lists, order, parts, signals) => (1 + parts.len(), (&*lists, &*order), &signals[..]),
            _ => return Err(next),
        };
        let hosts = || lists.1.iter().map(|&i| lists.0[i].host());
        let refused = |why: usize, next: Job| {
            if BORROWING.get() {
                // (Another queue's entries for a wait: the wait ended it.)
                BORROW_STOPPED_AT.set(why);
            } else {
                JOIN_ENDS[why].fetch_add(1, Relaxed);
            }
            Err(next)
        };
        let mut wait_on_gpu = false;
        match &next {
            Job::Value(wait) => {
                let already = wait.met() || crate::host::late_met_known(wait) == Some(true);
                if !already {
                    if !hosts().any(|list| crate::host::will_meet(list, wait)) {
                        return refused(END_VALUE, next);
                    }
                    wait_on_gpu = true;
                }
            }
            Job::Wait(fence, value) => {
                if crate::fence::completed(fence.as_this()) < *value {
                    if !signals.iter().any(|(f, v)| f.addr() == fence.addr() && *v >= *value) {
                        return refused(END_FENCE, next);
                    }
                    wait_on_gpu = true;
                }
            }
            Job::Signal(..) => {}
            Job::Empty => return refused(END_OTHER, next),
            Job::Run(_, more, order) => {
                let runs: Vec<&crate::host::HostList> = order.iter().map(|&i| more[i].host()).collect();
                if count >= most {
                    return refused(END_PARTS, next);
                }
                if lists.1.len() + runs.len() > most_lists {
                    return refused(END_LISTS, next);
                }
                match crate::host::joinable(hosts(), &runs) {
                    Ok(()) => {}
                    Err(crate::host::JoinRefused::CpuStep) => return refused(END_CPU_STEP, next),
                    Err(crate::host::JoinRefused::Reads) => return refused(END_READS, next),
                }
            }
            Job::Present(..) => return refused(END_PRESENT, next),
            Job::Joined(..) | Job::Lists(..) => return refused(END_OTHER, next),
        }
        let taken = std::mem::replace(self, Job::Empty);
        let (queue, mut lists, mut order, mut parts, mut signals) = match taken {
            Job::Run(queue, lists, order) => {
                JOIN_MIXED.set(false);
                JOIN_NEEDS_WAIT.set(false);
                (queue, lists, order, Vec::new(), Vec::new())
            }
            Job::Joined(queue, lists, order, parts, signals) => (queue, lists, order, parts, signals),
            other => {
                *self = other;
                return Err(next);
            }
        };
        if wait_on_gpu {
            JOIN_NEEDS_WAIT.set(true);
        }
        let run = matches!(next, Job::Run(..));
        match next {
            Job::Run(other, more, then) => {
                if other != queue {
                    JOIN_MIXED.set(true);
                }
                let waited = JOIN_NEEDS_WAIT.take();
                parts.push((order.len(), waited));
                order.extend(then.into_iter().map(|i| i + lists.len()));
                lists.extend(more);
                STATS[JOINED].fetch_add(1, Relaxed);
            }
            Job::Signal(fence, value) => signals.push((fence, value)),
            _ => {}
        }
        *self = Job::Joined(queue, lists, order, parts, signals);
        Ok(run)
    }

    fn go(self, forced: bool) {
        let began = victory_core::logging::stats_enabled().then(Instant::now);
        let _doing = crate::timeline::span(match self {
            Job::Run(..) => "the line: a submission",
            Job::Joined(..) => "the line: submissions joined",
            Job::Present(..) => "the line: a present",
            Job::Signal(..) => "the line: a signal",
            _ => "the line: a wait that is met",
        });
        if forced {
            STATS[FORCED].fetch_add(1, Relaxed);
            #[cfg(feature = "diagnostics")]
            crate::copystat::add(crate::copystat::C::Forced, 1);
            static ONCE: std::sync::Once = std::sync::Once::new();
            ONCE.call_once(|| tracing::warn!("a queue still stood at a wait at a present: it was not met"));
        }
        match self {
            // (A folded one is unfolded, never done.)
            Job::Wait(..) | Job::Value(..) | Job::Lists(..) | Job::Empty => {}
            Job::Run(queue, lists, order) => {
                crate::host::title_queue_kind(super::queue(queue as This).kind);
                #[cfg(feature = "diagnostics")]
                crate::capture::op(queue, || format!("RUN submission of {} lists (its thread's)", order.len()));
                match crate::host::host() {
                    Some(host) => host.execute_late(lists, order),
                    None => drop(lists),
                }
                QUEUED.fetch_sub(1, Relaxed);
            }
            Job::Joined(queue, lists, order, parts, signals) => {
                crate::host::title_queue_kind(if JOIN_MIXED.take() { 1 } else { super::queue(queue as This).kind });
                #[cfg(feature = "diagnostics")]
                crate::capture::op(queue, || {
                    format!("RUN {} parts of submissions in one, {} lists (its thread's)", 1 + parts.len(), order.len())
                });
                match crate::host::host() {
                    Some(host) => host.execute_parts(lists, order, &parts),
                    None => drop(lists),
                }
                // (A part that had no list is one all the same.)
                QUEUED.fetch_sub(1 + parts.len() as u64, Relaxed);
                for (fence, value) in signals {
                    late_or_now_owned(fence, value);
                }
            }
            Job::Signal(fence, value) => {
                late_or_now_owned(fence, value);
            }
            Job::Present(texture, overlay, shown) => {
                if let Some((texture, state)) = texture {
                    // (Where its lists were not translated when the title
                    // presented: the state they left it in.)
                    let state = if state == u32::MAX { texture.state.load(Relaxed) } else { state };
                    let over = overlay.as_ref().map(|(ov, ov_state)| {
                        let st = if *ov_state == u32::MAX { ov.state.load(Relaxed) } else { *ov_state };
                        (&ov.texture, st)
                    });
                    super::show_planes(&texture.texture, state, over, shown);
                }
                QUEUED.fetch_sub(1, Relaxed);
            }
        }
        // (The mark was this submission's alone.)
        crate::port_journal::set_mark(0);
        if let Some(began) = began {
            STATS[BUSY].fetch_add(began.elapsed().as_micros() as u64, Relaxed);
        }
    }
}

static LANE: Lane<Job> = Lane::new();

thread_local! {
    /// Whether the parts joined into the submission being made came from more
    /// than one of the title's queues (the card's stamps, `VICTORY_CARD_SPANS`).
    static JOIN_MIXED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static JOIN_NEEDS_WAIT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Submissions and presents in the line that have not been given to the host
/// yet.
static QUEUED: AtomicU64 = AtomicU64::new(0);

/// Since the last frame-rate line: submissions put in the line, presents, the
/// times they found things in it (the sum of their numbers) and the most; what
/// threads of the title waited, in microseconds, for room in the line, at a
/// present, and for a drain, and the drains; what our thread worked; waits
/// not met at a present.
static STATS: [AtomicU64; 11] = [const { AtomicU64::new(0) }; 11];
const RUNS: usize = 0;
const PRESENTS: usize = 1;
const DEPTH: usize = 2;
const DEEPEST: usize = 3;
const ROOM: usize = 4;
const AT_PRESENT: usize = 5;
const DRAINING: usize = 6;
const DRAINS: usize = 7;
const BUSY: usize = 8;
const FORCED: usize = 9;
/// Parts prepared together with the one before them.
const JOINED: usize = 10;

/// Since the last frame-rate line, with [`crate::host::joins`]: what ended
/// the taking along behind a submission (each prepared pass ends at one).
/// Every pass of the preparing thread asks the write watch, flushes its
/// refreshes, snapshots and sends once: 17.6 passes a frame for 38
/// submissions in the runs of 2026-11-27.
static JOIN_ENDS: [AtomicU64; 10] = [const { AtomicU64::new(0) }; 10];
/// Its queue had nothing more in the line.
const END_EMPTY: usize = 0;
/// Lists still being translated came next.
const END_UNTRANSLATED: usize = 1;
/// A wait for a memory value not met, nor met by the parts taken.
const END_VALUE: usize = 2;
/// A fence wait not met, nor signalled by the parts taken.
const END_FENCE: usize = 3;
/// `VICTORY_JOIN_PARTS` parts taken.
const END_PARTS: usize = 4;
/// `VICTORY_JOIN_LISTS` lists taken.
const END_LISTS: usize = 5;
/// The next part has a title buffer copy or a step of ours on the CPU.
const END_CPU_STEP: usize = 6;
/// The next part reads on the CPU what those taken write.
const END_READS: usize = 7;
/// A present.
const END_PRESENT: usize = 8;
/// Anything else.
const END_OTHER: usize = 9;

/// Since the last frame-rate line: waits for memory values that ended a
/// taking along ([`Work::borrow_seen`]), those another queue's part already
/// in the line writes, the entries of that queue up to it (their sum), and
/// with `VICTORY_JOIN_BORROW=1` those taken along after them and those
/// where taking them stopped.
static BORROW: [AtomicU64; 5] = [const { AtomicU64::new(0) }; 5];
const B_SEEN: usize = 0;
const B_FOUND: usize = 1;
const B_ENTRIES: usize = 2;
const B_TAKEN: usize = 3;
const B_STOPPED: usize = 4;
/// Of `B_STOPPED`, by what stopped it (the `END_*` numbers).
static BORROW_STOPS: [AtomicU64; 10] = [const { AtomicU64::new(0) }; 10];

/// The most entries of another queue looked at, and taken, for one wait.
const BORROW_DEPTH: usize = 8;

thread_local! {
    /// Another queue's entries are being taken along for a wait
    /// ([`Work::borrowing`]), and what [`Work::take_along`] last refused
    /// meanwhile.
    static BORROWING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static BORROW_STOPPED_AT: std::cell::Cell<usize> = const { std::cell::Cell::new(usize::MAX) };
}

/// Whether ready heads of other title queues coalesce into the same host
/// submission when all title queues target one host queue
/// (`VICTORY_JOIN_CROSS_QUEUE`; on by default unless `=0`).
fn join_cross_queue_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_JOIN_CROSS_QUEUE").as_deref() != Some(std::ffi::OsStr::new("0")))
}

/// Whether a wait for a memory value that ends a taking along takes in the
/// other queue's parts already in the line that write it
/// (`VICTORY_JOIN_BORROW=1`; off by default). On the console the waiting
/// queue stalls until the other queue's bottom-of-pipe write
/// (`WriteValueBottomOfPipeX`) lands; here every title queue goes to the
/// one host queue in the line's order, so doing the writer's part first and
/// then what is behind the wait is one of the orders the console allows.
fn borrow_on() -> bool {
    #[cfg(feature = "diagnostics")]
    if let Some(on) = crate::ab::pick("VICTORY_JOIN_BORROW") {
        return on;
    }
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = std::env::var_os("VICTORY_JOIN_BORROW").is_some_and(|v| v == "1");
        if on {
            tracing::info!("a wait for a memory value takes in the other queue's parts already in the line that write it (VICTORY_JOIN_BORROW=1)");
        }
        on
    })
}

/// How many submissions may be in the line when a submit call returns
/// (`VICTORY_SUBMIT_DEPTH`; 64: about two frames of the title's).
fn runs_most() -> usize {
    static MOST: OnceLock<usize> = OnceLock::new();
    *MOST.get_or_init(|| number("VICTORY_SUBMIT_DEPTH").unwrap_or(64).max(1))
}

/// How many presents may be in the line when a present call returns
/// (`VICTORY_SUBMIT_FRAMES`; 1: the frame before is sent, this one may not be;
/// 0: both are).
fn frames_most() -> usize {
    static MOST: OnceLock<usize> = OnceLock::new();
    *MOST.get_or_init(|| number("VICTORY_SUBMIT_FRAMES").unwrap_or(1))
}

fn number(name: &str) -> Option<usize> {
    std::env::var(name).ok()?.trim().parse().ok()
}

thread_local! {
    /// This is the thread that does what is in the line.
    static OURS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Whether submissions are prepared by a thread of ours
/// (`VICTORY_ASYNC_SUBMIT=1`; needs flights with the present sent ahead, as
/// the relay has them, and lists cut at their waits).
pub(super) fn on() -> bool {
    // Diagnostics: on and off while the title runs (`crate::ab`).
    #[cfg(feature = "diagnostics")]
    if let Some(on) = crate::ab::pick("VICTORY_ASYNC_SUBMIT") {
        return on && started();
    }
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        (std::env::var_os("VICTORY_ASYNC_SUBMIT").is_some_and(|v| v == "1") || crate::list::thin::wanted()) && started()
    })
}

/// The line is about to be left for the way without it: everything in it is
/// done first. (At a present, by the title's thread that submits.)
#[cfg(feature = "diagnostics")]
pub(super) fn leave() {
    LANE.wait_presents(0);
    LANE.drain();
}

/// Starts the thread, once: whether there is one.
fn started() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        if !crate::host::late_free_present() || !super::cuts() {
            tracing::warn!("VICTORY_ASYNC_SUBMIT=1 needs the relay and lists cut at their waits: submissions are prepared by the thread that makes them");
            return false;
        }
        let worker = || {
            use windows_sys::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_ABOVE_NORMAL};
            // SAFETY: this thread's own priority.
            unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_ABOVE_NORMAL) };
            crate::cores::keep_on_fast_cores("victory-submit");
            OURS.set(true);
            let ended = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| LANE.serve()));
            if ended.is_err() {
                // Nothing would ever be sent again, and the title's thread
                // would stand at its next present for good.
                crate::host::fail(format_args!("the thread that prepares and sends submissions panicked"));
            }
        };
        match std::thread::Builder::new().name("victory-submit".into()).spawn(worker) {
            Ok(_) => {
                tracing::info!(
                    frames = frames_most(),
                    runs = runs_most(),
                    "submissions are prepared and sent by a thread of ours, not by the thread that submits (VICTORY_ASYNC_SUBMIT=1)"
                );
                true
            }
            Err(e) => {
                tracing::warn!(error = %e, "no thread to prepare submissions: the threads that make them do");
                false
            }
        }
    })
}

/// Submissions in the line that the host has not begun
/// (`crate::host::retire` waits for them too).
pub(super) fn queued() -> u64 {
    QUEUED.load(Relaxed)
}

/// Something a queue may stand at moved.
pub(super) fn wake() {
    LANE.wake();
}

/// This thread does work the line waits for.
pub(super) fn no_drain_here() {
    OURS.set(true);
}

/// Before something that has to see the submissions made so far sent: they
/// are, as far as they are free to run. Not on our own thread, which is
/// inside one of them.
pub(super) fn drain() {
    if OURS.get() {
        return;
    }
    let began = Instant::now();
    LANE.drain();
    STATS[DRAINING].fetch_add(began.elapsed().as_micros() as u64, Relaxed);
    STATS[DRAINS].fetch_add(1, Relaxed);
}

/// Monotonic submission sequence for R2 prep FIFO ordering.
static PREP_SEQ: AtomicU64 = AtomicU64::new(1);

/// A submission of `lists` to queue `this`.
pub(super) fn submit(this: This, lists: &[This]) {
    let queue = this as usize;
    let seq = PREP_SEQ.fetch_add(1, Relaxed);
    let behind_wait = LANE.has_wait(queue);
    if crate::list::thin::on() {
        let recordings = crate::list::thin::submitted(lists);
        if recordings.is_empty() {
            return;
        }
        let claimable = recordings.iter().all(|r| r.claim_prep());
        let prep = crate::host::prep::SubmissionPrep::for_recordings(
            seq,
            queue,
            claimable.then(|| recordings.clone()),
            behind_wait,
        );
        let left = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(recordings.len()));
        for r in recordings.iter() {
            let left = left.clone();
            let prep = prep.clone();
            r.on_done(move || {
                if left.fetch_sub(1, std::sync::atomic::Ordering::AcqRel) == 1 {
                    prep.mark_ready();
                }
            });
        }
        let before = QUEUED.fetch_add(1, Relaxed);
        STATS[DEPTH].fetch_add(before, Relaxed);
        STATS[DEEPEST].fetch_max(before + 1, Relaxed);
        LANE.push(queue, [Job::Lists(queue, recordings, prep)]);
        room(before + 1);
        return;
    }
    let jobs = jobs_of(this, lists, None);
    // Attach R2 / M4 prep to the un-waited front `Job::Run` (if any).
    if let Some(Job::Run(_, taken, _)) = jobs.first() {
        let prep = crate::host::prep::SubmissionPrep::for_detached(seq, queue, taken, behind_wait);
        for d in taken {
            d.host().set_prep(prep.clone(), 0);
        }
    }
    let runs = jobs.iter().filter(|j| j.runs()).count() as u64;
    let before = QUEUED.fetch_add(runs, Relaxed);
    STATS[RUNS].fetch_add(runs, Relaxed);
    STATS[DEPTH].fetch_add(before, Relaxed);
    STATS[DEEPEST].fetch_max(before + runs, Relaxed);
    LANE.push(queue, jobs);
    room(before + runs);
}

/// Waits for room in the line, with `queued` submissions in it.
fn room(queued: u64) {
    if queued > runs_most() as u64 {
        let began = Instant::now();
        let _waiting = crate::timeline::span("a submission waits for room in the line");
        LANE.wait_runs(runs_most());
        STATS[ROOM].fetch_add(began.elapsed().as_micros() as u64, Relaxed);
    }
}

/// What a submission of `lists` is in the line.
fn jobs_of(this: This, lists: &[This], prep: Option<std::sync::Arc<crate::host::prep::SubmissionPrep>>) -> Vec<Job> {
    let queue = this as usize;
    // In one piece up to the first list that waits for a memory value, as
    // `super::submit_cut` runs them; the rest part by part.
    let first = lists.iter().position(|&l| crate::list::cut_list(l)).unwrap_or(lists.len());
    #[cfg(feature = "diagnostics")]
    crate::capture::op(queue, || {
        let named: Vec<String> = lists
            .iter()
            .map(|&l| match crate::list::host_list(l) {
                Some(h) => format!("{:#x}", std::ptr::from_ref(h) as usize),
                None => format!("title {l:?}"),
            })
            .collect();
        format!(
            "SUBMIT queue kind {} lists {named:?} to the line (the first {first} in one piece)",
            super::queue(this).kind
        )
    });
    let mut jobs: Vec<Job> = Vec::new();
    let mut part_idx = 0usize;
    if first > 0 {
        let (taken, order) = crate::list::detach(&lists[..first]);
        if let Some(prep) = &prep {
            for d in &taken {
                d.host().set_prep(prep.clone(), part_idx);
            }
        }
        jobs.push(Job::Run(queue, taken, order));
    }
    if first < lists.len() {
        for (waits, taken, order) in crate::list::detach_parts(&lists[first..]) {
            if !waits.is_empty() {
                part_idx += 1;
            }
            if let Some(prep) = &prep {
                for d in &taken {
                    d.host().set_prep(prep.clone(), part_idx);
                }
            }
            jobs.extend(waits.into_iter().map(Job::Value));
            jobs.push(Job::Run(queue, taken, order));
        }
    }
    jobs
}

/// A signal behind the flights in the air (the line owns the reference
/// [`crate::fence::FenceRef`] it is given, so the fence cannot go while the
/// signal waits), or now if none fly: the reference comes back and is
/// released after setting the fence. (`late_signal`'s owned path: no
/// retain/release pair for a signal that is set here.)
fn late_or_now_owned(fence: crate::fence::FenceRef, value: u64) {
    if let Err(fence) = crate::host::late_signal(fence, value) {
        crate::fence::set(fence.as_this(), value);
    }
}

/// A signal of queue `this`: behind what it has in the line; if that is
/// nothing, behind the flights in the air, or now. The job (and, behind the
/// flights, the line) owns the fence's reference, so a title that releases
/// the fence while its signal still waits here cannot free it under us.
pub(super) fn signal(this: This, fence: This, value: u64) {
    LANE.push_behind_lazy(
        this as usize,
        false,
        || Job::Signal(crate::fence::FenceRef::retain(fence), value),
        || {
            // (Nothing queued it: a reference is taken only if the signal
            // really goes behind the flights.)
            if !crate::host::late_signal_borrowed(fence, value) {
                crate::fence::set(fence, value);
            }
        },
    );
}

/// Queue `this` waits for `fence`: nothing if it has nothing in the line and
/// the fence is there already.
pub(super) fn wait(this: This, fence: This, value: u64) {
    let always = crate::fence::completed(fence) < value;
    LANE.push_behind_lazy(
        this as usize,
        always,
        || Job::Wait(crate::fence::FenceRef::retain(fence), value),
        || {},
    );
}

/// A present on queue `this` of `texture`, in the state the lists recorded so
/// far leave it in.
pub(super) fn present(
    this: This,
    texture: Option<(std::sync::Arc<crate::resource::HostTexture>, u32)>,
    overlay: Option<(std::sync::Arc<crate::resource::HostTexture>, u32)>,
    shown: super::Shown,
) {
    QUEUED.fetch_add(1, Relaxed);
    STATS[PRESENTS].fetch_add(1, Relaxed);
    LANE.push(this as usize, [Job::Present(texture, overlay, shown)]);
    let began = Instant::now();
    let _waiting = crate::timeline::span("a present waits for the one before it to be sent");
    LANE.wait_presents(frames_most());
    STATS[AT_PRESENT].fetch_add(began.elapsed().as_micros() as u64, Relaxed);
}

/// For the frame-rate line.
/// Per-frame wait breakdown `(empty_ms, thin_ms)` for the 5-second FPS line.
/// When `reset` is true (non-stats runs where [`line`] is not called), drains
/// `STOOD` so counters stay scoped to the 1-second window.
pub(super) fn stood_ms(frames: f64, reset: bool) -> (f64, f64) {
    let read = |idx: usize| {
        let us = if reset {
            STOOD[idx].swap(0, Relaxed)
        } else {
            STOOD[idx].load(Relaxed)
        };
        us as f64 / 1000.0 / frames
    };
    let empty = read(STOOD_EMPTY);
    let thin = read(STOOD_LISTS);
    if reset {
        STOOD[STOOD_FENCE].store(0, Relaxed);
        STOOD[STOOD_VALUE].store(0, Relaxed);
        STOOD[STOOD_OTHER].store(0, Relaxed);
    }
    (empty, thin)
}

pub(super) fn line(frames: f64) {
    let s: Vec<f64> = STATS.iter().map(|s| s.swap(0, Relaxed) as f64).collect();
    let ms = |i: usize| s[i] / 1000.0 / frames;
    tracing::info!(
        "submissions prepared by a thread of ours, per frame (VICTORY_ASYNC_SUBMIT): {:.1} in {:.1} presents, {:.1} in the line \
         when one was added (at most {:.0}); that thread worked {:.1} ms; threads of the title waited {:.1} ms for room in the \
         line, {:.1} ms at presents, {:.1} ms in {:.1} drains; waits not met at a present {:.2}; {:.1} of the \
         submissions were prepared together with the one before them (VICTORY_JOIN_PARTS)",
        s[RUNS] / frames,
        s[PRESENTS] / frames,
        s[DEPTH] / s[RUNS].max(1.0),
        s[DEEPEST],
        ms(BUSY),
        ms(ROOM),
        ms(AT_PRESENT),
        ms(DRAINING),
        s[DRAINS] / frames,
        s[FORCED] / frames,
        s[JOINED] / frames
    );
    if crate::host::joins().0 >= 2 {
        let e: Vec<f64> = JOIN_ENDS.iter().map(|s| s.swap(0, Relaxed) as f64 / frames).collect();
        let (most, most_lists) = crate::host::joins();
        tracing::info!(
            "what ended the parts prepared together, per frame: nothing more of the queue in the line {:.1}, lists not \
             translated yet {:.1}, a wait for a memory value not met {:.1}, a fence wait not met {:.1}, {most} parts \
             (VICTORY_JOIN_PARTS) {:.1}, {most_lists} lists (VICTORY_JOIN_LISTS) {:.1}, a buffer copy or a step of ours on the CPU \
             {:.1}, CPU reads of what the parts before write {:.1}, a present {:.1}, other {:.1}",
            e[END_EMPTY],
            e[END_UNTRANSLATED],
            e[END_VALUE],
            e[END_FENCE],
            e[END_PARTS],
            e[END_LISTS],
            e[END_CPU_STEP],
            e[END_READS],
            e[END_PRESENT],
            e[END_OTHER],
        );
        let b: Vec<f64> = BORROW.iter().map(|s| s.swap(0, Relaxed) as f64).collect();
        let stops: Vec<f64> = BORROW_STOPS.iter().map(|s| s.swap(0, Relaxed) as f64 / frames).collect();
        tracing::info!(
            "waits for memory values that ended a pass, per frame: {:.1}; of them written by another queue's part already in \
             the line {:.1} ({:.1} of its entries up to it on average); taken along after those entries (VICTORY_JOIN_BORROW=1) \
             {:.1}, stopped {:.1} (by a wait not met {:.1}, a fence {:.1}, {most} parts {:.1}, {most_lists} lists {:.1}, a step \
             on the CPU {:.1}, CPU reads {:.1})",
            b[B_SEEN] / frames,
            b[B_FOUND] / frames,
            b[B_ENTRIES] / b[B_FOUND].max(1.0),
            b[B_TAKEN] / frames,
            b[B_STOPPED] / frames,
            stops[END_VALUE],
            stops[END_FENCE],
            stops[END_PARTS],
            stops[END_LISTS],
            stops[END_CPU_STEP],
            stops[END_READS],
        );
        let r = crate::host::join_reads_take().map(|n| n as f64 / frames);
        tracing::info!(
            "parts not prepared with those before them for a step of theirs on the CPU that reads what those write, per frame, \
             by the step: a fill of upload memory {:.1}, a texture's upload {:.1}, a buffer copy {:.1}, a copy at its place \
             {:.1}, what a copy at its place writes {:.1}",
            r[0],
            r[1],
            r[2],
            r[3],
            r[4]
        );
    }
    let stood: Vec<f64> = STOOD.iter().map(|s| s.swap(0, Relaxed) as f64 / 1000.0 / frames).collect();
    tracing::info!(
        "the line's thread stood with nothing free to run, per frame: {:.1} ms with nothing in the line (the title had not \
         submitted), {:.1} ms at lists not yet translated (VICTORY_THIN), {:.1} ms at a queue's fence, {:.1} ms at a value in \
         memory, {:.1} ms at something else",
        stood[STOOD_EMPTY],
        stood[STOOD_LISTS],
        stood[STOOD_FENCE],
        stood[STOOD_VALUE],
        stood[STOOD_OTHER]
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    type Log = Arc<Mutex<Vec<String>>>;

    /// A job of a test: what it stands at, and what it does.
    enum T {
        /// Stands until the fence has the value.
        Wait(usize, u64),
        Run(&'static str, Log),
        /// Runs once the gate is open: a submission that takes long.
        Slow(&'static str, Log, Arc<(Mutex<bool>, Condvar)>),
        Signal(usize, u64, Log),
        Present(&'static str, Log),
        /// Takes others of its kind, waits that are met, and signals along.
        Group(Vec<&'static str>, Log, Vec<(usize, u64)>),
        /// A wait for a memory value: met in a group that has a part of that
        /// name (it writes it); free to go alone otherwise.
        Value(&'static str),
        /// Stands for a group of that name; the line it is in.
        Folded(&'static str, Log, Arc<Lane<T>>),
    }

    impl Work for T {
        type Ask = (usize, u64);
        fn ask(&self) -> Option<(usize, u64)> {
            match self {
                &T::Wait(fence, value) => Some((fence, value)),
                _ => None,
            }
        }
        fn met(ask: &(usize, u64)) -> bool {
            crate::fence::completed(ask.0 as This) >= ask.1
        }
        fn shows(&self) -> bool {
            matches!(self, T::Present(..))
        }
        fn runs(&self) -> bool {
            matches!(self, T::Run(..) | T::Slow(..) | T::Group(..) | T::Folded(..))
        }
        fn folded(&self) -> bool {
            matches!(self, T::Folded(..))
        }
        fn unfold(self) -> Vec<T> {
            match self {
                T::Folded(name, log, _) => vec![T::Group(vec![name], log, Vec::new())],
                other => vec![other],
            }
        }
        fn before_unfold(&self) {
            if let T::Folded(name, log, lane) = self {
                let free = lane.state.try_lock().is_ok();
                log.lock().unwrap().push(format!("{name} {}", if free { "free" } else { "under the line's lock" }));
            }
        }
        fn take_along(&mut self, next: T) -> Result<bool, T> {
            let T::Group(names, _, signals) = self else {
                return Err(next);
            };
            match next {
                T::Group(more, ..) if names.len() < 3 => {
                    names.extend(more);
                    Ok(true)
                }
                T::Wait(f, v) if crate::fence::completed(f as This) >= v || signals.contains(&(f, v)) => Ok(false),
                T::Signal(f, v, _) => {
                    signals.push((f, v));
                    Ok(false)
                }
                T::Value(label) if names.contains(&label) => Ok(false),
                other => Err(other),
            }
        }
        fn borrows(&self) -> bool {
            matches!(self, T::Value(_))
        }
        fn meets(&self, wait: &T) -> bool {
            matches!((self, wait), (T::Group(names, ..), T::Value(label)) if names.contains(label))
        }
        fn join_cross_queue() -> bool {
            CROSS_QUEUE_HERE.get()
        }
        fn borrow_on() -> bool {
            BORROW_HERE.get()
        }
        fn borrow_seen(queue: usize, _wait: &T, writer: Option<(usize, usize)>) {
            SEEN.with(|s| s.borrow_mut().push((queue, writer)));
        }
        fn borrow_done(taken: bool) {
            DONE.with(|d| d.borrow_mut().push(taken));
        }
        fn go(self, forced: bool) {
            match self {
                T::Value(_) | T::Folded(..) => {}
                T::Wait(..) => {
                    if forced {
                        FORCED_HERE.with(|f| f.set(f.get() + 1));
                    }
                }
                T::Run(name, log) | T::Present(name, log) => log.lock().unwrap().push(name.into()),
                T::Slow(name, log, gate) => {
                    let mut open = gate.0.lock().unwrap();
                    while !*open {
                        open = gate.1.wait(open).unwrap();
                    }
                    log.lock().unwrap().push(name.into());
                }
                T::Signal(fence, value, log) => {
                    log.lock().unwrap().push(format!("signal {value}"));
                    crate::fence::set(fence as This, value);
                }
                T::Group(names, log, signals) => {
                    log.lock().unwrap().push(names.join("+"));
                    for (fence, value) in signals {
                        crate::fence::set(fence as This, value);
                    }
                }
            }
        }
        fn mark_now() -> u64 {
            NOW.get()
        }
        fn mark_later() -> u64 {
            LATER.get()
        }
        fn marked(&mut self, mark: u64) {
            let name = match self {
                T::Run(name, _) | T::Slow(name, ..) => name.to_string(),
                T::Group(names, ..) => names.join("+"),
                _ => "?".into(),
            };
            MARKS.with(|m| m.borrow_mut().push((name, mark)));
        }
        fn prep_wait_passed(queue: usize) {
            PREP_FLOORS.with(|p| p.borrow_mut().push(queue));
        }
    }

    thread_local! {
        static FORCED_HERE: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
        /// What [`Work::mark_now`] and [`Work::mark_later`] give in a test.
        static NOW: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
        static LATER: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
        /// The marks submissions were done with, by name.
        static MARKS: std::cell::RefCell<Vec<(String, u64)>> = const { std::cell::RefCell::new(Vec::new()) };
        /// Queues that passed a `raises()` wait (`Work::prep_wait_passed`).
        static PREP_FLOORS: std::cell::RefCell<Vec<usize>> = const { std::cell::RefCell::new(Vec::new()) };
        /// [`Work::borrow_on`] in a test, and what the line said of the
        /// waits that ended a taking along and of the borrowings.
        static CROSS_QUEUE_HERE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
        static BORROW_HERE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
        static SEEN: std::cell::RefCell<Vec<(usize, Option<(usize, usize)>)>> = const { std::cell::RefCell::new(Vec::new()) };
        static DONE: std::cell::RefCell<Vec<bool>> = const { std::cell::RefCell::new(Vec::new()) };
    }

    /// What is prepared ahead is waited for before its parts take its place,
    /// alone in the line or behind a submission that takes it along, and not
    /// under the line's lock: what that waits for may wait for a thread that
    /// wants it.
    #[test]
    fn who_waits_for_a_folded_one_does_not_hold_the_line() {
        let log: Log = Default::default();
        let lane = Arc::new(Lane::new());
        lane.push(1, [T::Folded("a", log.clone(), lane.clone()), T::Folded("b", log.clone(), lane.clone())]);
        look(&lane);
        assert_eq!(*log.lock().unwrap(), ["a free", "b free", "a+b"]);
    }

    /// A wait for a memory value that ends a taking along: the line finds
    /// the other queue's part that writes it, and with the switch takes that
    /// queue's entries along up to it, then the wait and what follows; the
    /// other queue's order is kept, a frame's present is not passed, and
    /// what cannot be taken stays at its place.
    #[test]
    fn a_wait_takes_in_the_other_queues_part_that_writes_it() {
        let log: Log = Default::default();
        let part = |name| T::Group(vec![name], log.clone(), Vec::new());
        let fill = |lane: &Lane<T>| {
            lane.push(1, [part("a"), T::Value("wX"), part("b")]);
            lane.push(2, [part("c"), part("wX"), part("d")]);
        };
        // Without the switch: said, not taken.
        BORROW_HERE.set(false);
        let lane = Lane::new();
        fill(&lane);
        look(&lane);
        assert_eq!(SEEN.take(), [(1, Some((2, 2)))]);
        assert!(DONE.take().is_empty());
        assert_eq!(*log.lock().unwrap(), ["a", "b", "c+wX+d"]);
        log.lock().unwrap().clear();
        // With it: the other queue's entries up to the writer, the wait, then
        // the rest of the queue (three parts at most in a group here).
        BORROW_HERE.set(true);
        let lane = Lane::new();
        fill(&lane);
        look(&lane);
        assert_eq!(SEEN.take(), [(1, Some((2, 2)))]);
        assert_eq!(DONE.take(), [true]);
        assert_eq!(*log.lock().unwrap(), ["a+c+wX", "b", "d"]);
        let state = lane.lock();
        assert_eq!((state.runs, state.items.len()), (0, 0));
        drop(state);
        log.lock().unwrap().clear();
        // Nothing writes it: said, and the queue goes on alone.
        let lane = Lane::new();
        lane.push(1, [part("a"), T::Value("wY"), part("b")]);
        lane.push(2, [part("c")]);
        look(&lane);
        assert_eq!(SEEN.take(), [(1, None)]);
        assert!(DONE.take().is_empty());
        assert_eq!(*log.lock().unwrap(), ["a", "b", "c"]);
        log.lock().unwrap().clear();
        // The writer is behind a present: not looked at.
        let lane = Lane::new();
        lane.push(1, [part("a"), T::Value("wX"), part("b")]);
        lane.push(2, [T::Present("present", log.clone()), part("wX")]);
        look(&lane);
        assert_eq!(SEEN.take(), [(1, None)]);
        assert_eq!(*log.lock().unwrap(), ["a", "b", "present", "wX"]);
        log.lock().unwrap().clear();
        // The other queue stands at a fence before the writer: taking stops
        // there, the wait is not taken, every entry stays at its place.
        let f = fence();
        let lane = Lane::new();
        lane.push(1, [part("a"), T::Value("wX"), part("b")]);
        lane.push(2, [T::Wait(f, 9), part("wX")]);
        let limit = lane.lock().next;
        lane.look(limit);
        assert_eq!(SEEN.take(), [(1, Some((2, 2)))]);
        assert_eq!(DONE.take(), [false]);
        assert_eq!(*log.lock().unwrap(), ["a", "b"]);
        crate::fence::set(f as This, 9);
        look(&lane);
        assert_eq!(*log.lock().unwrap(), ["a", "b", "wX"]);
        let state = lane.lock();
        assert_eq!((state.runs, state.items.len()), (0, 0));
        drop(state);
        log.lock().unwrap().clear();
        // Taken part way (the group is full before the writer): what was
        // taken stays taken, the rest at its place, in the queue's order.
        let lane = Lane::new();
        lane.push(1, [part("a"), part("a2"), T::Value("wX"), part("b")]);
        lane.push(2, [part("c"), part("wX")]);
        look(&lane);
        assert_eq!(DONE.take(), [false]);
        SEEN.take();
        assert_eq!(*log.lock().unwrap(), ["a+a2+c", "b", "wX"]);
        BORROW_HERE.set(false);
    }

    /// Renderer port #7: a submission is done with the mark taken when it
    /// was put in the line, or, behind a wait of its queue, at least the one
    /// taken when that wait went (what is behind a wait may be written only
    /// before it is met); one taken along with others, the highest of all.
    #[test]
    fn a_submission_needs_what_was_written_before_it_and_its_queues_waits() {
        let lane = Lane::new();
        let log: Log = Default::default();
        let f = fence();
        let run = |name| T::Run(name, log.clone());
        NOW.set(5);
        lane.push(1, [run("a")]);
        NOW.set(6);
        lane.push(1, [T::Wait(f, 1), run("b")]);
        look(&lane);
        assert_eq!(MARKS.take(), [("a".to_string(), 5)], "b stands at its wait");
        // The wait is met later; what b reads may have been written just
        // before that.
        LATER.set(9);
        crate::fence::set(f as This, 1);
        look(&lane);
        assert_eq!(MARKS.take(), [("b".to_string(), 9)]);
        // Another queue went past no wait; this one did, for good.
        NOW.set(7);
        lane.push(2, [run("c")]);
        NOW.set(3);
        lane.push(1, [run("d")]);
        look(&lane);
        assert_eq!(MARKS.take(), [("c".to_string(), 7), ("d".to_string(), 9)]);
        // Taken along: a met wait between two parts raises them both.
        let part = |name| T::Group(vec![name], log.clone(), Vec::new());
        NOW.set(10);
        LATER.set(12);
        lane.push(3, [part("x"), T::Wait(f, 1), part("y")]);
        look(&lane);
        assert_eq!(MARKS.take(), [("x+y".to_string(), 12)]);
        // A present is no submission: it is told no mark.
        lane.push(3, [T::Present("present", log.clone())]);
        look(&lane);
        assert!(MARKS.take().is_empty());
        assert_eq!(*log.lock().unwrap(), ["a", "b", "c", "d", "x+y", "present"]);
    }

    fn fence() -> usize {
        let mut f = std::ptr::null();
        assert_eq!(crate::fence::create(std::ptr::null(), 0, 0, &crate::fence::FENCE_IIDS[0], &mut f), super::super::S_OK);
        f as usize
    }

    fn value(f: usize) -> u64 {
        crate::fence::completed(f as This)
    }

    fn look(lane: &Lane<T>) {
        let limit = lane.lock().next;
        lane.look(limit);
    }

    /// A queue's order is kept, a wait for another queue's signal holds only
    /// what is behind it on its own queue, and the oldest goes first.
    #[test]
    fn queues_keep_their_order_and_wait_for_each_others_fences() {
        let lane = Lane::new();
        let log: Log = Default::default();
        let f = fence();
        let run = |name| T::Run(name, log.clone());
        // The compute queue waits for what the graphics queue signals later.
        lane.push(2, [T::Wait(f, 1), run("compute")]);
        lane.push(1, [run("draw 1")]);
        lane.push_behind(1, false, T::Signal(f, 1, log.clone()), || panic!("the queue is not empty"));
        lane.push(1, [run("draw 2")]);
        look(&lane);
        assert_eq!(*log.lock().unwrap(), ["draw 1", "signal 1", "compute", "draw 2"]);
        assert_eq!(value(f), 1);
        // Nothing in the line: a signal is at once.
        let mut done = false;
        lane.push_behind(1, false, T::Signal(f, 2, log.clone()), || done = true);
        assert!(done);
    }

    /// A submission takes what follows it in its queue along, up to what it
    /// cannot take, which stays at its place; the counts come out even.
    #[test]
    fn submissions_take_those_behind_them_along() {
        let lane = Lane::new();
        let log: Log = Default::default();
        let f = fence();
        let part = |name| T::Group(vec![name], log.clone(), Vec::new());
        lane.push(1, [part("a"), T::Wait(f, 0), part("b")]);
        lane.push(2, [part("other queue"), T::Wait(f, 1), part("behind a's signal")]);
        lane.push(1, [T::Signal(f, 1, log.clone()), T::Wait(f, 1), part("c"), part("d")]);
        lane.push(1, [T::Wait(f, 9), part("held"), T::Present("present", log.clone()), part("next frame")]);
        // What came after the look was asked for is not touched.
        let limit = lane.lock().next;
        lane.push(1, [part("later")]);
        lane.look(limit);
        assert_eq!(
            *log.lock().unwrap(),
            ["a+b+c", "other queue+behind a's signal", "d", "held", "present", "next frame"],
            "{:?}",
            lane.lock().items.len()
        );
        look(&lane);
        assert_eq!(log.lock().unwrap().last().unwrap(), "later");
        let state = lane.lock();
        assert_eq!((state.presents, state.runs, state.items.len()), (0, 0, 0));
    }

    /// A wait that nothing meets holds its queue until a present, which
    /// comes behind everything given before it and before what comes after.
    #[test]
    fn a_present_goes_behind_everything_before_it_met_or_not() {
        let lane = Lane::new();
        let log: Log = Default::default();
        let f = fence();
        let run = |name| T::Run(name, log.clone());
        lane.push(2, [T::Wait(f, 9), run("held")]);
        lane.push(1, [run("draw")]);
        look(&lane);
        assert_eq!(*log.lock().unwrap(), ["draw"], "the wait holds its queue and no other");
        lane.push(1, [T::Present("present", log.clone())]);
        lane.push(1, [run("next frame")]);
        lane.push(2, [T::Wait(f, 10), run("held again")]);
        look(&lane);
        assert_eq!(*log.lock().unwrap(), ["draw", "held", "present", "next frame"]);
        assert_eq!(FORCED_HERE.get(), 1);
        // The second wait is met by a signal of the CPU.
        crate::fence::set(f as This, 10);
        look(&lane);
        assert_eq!(log.lock().unwrap().last().unwrap(), "held again");
        assert_eq!(FORCED_HERE.get(), 1);
        let state = lane.lock();
        assert_eq!((state.presents, state.runs, state.items.len()), (0, 0, 0));
    }

    /// With the thread: a fence behind a submission is not reached before the
    /// submission has been done, presents hold the title back a frame later,
    /// and a drain comes back when everything was done.
    #[test]
    fn the_title_goes_on_and_is_told_in_order() {
        let lane: &'static Lane<T> = Box::leak(Box::new(Lane::new()));
        std::thread::spawn(|| lane.serve());
        let log: Log = Default::default();
        let f = fence();
        let gate = Arc::new((Mutex::new(false), Condvar::new()));
        lane.push(1, [T::Slow("slow", log.clone(), gate.clone())]);
        lane.push_behind(1, false, T::Signal(f, 1, log.clone()), || panic!("behind the submission"));
        lane.push(1, [T::Present("present 1", log.clone())]);
        // One present may be in the line: this returns with it there.
        lane.wait_presents(1);
        assert_eq!(value(f), 0);
        assert!(log.lock().unwrap().is_empty());
        // A fence behind a submission being done (no longer in the line).
        while lane.lock().running.is_none() {
            std::thread::yield_now();
        }
        lane.push(1, [T::Run("second", log.clone())]);
        lane.push(1, [T::Present("present 2", log.clone())]);
        let opener = {
            let gate = gate.clone();
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(20));
                *gate.0.lock().unwrap() = true;
                gate.1.notify_all();
            })
        };
        lane.wait_presents(1);
        assert!(value(f) == 1, "the first frame was done");
        lane.drain();
        assert_eq!(*log.lock().unwrap(), ["slow", "signal 1", "present 1", "second", "present 2"]);
        opener.join().unwrap();
        // A wait the CPU meets without telling anybody; a drain does not
        // stand at it.
        lane.push(1, [T::Wait(f, 5), T::Run("after the wait", log.clone())]);
        lane.drain();
        assert_eq!(log.lock().unwrap().len(), 5);
        lane.wait_runs(0);
        crate::fence::set(f as This, 5);
        while log.lock().unwrap().len() < 6 {
            std::thread::yield_now();
        }
    }

    /// R2 wait-floor and `has_wait`: a queued wait is visible per queue, and
    /// passing a `raises()` wait notifies `prep_wait_passed` for that queue alone.
    #[test]
    fn r2_wait_floor_raises_per_queue_and_has_wait_tracks_queued_waits() {
        PREP_FLOORS.take();
        let lane = Lane::new();
        let log: Log = Default::default();
        let f = fence();
        let run = |name| T::Run(name, log.clone());
        assert!(!lane.has_wait(1));
        lane.push(1, [T::Wait(f, 1), run("behind_wait")]);
        lane.push(2, [run("other_queue")]);
        assert!(lane.has_wait(1));
        assert!(!lane.has_wait(2));
        look(&lane);
        assert!(lane.has_wait(1), "wait is still unmet");
        assert!(PREP_FLOORS.take().is_empty());
        assert_eq!(*log.lock().unwrap(), ["other_queue"]);

        crate::fence::set(f as This, 1);
        look(&lane);
        assert!(!lane.has_wait(1));
        assert_eq!(PREP_FLOORS.take(), [1]);
        assert_eq!(*log.lock().unwrap(), ["other_queue", "behind_wait"]);
    }

    #[test]
    fn cross_queue_coalescing_merges_ready_heads_respecting_fifo_presents_and_waits() {
        let log: Log = Default::default();
        let part = |name| T::Group(vec![name], log.clone(), Vec::new());
        let f = fence();

        // 1. Ready heads of queue 1 + queue 2 coalesce into one group (max 3 parts).
        CROSS_QUEUE_HERE.set(true);
        let lane = Lane::new();
        lane.push(1, [part("g1")]);
        lane.push(2, [part("c1"), part("c2")]);
        look(&lane);
        assert_eq!(*log.lock().unwrap(), ["g1+c1+c2"]);
        log.lock().unwrap().clear();

        // 2. Never pulls work across a Present barrier.
        let lane = Lane::new();
        lane.push(1, [part("g1")]);
        lane.push(2, [part("c1")]);
        lane.push(1, [T::Present("P", log.clone())]);
        lane.push(2, [part("c_after")]);
        look(&lane);
        assert_eq!(*log.lock().unwrap(), ["g1+c1", "P", "c_after"]);
        log.lock().unwrap().clear();

        // 3. Skips queues blocked on an unmet fence wait without breaking FIFO.
        let lane = Lane::new();
        lane.push(1, [part("g1")]);
        lane.push(2, [T::Wait(f, 1), part("c_blocked")]);
        lane.push(3, [part("c3")]);
        let limit = lane.lock().next;
        assert!(lane.step(limit));
        assert_eq!(*log.lock().unwrap(), ["g1+c3"]);
        assert!(lane.has_wait(2));
        crate::fence::set(f as This, 1);
        look(&lane);
        assert_eq!(*log.lock().unwrap(), ["g1+c3", "c_blocked"]);
        CROSS_QUEUE_HERE.set(false);
    }
}

/// Fence ownership in the line (xmem #830): a queued wait, signal, joined
/// signal or a look's snapshot keeps the fence's COM reference alive after the
/// title releases its own; jobs that are never queued and looks that only ask
/// whether there is a wait take no reference at all.
#[cfg(test)]
mod fence_retention {
    use super::*;

    fn a_fence() -> This {
        let mut f = std::ptr::null();
        assert_eq!(
            crate::fence::create(std::ptr::null(), 0, 0, &crate::fence::FENCE_IIDS[0], &mut f),
            crate::object::S_OK
        );
        f
    }

    fn owners(f: This) -> u32 {
        // SAFETY: a live fence of ours.
        unsafe { &*f }.owners()
    }

    fn release(f: This) -> u32 {
        crate::object::slot::<extern "system" fn(This) -> u32>(f, 0x10)(f)
    }

    #[test]
    fn a_queued_wait_and_its_snapshot_own_the_fence() {
        let f = a_fence();
        assert_eq!(owners(f), 1, "the title's reference");
        let job = Job::Wait(crate::fence::FenceRef::retain(f), 1);
        assert_eq!(owners(f), 2, "the queued wait's own reference");
        let ask = job.ask().expect("a wait stands at the fence");
        assert_eq!(owners(f), 3, "the look's snapshot owns one too");
        drop(job);
        assert_eq!(owners(f), 2, "the snapshot outlives the job it was made from");
        assert!(!Job::met(&ask));
        crate::fence::set(f, 1);
        assert!(Job::met(&ask));
        drop(ask);
        assert_eq!(release(f), 0, "every reference went, in order");
    }

    #[test]
    fn a_look_that_only_asks_takes_no_snapshot() {
        let f = a_fence();
        let job = Job::Wait(crate::fence::FenceRef::retain(f), 1);
        assert_eq!(owners(f), 2);
        assert!(job.has_ask());
        assert_eq!(owners(f), 2, "asking whether it waits retains nothing");
        let ask = job.ask().expect("a wait");
        assert_eq!(owners(f), 3, "a snapshot does");
        drop(ask);
        drop(job);
        assert_eq!(release(f), 0);
    }

    #[test]
    fn joined_signals_keep_the_fences_they_carry() {
        let f = a_fence();
        {
            let joined = Job::Joined(
                0,
                Vec::new(),
                Vec::new(),
                Vec::new(),
                vec![(crate::fence::FenceRef::retain(f), 7)],
            );
            assert_eq!(owners(f), 2);
            let Job::Joined(_, _, _, _, signals) = &joined else {
                unreachable!();
            };
            assert_eq!(signals.len(), 1);
            assert_eq!(signals[0].0.as_this(), f);
            assert_eq!(signals[0].1, 7);
        }
        assert_eq!(release(f), 0, "the joined signal's reference went with the job");
    }

    #[test]
    fn a_signal_done_now_sets_the_fence_and_lets_its_reference_go() {
        let f = a_fence();
        let job = Job::Signal(crate::fence::FenceRef::retain(f), 7);
        assert_eq!(owners(f), 2);
        job.go(false);
        assert_eq!(crate::fence::completed(f), 7);
        assert_eq!(owners(f), 1, "no reference is left behind by a signal set now");
        assert_eq!(release(f), 0);
    }

    #[test]
    fn a_late_signal_with_nothing_in_the_air_gets_its_owned_reference_back() {
        let f = a_fence();
        let owned = crate::fence::FenceRef::retain(f);
        assert_eq!(owners(f), 2);
        let back = crate::host::late_signal(owned, 5)
            .expect_err("nothing is in the air: the signal is set now");
        assert_eq!(owners(f), 2, "the same reference came back, no second retain");
        assert_eq!(crate::fence::completed(f), 0, "not set before the caller sets it");
        crate::fence::set(back.as_this(), 5);
        assert_eq!(crate::fence::completed(f), 5);
        drop(back);
        assert_eq!(release(f), 0);
    }

    #[test]
    fn a_borrowed_late_signal_retains_nothing_unless_queued() {
        let f = a_fence();
        assert!(!crate::host::late_signal_borrowed(f, 5));
        assert_eq!(owners(f), 1, "a signal set now takes no reference");
        assert_eq!(release(f), 0);
    }

    #[test]
    fn a_job_that_is_not_put_behind_anything_is_never_made() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let lane = Lane::<Job>::new();
        let made = AtomicBool::new(false);
        let ran = AtomicBool::new(false);
        lane.push_behind_lazy(
            1,
            false,
            || {
                made.store(true, Ordering::Relaxed);
                Job::Run(0, Vec::new(), Vec::new())
            },
            || ran.store(true, Ordering::Relaxed),
        );
        assert!(!made.load(Ordering::Relaxed), "an immediate job is not constructed");
        assert!(ran.load(Ordering::Relaxed), "the immediate path ran instead");

        // With something of the queue's in the line, the job is made and
        // queued instead.
        lane.push(1, [Job::Run(0, Vec::new(), Vec::new())]);
        made.store(false, Ordering::Relaxed);
        ran.store(false, Ordering::Relaxed);
        lane.push_behind_lazy(
            1,
            false,
            || {
                made.store(true, Ordering::Relaxed);
                Job::Run(0, Vec::new(), Vec::new())
            },
            || ran.store(true, Ordering::Relaxed),
        );
        assert!(made.load(Ordering::Relaxed), "a queued job is constructed");
        assert!(!ran.load(Ordering::Relaxed), "and the immediate path does not run");
    }

    #[test]
    fn wake_event_interrupts_high_res_sleep_immediately() {
        let ev = std::sync::Arc::new(WakeEvent::new());
        // Initialize the handle on the main thread before spawning.
        let _ = ev.raw();
        let ev2 = ev.clone();
        let started = Instant::now();
        let t = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(2));
            ev2.signal();
        });
        // Sleep budget is 500 ms; `signal()` after ~2 ms must interrupt it well before 350 ms.
        ev.wait_high_res_us(500_000);
        let elapsed = started.elapsed();
        t.join().unwrap();
        assert!(
            elapsed < Duration::from_millis(350),
            "WakeEvent failed to interrupt high-res wait early (elapsed {elapsed:?})"
        );
    }

    #[test]
    fn stood_value_spin_uses_met_fast_unless_line_write_gen_advances() {
        use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
        static MET_CALLS: AtomicU32 = AtomicU32::new(0);
        static MET_FAST_CALLS: AtomicU32 = AtomicU32::new(0);
        static READY_FLAG: AtomicBool = AtomicBool::new(false);

        enum SpinJob {
            WaitVal,
        }
        impl Work for SpinJob {
            type Ask = ();
            fn ask(&self) -> Option<()> {
                Some(())
            }
            fn met(_: &()) -> bool {
                MET_CALLS.fetch_add(1, Ordering::Relaxed);
                READY_FLAG.load(Ordering::Acquire)
            }
            fn met_fast(_: &()) -> bool {
                MET_FAST_CALLS.fetch_add(1, Ordering::Relaxed);
                READY_FLAG.load(Ordering::Acquire)
            }
            fn stands(&self) -> usize {
                STOOD_VALUE
            }
            fn shows(&self) -> bool {
                false
            }
            fn runs(&self) -> bool {
                false
            }
            fn go(self, _: bool) {}
        }

        // Part A (deterministic): `poll_value_waits` calls `met` once on initial
        // `None`, uses `met_fast` across unchanged generations, re-runs `met`
        // once after `bump_line_write_gen()`, and returns to `met_fast` after.
        MET_CALLS.store(0, Ordering::Relaxed);
        MET_FAST_CALLS.store(0, Ordering::Relaxed);
        READY_FLAG.store(false, Ordering::Release);
        let mut checked = None;
        assert!(!Lane::<SpinJob>::poll_value_waits(&[()], &mut checked));
        assert_eq!(MET_CALLS.load(Ordering::Relaxed), 1);
        assert_eq!(MET_FAST_CALLS.load(Ordering::Relaxed), 0);
        for _ in 0..10 {
            assert!(!Lane::<SpinJob>::poll_value_waits(&[()], &mut checked));
        }
        assert_eq!(MET_CALLS.load(Ordering::Relaxed), 1);
        assert_eq!(MET_FAST_CALLS.load(Ordering::Relaxed), 10);
        crate::host::bump_line_write_gen();
        assert!(!Lane::<SpinJob>::poll_value_waits(&[()], &mut checked));
        assert_eq!(MET_CALLS.load(Ordering::Relaxed), 2);
        assert_eq!(MET_FAST_CALLS.load(Ordering::Relaxed), 10);
        assert!(!Lane::<SpinJob>::poll_value_waits(&[()], &mut checked));
        assert_eq!(MET_CALLS.load(Ordering::Relaxed), 2);
        assert_eq!(MET_FAST_CALLS.load(Ordering::Relaxed), 11);

        // Part B (live `wait_stood_value` thread): spins via `met_fast`, then
        // re-evaluates `met` when `line_write_gen` advances.
        MET_CALLS.store(0, Ordering::Relaxed);
        MET_FAST_CALLS.store(0, Ordering::Relaxed);
        READY_FLAG.store(false, Ordering::Release);

        let lane = std::sync::Arc::new(Lane::<SpinJob>::new());
        let lane_bg = lane.clone();
        lane.push(1, [SpinJob::WaitVal]);
        {
            let mut st = lane.lock();
            st.served = st.asked;
        }
        let t = std::thread::spawn(move || {
            let mut st = lane_bg.lock();
            while !READY_FLAG.load(Ordering::Acquire) {
                let (back, _) = lane_bg.wait_stood_value(st, &[()]);
                st = back;
            }
        });

        let started = Instant::now();
        while MET_FAST_CALLS.load(Ordering::Relaxed) < 5 && started.elapsed() < Duration::from_millis(200) {
            std::thread::sleep(Duration::from_millis(1));
        }
        let fast_before_gen = MET_FAST_CALLS.load(Ordering::Relaxed);
        let met_before_gen = MET_CALLS.load(Ordering::Relaxed);
        assert!(fast_before_gen >= 5, "expected met_fast polls, got {fast_before_gen}");

        // Bumping line_write_gen must cause `met` to run again on the next poll.
        crate::host::bump_line_write_gen();
        let gen_wait = Instant::now();
        while MET_CALLS.load(Ordering::Relaxed) <= met_before_gen && gen_wait.elapsed() < Duration::from_millis(50) {
            std::thread::sleep(Duration::from_millis(1));
        }
        let met_after_gen = MET_CALLS.load(Ordering::Relaxed);
        READY_FLAG.store(true, Ordering::Release);
        lane.wake();
        t.join().unwrap();
        assert!(
            met_after_gen > met_before_gen,
            "expected met re-evaluation after line_write_gen advance (before={met_before_gen}, after={met_after_gen})"
        );
    }
}
