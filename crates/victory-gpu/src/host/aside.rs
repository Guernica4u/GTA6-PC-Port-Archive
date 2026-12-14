//! Work for a list that a thread of ours does while the title records on:
//! the pass over the heap's buffer views (`crate::draw`), which took 12 to 17
//! ms of one recording thread at the frame's first list that needs it, with
//! the submission of that list, and of those behind it, waiting.
//! `VICTORY_HEAP_PASS_ASIDE=0`: done where it is needed, as before.
//!
//! What it finds are refreshes of host copies, which are steps of the list
//! for its submission, and what it makes are descriptors, which the card
//! reads when the list runs: both are there when the list is closed
//! (`HostList::close` waits), and the refreshes stand at the place in the
//! list's steps where the pass was begun.
//!
//! Or rather, with `VICTORY_SWEEP_FIRST` (on), in the first list **given to
//! the card** in a frame that picks views from the heap ([`Sweeps`]). The pass
//! is begun by whichever list is translated first, and lists are translated
//! on many threads, in no order, some before the frame ahead of theirs is
//! shown: in a recording of 1,148 frames the refreshes went up with the
//! frame's first such list in 648, with a later one in most others (the
//! frame's culling ran on what the title's scene buffers had held two frames
//! before), and not at all in 33. Objects vanished for a frame where what
//! culled them read the old data and what used that the new.

use std::sync::Arc;

use super::*;

/// A host copy, and the title memory of it (from, to).
pub(crate) type Refresh = (std::sync::Arc<crate::shadow::Shadow>, u64, u64);

/// What is being found, until it is.
pub(crate) struct Coming(Mutex<Option<Arc<Vec<Refresh>>>>, std::sync::Condvar);

/// Since the last frame line: microseconds lists waited at their close.
pub(crate) static WAITED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

impl Coming {
    /// What was found.
    pub(crate) fn wait(&self) -> Arc<Vec<Refresh>> {
        let began = std::time::Instant::now();
        let _waiting = crate::timeline::span("a list's close waits for the heap's views");
        let mut found = self.0.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if let Some(found) = found.as_ref() {
                WAITED.fetch_add(began.elapsed().as_micros() as u64, Ordering::Relaxed);
                return found.clone();
            }
            found = self.1.wait(found).unwrap_or_else(|e| e.into_inner());
        }
    }

    fn found(&self, what: Vec<Refresh>) {
        *self.0.lock().unwrap_or_else(|e| e.into_inner()) = Some(Arc::new(what));
        self.1.notify_all();
    }

    /// What was found, if it was by now.
    fn now(&self) -> Option<Arc<Vec<Refresh>>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

/// What the heap pass finds goes to the first list of a frame that picks
/// views from the heap, in submission order.
pub(crate) const fn sweep_first() -> bool {
    true
}

type Key = (usize, u64, u64);

fn key(r: &Refresh) -> Key {
    (Arc::as_ptr(&r.0) as usize, r.1, r.2)
}

/// The passes over a heap's buffer views, and what the frame being submitted
/// was given of them.
#[derive(Default)]
struct Sweeps {
    /// The heap, the pass begun last and the one before it.
    heap: usize,
    newest: Option<Arc<Coming>>,
    before: Option<Arc<Coming>>,
    /// The frame (by the presents so far) and what its lists were given.
    frame: Option<u64>,
    /// Fast path: the first sweep handed out this frame, kept as an `Arc` so we
    /// avoid inserting ~4,500 keys into `placed` or cloning them unless a second
    /// list also asks in the same frame.
    first_given: Option<Arc<Vec<Refresh>>>,
    placed: std::collections::HashSet<Key, std::hash::BuildHasherDefault<AddressHash>>,
}

impl Sweeps {
    /// A pass over `heap` begins.
    fn begun(&mut self, heap: usize, coming: &Arc<Coming>) {
        if self.heap != heap {
            *self = Sweeps { heap, ..Default::default() };
        }
        self.before = self.newest.replace(coming.clone());
    }

    /// The pass a frame's first list takes: the newest if it has ended, or
    /// the one the list itself began, or the one before; else the newest has
    /// to be waited for.
    fn pass(&self, own: Option<&Arc<Coming>>) -> Option<Arc<Coming>> {
        let ended = |c: &&Arc<Coming>| c.now().is_some();
        let newest = self.newest.as_ref().filter(ended);
        newest.or(own).or(self.before.as_ref().filter(ended)).or(self.newest.as_ref()).cloned()
    }

    /// A list that picks views of `heap` is submitted in `frame`; `own`: the
    /// pass it began, if it did. The pass whose refreshes it is given, and
    /// whether it is the first of the frame.
    fn turn(&mut self, frame: u64, heap: usize, own: Option<&Arc<Coming>>) -> Option<(Arc<Coming>, bool)> {
        if self.heap != heap {
            // (Another heap than the passes are of: its own alone.)
            return own.map(|own| (own.clone(), true));
        }
        if self.frame != Some(frame) {
            self.frame = Some(frame);
            self.first_given = None;
            self.placed.clear();
            return self.pass(own).map(|pass| (pass, true));
        }
        own.map(|own| (own.clone(), false))
    }

    /// Of `found`, what the frame's lists were not given yet. When `first` is
    /// true and this frame has not handed out any sweep yet, returns `found`
    /// directly without hashing or cloning all ~4,500 entries; `placed` is
    /// populated lazily only if a second list asks in the same frame.
    fn take_rest(&mut self, heap: usize, first: bool, found: Arc<Vec<Refresh>>) -> Arc<Vec<Refresh>> {
        if first && self.heap == heap && self.placed.is_empty() && self.first_given.is_none() {
            self.first_given = Some(found.clone());
            return found;
        }
        if let Some(prev) = self.first_given.take() {
            self.placed.reserve(prev.len());
            for r in prev.iter() {
                self.placed.insert(key(r));
            }
        }
        Arc::new(found.iter().filter(|r| self.placed.insert(key(r))).cloned().collect())
    }
}

static SWEEPS: Mutex<Option<Sweeps>> = Mutex::new(None);
/// Presents so far.
static SHOWN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
/// Since the last frame line: frames' first lists given the refreshes, those
/// of them that had not begun a pass themselves, the refreshes given to them,
/// and refreshes later lists of theirs were given besides.
static GIVEN: [std::sync::atomic::AtomicU64; 4] = [const { std::sync::atomic::AtomicU64::new(0) }; 4];

/// A frame is shown: the submissions from here on are the next one's.
pub(crate) fn shown() {
    SHOWN.fetch_add(1, Ordering::Relaxed);
}

/// As [`begin`], of the pass over the buffer views of the heap at `heap`.
pub(crate) fn sweep(heap: usize, work: impl FnOnce() -> Vec<Refresh> + Send + 'static) -> Arc<Coming> {
    // (Known before it can end, and in the order they run.)
    let mut sweeps = SWEEPS.lock().unwrap_or_else(|e| e.into_inner());
    let coming = begin(work);
    sweeps.get_or_insert_with(Default::default).begun(heap, &coming);
    coming
}

/// Non-blocking read-only peek of the heap buffer sweep that a list picking
/// views of `heap` is likely to receive at its turn, for R2 early write-watch
/// asking (`prep::run_prep`). Never mutates `SWEEPS` (`frame`, `first_given`,
/// `placed`) and never blocks if the sweep has not finished yet.
pub(crate) fn peek_for_prep(heap: usize, own: Option<&Arc<Coming>>) -> Option<Arc<Vec<Refresh>>> {
    let pass = {
        let sweeps = SWEEPS.lock().unwrap_or_else(|e| e.into_inner());
        match sweeps.as_ref() {
            Some(s) if s.heap == heap => {
                if s.frame != Some(SHOWN.load(Ordering::Relaxed)) {
                    s.pass(own)
                } else {
                    own.cloned()
                }
            }
            _ => own.cloned(),
        }
    };
    pass.and_then(|c| c.now())
}

/// The refreshes a list that picks views of the heap at `heap` is given as it
/// is submitted. `own`: the pass it began, if it did.
pub(crate) fn given(heap: usize, own: Option<&Arc<Coming>>) -> Arc<Vec<Refresh>> {
    let turn = {
        let mut sweeps = SWEEPS.lock().unwrap_or_else(|e| e.into_inner());
        sweeps.get_or_insert_with(Default::default).turn(SHOWN.load(Ordering::Relaxed), heap, own)
    };
    let Some((pass, first)) = turn else {
        return Arc::new(Vec::new());
    };
    // (Not under the lock: lists that begin passes take it.)
    let found = pass.wait();
    let mut sweeps = SWEEPS.lock().unwrap_or_else(|e| e.into_inner());
    let out = sweeps.get_or_insert_with(Default::default).take_rest(heap, first, found);
    if first {
        GIVEN[0].fetch_add(1, Ordering::Relaxed);
        GIVEN[1].fetch_add(u64::from(own.is_none()), Ordering::Relaxed);
        GIVEN[2].fetch_add(out.len() as u64, Ordering::Relaxed);
    } else {
        GIVEN[3].fetch_add(out.len() as u64, Ordering::Relaxed);
    }
    out
}

/// For the frame-rate line.
pub(super) fn log(frames: f64) {
    crate::descriptor::host::fresh_log(frames);
    let [first, moved, refreshes, more] = GIVEN.each_ref().map(|n| n.swap(0, Ordering::Relaxed) as f64 / frames);
    if first > 0.0 {
        tracing::info!(
            "the heap's buffers, per frame (VICTORY_SWEEP_FIRST): brought up to date with the first list submitted that picks from it \
             {first:.2} times, {refreshes:.0} of them ({moved:.2} where another list had begun the pass); {more:.1} more with later lists"
        );
    }
}

pub(crate) const fn on() -> bool {
    true
}

type Job = Box<dyn FnOnce() + Send>;

/// `work` begins on the thread for it, one after another; here and now if
/// there is no such thread.
pub(crate) fn begin(work: impl FnOnce() -> Vec<Refresh> + Send + 'static) -> std::sync::Arc<Coming> {
    static THREAD: OnceLock<Option<Mutex<std::sync::mpsc::Sender<Job>>>> = OnceLock::new();
    let coming = std::sync::Arc::new(Coming(Mutex::new(None), std::sync::Condvar::new()));
    let told = coming.clone();
    let job: Job = Box::new(move || {
        // (However it ends, the list that waits goes on.)
        let _aside = crate::timeline::span("beside: the heap's views");
        let found = std::panic::catch_unwind(std::panic::AssertUnwindSafe(work)).unwrap_or_default();
        told.found(found);
        // Run periodic hole audit AFTER waking any waiting `victory-submit` so
        // `VirtualQuery` never sits on the submission critical path.
        crate::watch::look_at_holes();
    });
    let thread = THREAD.get_or_init(|| {
        let (send, jobs) = std::sync::mpsc::channel::<Job>();
        std::thread::Builder::new()
            .name("victory-aside".into())
            .spawn(move || {
                crate::cores::keep_on_other_cores("victory-aside");
                jobs.into_iter().for_each(|job| job())
            })
            .ok()
            .map(|_| Mutex::new(send))
    });
    match thread {
        Some(send) => {
            if let Err(job) = send.lock().unwrap_or_else(|e| e.into_inner()).send(job) {
                (job.0)();
            }
        }
        None => job(),
    }
    coming
}

/// The texture pass runs on its own thread (`victory-textures`) alongside list
/// recording whenever `VICTORY_UPLOAD_AHEAD` is enabled.
pub(crate) const fn textures_switch() -> bool {
    true
}

/// What a slot handed back to the lists by the texture pass beside them
/// carries: the write of the queue it was handed as, whether its host copy
/// held its bytes already (they are in a list before: shown after this
/// one), and whether a look again found it changed (looked at again in the
/// next frame), and any detached staging state prepared off the list path.
#[derive(Clone)]
pub(crate) struct HandedSlot {
    pub(crate) write: u64,
    pub(crate) same: bool,
    pub(crate) soon: bool,
    pub(crate) prepared: Option<Arc<crate::texture::PreparedStaging>>,
    pub(crate) there: Option<u64>,
}

type SlotMap<V> = std::collections::HashMap<u32, V, std::hash::BuildHasherDefault<AddressHash>>;

/// Slots the texture pass beside the lists left to them, in the order they
/// were handed back, each once (a view heap's, `HostHeap::handed`), and
/// those a list has taken and serves now. The pass leaves them alone while
/// they are here as the same write.
#[derive(Default)]
pub(crate) struct Handed {
    /// Queued indices whose slot is fast on lists (`slot.same || slot.prepared.is_some()`).
    fast_order: std::collections::VecDeque<u32>,
    /// Queued indices whose slot has no detached staging and is not `same`.
    unprep_order: std::collections::VecDeque<u32>,
    slots: SlotMap<HandedSlot>,
    serving: SlotMap<u64>,
}

impl Handed {
    #[inline]
    fn is_fast(slot: &HandedSlot) -> bool {
        slot.same || slot.prepared.is_some()
    }

    #[inline]
    fn push_order(&mut self, index: u32, fast: bool, front: bool) {
        let queue = if fast { &mut self.fast_order } else { &mut self.unprep_order };
        if front {
            queue.push_front(index);
        } else {
            queue.push_back(index);
        }
    }

    fn restore_slot(&mut self, index: u32, slot: &HandedSlot, front: bool) {
        if self.slots.get(&index).is_some_and(|cur| cur.write > slot.write) {
            return;
        }
        let fast = Self::is_fast(slot);
        let prev = self.slots.insert(index, slot.clone()).map(|s| Self::is_fast(&s));
        if prev != Some(fast) {
            self.push_order(index, fast, front);
        }
    }

    /// Slot `index` waits for a list.
    pub(crate) fn hand(&mut self, index: u32, slot: HandedSlot) {
        let fast = Self::is_fast(&slot);
        let prev = self.slots.insert(index, slot).map(|s| Self::is_fast(&s));
        if prev != Some(fast) {
            self.push_order(index, fast, false);
        }
    }

    /// Whether slot `index` waits for a list, or is served by one, as
    /// `write`.
    pub(crate) fn holds(&self, index: u32, write: u64) -> bool {
        self.slots.get(&index).is_some_and(|s| s.write == write) || self.serving.get(&index) == Some(&write)
    }

    /// Up to `n` of them, the first handed first, for a list to serve.
    #[cfg(test)]
    pub(crate) fn take(&mut self, n: usize) -> Vec<(u32, HandedSlot)> {
        self.take_prefer_prepared(n, n)
    }

    /// Up to `n` slots for a list to serve in O(n) amortized time: fast entries
    /// (`slot.same || slot.prepared.is_some()`) pop first in FIFO order, followed
    /// by up to `max_unprepared` unprepared entries in FIFO order.
    pub(crate) fn take_prefer_prepared(&mut self, n: usize, max_unprepared: usize) -> Vec<(u32, HandedSlot)> {
        let mut out = Vec::with_capacity(n.min(self.slots.len()));
        while out.len() < n
            && let Some(index) = self.fast_order.pop_front()
        {
            let Some(slot) = self.slots.get(&index) else {
                continue;
            };
            if !Self::is_fast(slot) {
                continue;
            }
            let slot = self.slots.remove(&index).expect("checked");
            self.serving.insert(index, slot.write);
            out.push((index, slot));
        }
        let mut unprep_taken = 0usize;
        while out.len() < n
            && unprep_taken < max_unprepared
            && let Some(index) = self.unprep_order.pop_front()
        {
            let Some(slot) = self.slots.get(&index) else {
                continue;
            };
            if Self::is_fast(slot) {
                continue;
            }
            unprep_taken += 1;
            let slot = self.slots.remove(&index).expect("checked");
            self.serving.insert(index, slot.write);
            out.push((index, slot));
        }
        out
    }

    /// Those of [`Handed::take`] a list has served (or found served).
    pub(crate) fn release(&mut self, slots: &[(u32, HandedSlot)]) {
        for (index, slot) in slots {
            if self.serving.get(index) == Some(&slot.write) {
                self.serving.remove(index);
            }
        }
    }

    /// Those of [`Handed::take`] a list did not get to: first again.
    pub(crate) fn put_back(&mut self, slots: &[(u32, HandedSlot)]) {
        self.release(slots);
        for (index, slot) in slots.iter().rev() {
            self.restore_slot(*index, slot, true);
        }
    }

    /// Those of [`Handed::take`] a thin list aborted on: moved to the back so
    /// remaining fast slots drain before retrying them.
    pub(crate) fn put_back_tail(&mut self, slots: &[(u32, HandedSlot)]) {
        self.release(slots);
        for (index, slot) in slots.iter() {
            self.restore_slot(*index, slot, false);
        }
    }

    /// Slots waiting for a list.
    pub(crate) fn len(&self) -> usize {
        self.slots.len()
    }
}

/// Heaps (their address) a texture pass was asked for and not begun yet.
static TEXTURE_JOBS: (Mutex<Vec<usize>>, std::sync::Condvar) = (Mutex::new(Vec::new()), std::sync::Condvar::new());

/// Held by the thread for each piece of its pass, and by a list that runs
/// the pass itself (the decoration bake's, which needs its textures now).
pub(crate) static TEXTURE_PASS: Mutex<()> = Mutex::new(());

/// Lists waiting for [`TEXTURE_PASS`]: the thread ends its piece and lets
/// them have it first.
pub(crate) static TEXTURE_PASS_WANTED: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

/// Asks the thread for a texture pass over the heap at `heap` (once,
/// however often it is asked before it begins). False: there is no such
/// thread; the caller runs the pass itself.
pub(crate) fn texture_pass(heap: usize) -> bool {
    static THREAD: OnceLock<bool> = OnceLock::new();
    let there = *THREAD.get_or_init(|| {
        std::thread::Builder::new()
            .name("victory-textures".into())
            .spawn(|| {
                crate::cores::keep_on_other_cores("victory-textures");
                #[cfg(windows)]
                {
                    use windows_sys::Win32::System::Threading::{
                        GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_ABOVE_NORMAL,
                    };
                    unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_ABOVE_NORMAL) };
                }
                loop {
                    #[cfg(all(windows, feature = "diagnostics"))]
                    crate::diag_state::set_textures(crate::diag_state::WorkerBusyState::Idle);
                    let heap = {
                        let mut jobs = TEXTURE_JOBS.0.lock().unwrap_or_else(|e| e.into_inner());
                        while jobs.is_empty() {
                            jobs = TEXTURE_JOBS.1.wait(jobs).unwrap_or_else(|e| e.into_inner());
                        }
                        jobs.remove(0)
                    };
                    #[cfg(all(windows, feature = "diagnostics"))]
                    crate::diag_state::set_textures(crate::diag_state::WorkerBusyState::Active);
                    let _aside = crate::timeline::span("beside: the heap's textures");
                    // (A panic ends this pass, not the thread.)
                    let _ = std::panic::catch_unwind(|| crate::draw::aside_texture_pass(heap));
                }
            })
            .is_ok()
    });
    if there {
        let mut jobs = TEXTURE_JOBS.0.lock().unwrap_or_else(|e| e.into_inner());
        if !jobs.contains(&heap) {
            jobs.push(heap);
        }
        TEXTURE_JOBS.1.notify_one();
    }
    there
}

/// A list that runs the texture pass itself: the thread's pass has ended
/// its piece, and no other begins until this is dropped.
pub(crate) fn texture_pass_here() -> std::sync::MutexGuard<'static, ()> {
    TEXTURE_PASS_WANTED.fetch_add(1, Ordering::SeqCst);
    let held = TEXTURE_PASS.lock().unwrap_or_else(|e| e.into_inner());
    TEXTURE_PASS_WANTED.fetch_sub(1, Ordering::SeqCst);
    held
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pass(what: Option<Vec<Refresh>>) -> Arc<Coming> {
        let coming = Arc::new(Coming(Mutex::new(None), std::sync::Condvar::new()));
        if let Some(what) = what {
            coming.found(what);
        }
        coming
    }

    /// Whichever list began the pass, a frame's first list that picks is
    /// given the refreshes, one time, and a pass not ended is not waited for
    /// while there is one that has.
    #[test]
    fn the_first_list_of_a_frame_is_given_the_refreshes() {
        let same = |a: Option<(Arc<Coming>, bool)>, b: &Arc<Coming>, first: bool| {
            a.is_some_and(|(c, f)| Arc::ptr_eq(&c, b) && f == first)
        };
        let mut sweeps = Sweeps::default();
        // Nothing begun: nothing given.
        assert!(sweeps.turn(0, 7, None).is_none());
        let one = pass(Some(Vec::new()));
        sweeps.begun(7, &one);
        // Frame 1: the first list had begun none, the one behind it had.
        assert!(same(sweeps.turn(1, 7, None), &one, true));
        assert!(sweeps.turn(1, 7, None).is_none());
        assert!(same(sweeps.turn(1, 7, Some(&one)), &one, false));
        // Frame 2: the pass is still running. What ended before it does...
        let two = pass(None);
        sweeps.begun(7, &two);
        assert!(same(sweeps.turn(2, 7, None), &one, true));
        // ...but a list that began it is given that one, as before.
        assert!(same(sweeps.turn(3, 7, Some(&two)), &two, true));
        // It has ended: the newest, whoever began it.
        two.found(Vec::new());
        assert!(same(sweeps.turn(4, 7, Some(&one)), &two, true));
        // Another heap's list: its own alone, and the frame's turn is kept.
        let other = pass(None);
        assert!(sweeps.turn(5, 8, None).is_none());
        assert!(same(sweeps.turn(5, 8, Some(&other)), &other, true));
        assert!(same(sweeps.turn(5, 7, None), &two, true));
        // The first pass ever is waited for.
        let mut sweeps = Sweeps::default();
        let first = pass(None);
        sweeps.begun(7, &first);
        assert!(same(sweeps.turn(1, 7, None), &first, true));
        // A pass over another heap: the old ones are none of its.
        sweeps.begun(9, &pass(None));
        assert!(sweeps.before.is_none());
    }

    #[test]
    fn take_rest_reuses_arc_for_first_list_and_lazily_dedups_later_lists() {
        let mut sweeps = Sweeps::default();
        let one = pass(Some(Vec::new()));
        sweeps.begun(7, &one);
        let (p, first) = sweeps.turn(1, 7, None).unwrap();
        assert!(first);
        let found = p.wait();
        let out1 = sweeps.take_rest(7, true, found.clone());
        assert!(Arc::ptr_eq(&out1, &found), "first list reuses Arc without cloning");
        assert!(sweeps.placed.is_empty(), "placed stays empty until a second list arrives");
        let out2 = sweeps.take_rest(7, false, found);
        assert!(out2.is_empty());
        assert!(sweeps.first_given.is_none(), "first_given consumed on second list");
    }

    /// A slot handed back is there once, as the write it was handed as, and
    /// what a list did not get to comes first again.
    #[test]
    fn slots_handed_back_come_first_in_order_and_once() {
        let slot = |write| HandedSlot {
            write,
            same: false,
            soon: false,
            prepared: None,
            there: None,
        };
        let mut handed = Handed::default();
        handed.hand(5, slot(1));
        handed.hand(3, slot(2));
        handed.hand(5, slot(3));
        assert_eq!(handed.len(), 2);
        assert!(handed.holds(5, 3) && !handed.holds(5, 1) && !handed.holds(9, 1));
        let taken = handed.take(1);
        assert!(taken.len() == 1 && taken[0].0 == 5 && taken[0].1.write == 3 && !taken[0].1.same && !taken[0].1.soon);
        // (Served by a list now: still not the pass's.)
        assert!(handed.holds(5, 3) && handed.len() == 1);
        handed.hand(7, slot(4));
        handed.put_back(&taken);
        let all = handed.take(10);
        assert_eq!(all.iter().map(|s| s.0).collect::<Vec<_>>(), vec![5, 3, 7]);
        assert_eq!(handed.len(), 0);
        handed.release(&all);
        assert!(!handed.holds(5, 3) && !handed.holds(3, 2) && !handed.holds(7, 4));
    }

    #[test]
    fn take_prefer_prepared_prioritizes_prepared_and_preserves_fifo_order() {
        let make_slot = |write, prepared| HandedSlot {
            write,
            same: false,
            soon: false,
            prepared,
            there: None,
        };
        let mut handed = Handed::default();
        handed.hand(10, make_slot(1, None));
        handed.hand(11, make_slot(2, None));
        handed.hand(12, make_slot(3, None));

        // Only 1 unprepared allowed when none are prepared; 11 and 12 stay in FIFO order.
        let taken = handed.take_prefer_prepared(4, 1);
        assert_eq!(taken.iter().map(|s| s.0).collect::<Vec<_>>(), vec![10]);
        assert_eq!(handed.len(), 2);

        // Next unprepared slot pops in FIFO order (11 before 12).
        let taken2 = handed.take_prefer_prepared(4, 1);
        assert_eq!(taken2.iter().map(|s| s.0).collect::<Vec<_>>(), vec![11]);
        assert_eq!(handed.len(), 1);

        handed.put_back(&taken2);
        handed.put_back(&taken);
        assert_eq!(handed.len(), 3);
        let all = handed.take_prefer_prepared(4, 4);
        assert_eq!(all.iter().map(|s| s.0).collect::<Vec<_>>(), vec![10, 11, 12]);
        handed.release(&all);
    }

    #[test]
    fn take_prefer_prepared_treats_same_as_fast_and_put_back_tail_rotates() {
        let slot = |write, same| HandedSlot {
            write,
            same,
            soon: false,
            prepared: None,
            there: None,
        };
        let mut handed = Handed::default();
        handed.hand(20, slot(1, false));
        handed.hand(21, slot(2, true));
        handed.hand(22, slot(3, true));
        handed.hand(23, slot(4, false));

        // 21 and 22 have `same == true`, so both fast slots pop first, then the single unprepared slot 20.
        let taken = handed.take_prefer_prepared(4, 1);
        assert_eq!(taken.iter().map(|s| s.0).collect::<Vec<_>>(), vec![21, 22, 20]);
        assert_eq!(handed.len(), 1);

        // Moving aborted unprepared slot 20 to the tail leaves 23 ahead of it.
        handed.release(&taken[..2]);
        handed.put_back_tail(&taken[2..]);
        let next = handed.take_prefer_prepared(4, 4);
        assert_eq!(next.iter().map(|s| s.0).collect::<Vec<_>>(), vec![23, 20]);
        handed.release(&next);
    }

    #[test]
    fn take_prefer_prepared_handles_fast_flip_and_large_unprep_backlog() {
        let slot = |write, same| HandedSlot {
            write,
            same,
            soon: false,
            prepared: None,
            there: None,
        };
        let mut handed = Handed::default();
        for i in 0..2_000u32 {
            handed.hand(i, slot(u64::from(i) + 1, false));
        }
        // Flip an existing unprepared slot (1500) to fast and add two fast slots at the tail.
        handed.hand(1500, slot(2_001, true));
        handed.hand(3000, slot(2_002, true));
        handed.hand(3001, slot(2_003, true));

        let taken = handed.take_prefer_prepared(4, 1);
        assert_eq!(taken.iter().map(|s| s.0).collect::<Vec<_>>(), vec![1500, 3000, 3001, 0]);
        assert_eq!(handed.len(), 1_998);
        handed.release(&taken);

        // Next call yields unprepared 1..=2 in FIFO order without duplicating flipped 1500.
        let next = handed.take_prefer_prepared(2, 2);
        assert_eq!(next.iter().map(|s| s.0).collect::<Vec<_>>(), vec![1, 2]);
        handed.release(&next);

        let drain = handed.take_prefer_prepared(3_000, 3_000);
        assert_eq!(drain.len(), 1_996);
        assert!(!drain.iter().any(|s| s.0 == 1500));
        assert_eq!(drain.first().map(|s| s.0), Some(3));
        assert_eq!(drain.last().map(|s| s.0), Some(1999));
        assert_eq!(handed.len(), 0);
        handed.release(&drain);
    }

    #[test]
    fn what_is_found_is_waited_for_and_a_panic_lets_the_list_go_on() {
        let (go, wait) = std::sync::mpsc::channel::<()>();
        let coming = begin(move || {
            let _ = wait.recv();
            Vec::new()
        });
        assert!(coming.0.lock().unwrap().is_none());
        go.send(()).unwrap();
        assert!(coming.wait().is_empty());
        assert!(begin(|| panic!("a panic of the work")).wait().is_empty());
        assert!(begin(Vec::new).wait().is_empty());
    }
}
