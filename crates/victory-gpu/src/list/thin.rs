//! List calls that only write down their arguments (`VICTORY_THIN=1`); what
//! they mean is worked out by threads of ours, beside the title's.
//!
//! Why: the title makes 45,000 to 60,000 list calls a frame. Each was
//! translated inside the call, 3.5 us of it, 160 to 190 ms of processor time a
//! frame on the title's five recording threads; its own code between the calls
//! is a tenth of that. Nothing else of the title's frame could go on
//! meanwhile: recording took 55 of 65 ms, and behind it the card stood idle
//! for half the frame (timeline waits-3). On the console such a call writes a
//! few words into the list's memory and the card reads them when the list
//! runs. So it is here now: a call appends its arguments (and copies of what
//! they point at) to a stream of words; threads of ours run the stream, call
//! by call and in order, through the list methods there were before, on a list
//! of ours ([`Recording::back`]) that the title never sees. They begin while
//! the title still records (every [`CHUNK`] words are handed over), several
//! lists at a time. A submission goes into the line of submissions
//! (`crate::queue::behind`) as it was made, by the recordings' names; the
//! thread that serves the line goes on with it when they are translated.
//!
//! What may be looked at later than before, and why that is all right: all
//! that the card of the console looks at when the list runs (descriptor heaps,
//! constants, upload memory, indirect arguments): it must stay as it is until
//! the list has run, and no fence behind the list is set before. What D3D12
//! reads at the call is copied at the call: the arrays and structures passed,
//! and the render target and depth views, whose slots may be written again
//! right after. Objects named (pipelines, resources) must live until the list
//! has run; a recording the title resets or releases without submitting it is
//! not run any further.

use super::*;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::*};
use std::sync::{Arc, Condvar, Mutex, OnceLock, Weak};

use crate::descriptor::RtvRecord;
use crate::draw::{IndexView, VertexView};
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Direct3D12::D3D12_VIEWPORT;

/// Words after which a stream is handed to the translating threads.
const CHUNK: usize = 384;

/// Whether list calls are only written down (`VICTORY_THIN=1`; needs the line
/// of submissions, which it turns on).
pub(crate) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        wanted() && crate::host::host().is_some() && crate::queue::line_on() && {
            start();
            true
        }
    })
}

/// Whether it is asked for.
pub(crate) fn wanted() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_THIN").is_some_and(|v| v == "1"))
}

/// What a title list keeps: the recording being written and the words of it
/// not handed over yet.
#[derive(Default)]
pub(super) struct Front {
    recording: Option<Arc<Recording>>,
    words: Vec<u64>,
    closed: bool,
    submitted: bool,
    /// [`Order`]'s stamp of when the recording began (0: no order).
    began: u64,
    /// No piece of the recording was handed over yet.
    first: bool,
    /// The words not handed over yet hold the call that closes the list.
    closing: bool,
    /// What a dispatch or indirect execution asks of the order with the
    /// pipeline bound ([`of_culling`]).
    culling: Asks,
    /// The recording holds a dispatch or indirect execution made with one
    /// bound: recordings begun after it is closed wait for it ([`Order`]).
    marked: bool,
}

impl Drop for Front {
    fn drop(&mut self) {
        self.leave();
    }
}

impl Front {
    /// Lets go of the recording there is: one never submitted is not run any
    /// further.
    fn leave(&mut self) {
        if let Some(recording) = self.recording.take()
            && !self.submitted
        {
            recording.abandoned.store(true, Release);
            for later in recording.later_parts() {
                later.abandoned.store(true, Release);
            }
        }
        self.words.clear();
    }

    /// Begins a recording, with `pipeline` bound.
    pub(super) fn begin(&mut self, kind: u32, pipeline: This) {
        self.leave();
        self.recording = Some(Arc::new(Recording::new(kind)));
        self.closed = false;
        self.submitted = false;
        self.began = if order_on() { held(&ORDER).stamp() } else { 0 };
        self.first = true;
        self.closing = false;
        self.culling = of_culling(pipeline);
        self.marked = false;
        self.put(RESET, &[pipeline as u64]);
    }

    #[inline]
    fn put(&mut self, op: u64, args: &[u64]) {
        if self.closed || self.recording.is_none() {
            return;
        }
        self.words.push(op | (args.len() as u64) << 16);
        self.words.extend_from_slice(args);
        if self.words.len() >= CHUNK {
            self.hand_over();
        }
    }

    /// [`Self::put`] of some words and then the bytes of some things.
    fn put_with(&mut self, op: u64, args: &[u64], blobs: &[&[u8]]) {
        if self.closed || self.recording.is_none() {
            return;
        }
        let at = self.words.len();
        self.words.push(0);
        self.words.extend_from_slice(args);
        for blob in blobs {
            let from = self.words.len();
            self.words.resize(from + blob.len().div_ceil(8), 0);
            // SAFETY: the words just made hold the bytes; plain data.
            unsafe {
                std::ptr::copy_nonoverlapping(blob.as_ptr(), self.words.as_mut_ptr().add(from).cast(), blob.len())
            };
        }
        let len = (self.words.len() - at - 1) as u64;
        self.words[at] = op | len << 16;
        if self.words.len() >= CHUNK {
            self.hand_over();
        }
    }

    fn hand_over(&mut self) {
        let Some(recording) = &self.recording else { return };
        if self.words.is_empty() {
            return;
        }
        let fresh = held(&WORDS).pop().unwrap_or_else(|| Vec::with_capacity(CHUNK + 256));
        let words = std::mem::replace(&mut self.words, fresh);
        CHUNKS.fetch_add(1, Relaxed);
        let seq = recording.handed.fetch_add(1, Relaxed);
        if crate::live::THIN_SPLIT_CHECK.get() || crate::live::THIN_SPLIT.get() {
            ahead_hand(recording, seq, words.clone());
        }
        // For the order (`order_on`): the first piece asks whether what was
        // closed before the recording began is translated; the closing one
        // tells when the recording is.
        let (first, closing) = (std::mem::take(&mut self.first), std::mem::take(&mut self.closing));
        let marks = if self.began == 0 {
            (0, 0)
        } else {
            // (Only a recording with a culling call in it is waited for;
            // every one with `order_mode` 3.)
            let noted = closing && (self.marked || order_mode() == 3);
            (if first { self.began } else { 0 }, if noted { held(&ORDER).closed(Arc::downgrade(recording)) } else { 0 })
        };
        let number = older::handed(recording);
        // (Once the recording is split, what follows goes to the second
        // thread's part: `Recording::split`.)
        // (A part gets a later one under its own lock, once: seen without
        // one under that lock, it is the last.)
        let mut target = recording.clone();
        let schedule = loop {
            let next = {
                let mut inner = held(&target.inner);
                match inner.child.clone() {
                    Some(child) => child,
                    None => {
                        inner.chunks.push_back(words);
                        inner.marks.push_back(marks);
                        inner.numbers.push_back(number);
                        break !std::mem::replace(&mut inner.scheduled, true);
                    }
                }
            };
            target = next;
        };
        let recording = target;
        let recording = &recording;
        if schedule {
            recording.queued_at.store(micros_now(), Relaxed);
            enqueue(recording.clone(), false);
            WORK.notify_one();
        }
    }

    fn close(&mut self) {
        if self.closed {
            return;
        }
        self.closing = true;
        self.put(CLOSE, &[]);
        self.closed = true;
        self.hand_over();
    }
}

/// Streams' memory to use again.
static WORDS: Mutex<Vec<Vec<u64>>> = Mutex::new(Vec::new());

/// A recording's words followed ahead of its translation
/// (`VICTORY_THIN_SPLIT`, `VICTORY_THIN_SPLIT_CHECK`): copies of its pieces
/// not read yet (by number), whether one of [`AHEAD`]'s threads has it.
#[derive(Default)]
struct Ahead {
    pieces: VecDeque<(u64, Vec<u64>)>,
    scheduled: bool,
    /// What the title set, followed from piece 0 on (`VICTORY_THIN_SPLIT_CHECK`;
    /// `shadow_from_start`: piece 0 was read), and as it stood where each
    /// piece began (by number): what [`Recording::run`] compares with.
    shadow: crate::draw::checkpoint::TitleShadow,
    shadow_from_start: bool,
    marks: VecDeque<(u64, [u64; crate::draw::checkpoint::PARTS])>,
    /// The same, whole, where pieces not taken yet begin (`VICTORY_THIN_SPLIT`):
    /// where a second thread can begin.
    snaps: VecDeque<(u64, crate::draw::checkpoint::TitleShadow)>,
}

/// Recordings with words to read ahead, and their threads' wake-up.
static AHEAD: Mutex<VecDeque<Arc<Recording>>> = Mutex::new(VecDeque::new());
static AHEAD_WORK: Condvar = Condvar::new();

/// A copy of piece `seq` of `recording` for [`AHEAD`]'s threads.
fn ahead_hand(recording: &Arc<Recording>, seq: u64, words: Vec<u64>) {
    static STARTED: OnceLock<()> = OnceLock::new();
    STARTED.get_or_init(|| {
        let threads = std::env::var("VICTORY_THIN_FOLLOW_THREADS").ok().and_then(|v| v.parse().ok()).unwrap_or(4usize).clamp(1, 32);
        for i in 0..threads {
            if let Err(e) = std::thread::Builder::new().name(format!("victory-ahead-{i}")).spawn(ahead_worker) {
                tracing::warn!(%e, "a thread reading lists ahead was not made");
            }
        }
        tracing::info!(threads, "list words followed ahead by threads of ours, for where a list can be split (VICTORY_THIN_SPLIT)");
    });
    let schedule = {
        let mut ahead = held(&recording.ahead);
        ahead.pieces.push_back((seq, words));
        !std::mem::replace(&mut ahead.scheduled, true)
    };
    if schedule {
        held(&AHEAD).push_back(recording.clone());
        AHEAD_WORK.notify_one();
    }
}

fn ahead_worker() {
    loop {
        let recording = {
            let mut queue = held(&AHEAD);
            loop {
                if let Some(r) = queue.pop_front() {
                    break r;
                }
                queue = AHEAD_WORK.wait(queue).unwrap_or_else(|e| e.into_inner());
            }
        };
        if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| recording.read_ahead())).is_err() {
            tracing::warn!("a thread reading a list ahead panicked");
        }
    }
}

impl Recording {
    /// Follows its pieces handed to [`AHEAD`], in order: what the title
    /// set where each begins ([`Ahead::marks`], [`Ahead::snaps`]).
    fn read_ahead(&self) {
        loop {
            let (seq, words) = {
                let mut ahead = held(&self.ahead);
                let Some((seq, words)) = ahead.pieces.pop_front() else {
                    ahead.scheduled = false;
                    return;
                };
                (seq, words)
            };
            let (check, split) = (crate::live::THIN_SPLIT_CHECK.get(), crate::live::THIN_SPLIT.get());
            if check || split {
                let mut ahead = held(&self.ahead);
                let ahead = &mut *ahead;
                if seq == 0 {
                    ahead.shadow = Default::default();
                    ahead.shadow_from_start = true;
                }
                if ahead.shadow_from_start {
                    if check && seq > 0 && ahead.marks.len() < 4096 {
                        ahead.marks.push_back((seq, ahead.shadow.digest()));
                    }
                    if split && seq > self.taken.load(Relaxed) && self.kind == 0 {
                        let taken = self.taken.load(Relaxed);
                        while ahead.snaps.front().is_some_and(|s| s.0 < taken) || ahead.snaps.len() >= 256 {
                            ahead.snaps.pop_front();
                        }
                        ahead.snaps.push_back((seq, ahead.shadow.clone()));
                    }
                    follow_words(&words, &mut ahead.shadow);
                }
            }
        }
    }
}

/// What words of a stream set that [`crate::draw::State`] keeps of the
/// title's calls, followed into `shadow` as [`translate`] reads them
/// (`VICTORY_THIN_SPLIT_CHECK`).
#[cfg(windows)]
fn follow_words(stream: &[u64], shadow: &mut crate::draw::checkpoint::TitleShadow) {
    use windows::Win32::Foundation::RECT;
    use windows::Win32::Graphics::Direct3D12::D3D12_VIEWPORT;
    fn items<T>(w: &[u64], from: usize, count: usize) -> &[T] {
        let p: *const T = at(w, from, count);
        if p.is_null() || count == 0 {
            return &[];
        }
        // SAFETY: the stream holds them, as `translate` reads them.
        unsafe { std::slice::from_raw_parts(p, count) }
    }
    let mut i = 0;
    while i < stream.len() {
        let (op, len) = (stream[i] & 0xffff, (stream[i] >> 16) as usize);
        let Some(w) = stream.get(i + 1..i + 1 + len) else { return };
        i += 1 + len;
        let word = |k: usize| w.get(k).copied().unwrap_or(0);
        let n = word(0) as usize;
        match op {
            RESET => shadow.reset(word(0)),
            n2 if n2 == Plain::SET_PIPELINE as u64 => shadow.set_pipeline(word(0)),
            n2 if n2 == Plain::SAMPLE_MASK as u64 => {
                if super::sample_mask_on() {
                    shadow.set_sample_mask(word(0));
                }
            }
            n2 if n2 == Plain::TOPOLOGY as u64 => shadow.set_topology(word(0) as u32),
            n2 if n2 == Plain::STENCIL_REF as u64 => shadow.set_stencil_ref(word(0) as u32),
            n2 if n2 == Plain::DEPTH_BOUNDS as u64 => shadow.set_depth_bounds(Word::unword(word(0)), Word::unword(word(1))),
            n2 if n2 == Plain::GRAPHICS_TABLE as u64 => shadow.set_table(false, word(0) as u32, word(1)),
            n2 if n2 == Plain::COMPUTE_TABLE as u64 => shadow.set_table(true, word(0) as u32, word(1)),
            n2 if n2 == Plain::GRAPHICS_VIEW as u64 => shadow.set_view(false, word(0) as u32, word(1)),
            n2 if n2 == Plain::COMPUTE_VIEW as u64 => shadow.set_view(true, word(0) as u32, word(1)),
            n2 if n2 == Plain::GRAPHICS_CONSTANT as u64 => shadow.set_constants(false, word(0) as u32, &[word(1) as u32], word(2) as u32),
            n2 if n2 == Plain::COMPUTE_CONSTANT as u64 => shadow.set_constants(true, word(0) as u32, &[word(1) as u32], word(2) as u32),
            VIEWPORTS => shadow.set_viewports(items::<D3D12_VIEWPORT>(w, 1, n)),
            SCISSORS => shadow.set_scissors(items::<RECT>(w, 1, n)),
            BLEND_FACTOR => shadow.set_blend_factor(items::<[f32; 4]>(w, 1, n).first()),
            HEAPS => shadow.set_heaps(items::<u64>(w, 1, n)),
            COMPUTE_CONSTANTS => shadow.set_constants(true, w[0] as u32, items::<u32>(w, 2, w[1] as usize), (w[0] >> 32) as u32),
            GRAPHICS_CONSTANTS => shadow.set_constants(false, w[0] as u32, items::<u32>(w, 2, w[1] as usize), (w[0] >> 32) as u32),
            INDEX_BUFFER => shadow.set_index_buffer(items::<crate::draw::IndexView>(w, 1, n).first()),
            VERTEX_BUFFERS => {
                let (start, count) = (w[0] as u32, (w[0] >> 32) as u32);
                if w[1] != 0 {
                    shadow.set_vertex_buffers(start, Some(items::<crate::draw::VertexView>(w, 2, count as usize)), count);
                } else {
                    shadow.set_vertex_buffers(start, None, count);
                }
            }
            TARGETS => {
                let mut handles = [0u64; 8];
                let place = |k: usize| w[3 + k * RECORD..].as_ptr() as u64;
                for (k, h) in handles.iter_mut().enumerate().take(n) {
                    if w[1] >> k & 1 != 0 {
                        *h = place(k);
                    }
                }
                let depth = if w[2] != 0 { place(n) } else { 0 };
                shadow.set_targets(&handles[..n.min(8)], depth);
            }
            _ => {}
        }
    }
}

/// Recordings with words to translate.
static READY: Mutex<VecDeque<Arc<Recording>>> = Mutex::new(VecDeque::new());
/// Recordings the title submitted that wait to be translated, in the order
/// it submitted them: taken before any in [`READY`] (`VICTORY_THIN_URGENT`,
/// on; `0`: in the order their words came, as before). The submitting thread
/// stands at the first of them; a list still being recorded can wait. (Kept
/// under [`READY`]'s lock.)
static URGENT: Mutex<VecDeque<Arc<Recording>>> = Mutex::new(VecDeque::new());
/// Lock-free count of recordings currently waiting in [`URGENT`], checked
/// between chunks so unsubmitted recordings yield immediately to submitted ones.
static URGENT_LEN: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

fn urgent_on() -> bool {
    crate::toggled!("VICTORY_THIN_URGENT")
}

/// Pops one recording from [`URGENT`] if any is waiting (non-blocking helper
/// used by workers and by [`Recording::wait`] so `victory-submit` helps
/// translate blocking urgent lists instead of sleeping idle).
fn try_pop_urgent() -> Option<Arc<Recording>> {
    if URGENT_LEN.load(Relaxed) == 0 {
        return None;
    }
    let _ready = held(&READY);
    let r = held(&URGENT).pop_front()?;
    URGENT_LEN.fetch_sub(1, Relaxed);
    Some(r)
}

/// The title submitted `recording`: if it waits among [`READY`], it is
/// translated before them.
fn hurry(recording: &Arc<Recording>) {
    if !urgent_on() {
        return;
    }
    {
        let mut ready = held(&READY);
        if let Some(at) = ready.iter().position(|r| Arc::ptr_eq(r, recording))
            && let Some(r) = ready.remove(at)
        {
            held(&URGENT).push_back(r);
            URGENT_LEN.fetch_add(1, Relaxed);
            HURRIED.fetch_add(1, Relaxed);
        }
    }
    // Held back for the order: what it is held back for goes ahead with it.
    for waited_for in held_back_for(recording) {
        go_ahead(&waited_for, u64::MAX);
    }
}

/// Recordings moved ahead since the last line ([`hurry`]).
static HURRIED: AtomicU64 = AtomicU64::new(0);

/// Puts `recording` among those that wait for a thread: with the submitted
/// ones ([`URGENT`]) if the title submitted it or something waits for it in
/// the title's order ([`Recording::goes_first`]), else among [`READY`];
/// `ahead`: before those already there. (Which it is is read under
/// [`READY`]'s lock, where [`Recording::wanted_to`] changes it.)
fn enqueue(recording: Arc<Recording>, ahead: bool) {
    let mut ready = held(&READY);
    if urgent_on() && recording.goes_first() {
        let mut urgent = held(&URGENT);
        if ahead {
            urgent.push_front(recording);
        } else {
            urgent.push_back(recording);
        }
        URGENT_LEN.fetch_add(1, Relaxed);
    } else if ahead {
        ready.push_front(recording);
    } else {
        ready.push_back(recording);
    }
}

/// Something waits in the title's order for `recording` (a first part), for
/// its pieces numbered up to `to` ([`older`]'s numbers; `u64::MAX`: for all
/// of it): it and its later parts are taken as the submitted ones are, and
/// do not give way to them ([`Recording::run`]). Without this the wait could
/// be for a recording the title has not submitted yet, which gives way to
/// every submitted one: the submitted list waited for the unsubmitted one,
/// and that one for the submitted ones.
///
/// What such a recording is itself held back for ([`Order`]) goes ahead
/// with it. (One step is all: what those are held back for was closed
/// earlier still, and is among them.)
fn go_first(recording: &Arc<Recording>, to: u64) {
    // (Already waited for: what it is held back for went ahead when it was
    // first waited for, or when it was held back, `Recording::run`.)
    let first = recording.wanted.load(Relaxed) == 0;
    go_ahead(recording, to);
    if first {
        for waited_for in held_back_for(recording) {
            go_ahead(&waited_for, u64::MAX);
        }
    }
}

/// [`go_first`] for `recording` and its later parts alone. (Each part is
/// marked before its later part is looked for, and a part made meanwhile
/// takes the mark from the one it was split from, after it is linked:
/// [`Recording::split`]. So one of the two sees the other.)
fn go_ahead(recording: &Arc<Recording>, to: u64) {
    if !urgent_on() {
        return;
    }
    let mut at = Some(recording.clone());
    while let Some(part) = at {
        part.wanted_to(to);
        at = held(&part.inner).child.clone();
    }
}

/// The recordings `recording` is held back for by the order, if it is
/// ([`Order::hold`]): those closed before it began and not translated yet.
fn held_back_for(recording: &Arc<Recording>) -> Vec<Arc<Recording>> {
    let order = held(&ORDER);
    if order.held.is_empty() {
        return Vec::new();
    }
    let Some(&(began, _)) = order.held.iter().find(|(_, r)| Arc::ptr_eq(r, recording)) else {
        return Vec::new();
    };
    order.before(began).filter_map(Weak::upgrade).collect()
}

/// Since the last line: recordings taken out of [`READY`] to go first
/// because something waited for them in the title's order ([`go_first`]).
static WENT_FIRST: AtomicU64 = AtomicU64::new(0);

/// Whether the lists the title records after a culling list wait for
/// it (`VICTORY_THIN_ORDER`, off unless set; how far: [`order_mode`]).
///
/// Why: with [`on`] a row of trees went missing for a frame every few seconds
/// (RX 9070 XT, 2026-12-03). It did not with `VICTORY_THIN=0` nor with one
/// translating thread, so two lists translated at once are the cause.
/// Translated in the call, a list the title recorded after it had closed
/// another is never translated before that one; here it could be, and what
/// the culling programs' list leaves behind for the others was then read
/// before its time.
///
/// The order: a recording that holds a dispatch or indirect execution made
/// with one of [`CULLING`] or [`MESHLETS`] bound is noted when the title
/// closes it. A
/// recording the title begins after that is not begun to be translated
/// before that one is translated to its end. Every other recording is
/// translated side by side as before and nothing waits for it. Nothing waits
/// for words not recorded yet, so nothing waits for the title: of the noted
/// recordings left, the one closed first can always run.
///
/// And the other way round: the culling call itself is not translated before
/// every stream handed over before the title made it ([`older`]). Either
/// half alone left the row blinking on that PC; both together stopped it.
///
/// Holding every recording back for every one closed before it stopped the
/// row as well, but cost where the processor has few cores to spare (8
/// cores: 5.6 to 35.4 ms of these threads a frame at 8,000 draws and more,
/// So-AFK-So/AFK-VI 77a07e1). Making only the culling calls wait for older
/// streams (kroeeee-eeee/RDNA-proton-line 606ff7d, the second half here)
/// left the row blinking on the same PC.
fn order_on() -> bool {
    order_mode() != 0
}

/// How far the order goes (`VICTORY_THIN_ORDER`, [`crate::live::THIN_ORDER`]):
/// 0 nowhere (lists are translated as their words come; the default); 1
/// the recordings begun after a culling list or a list of the meshlet
/// arguments program wait for it, and the culling calls wait for older
/// streams ([`CULLING`], [`MESHLETS`]); 2 the meshlet arguments program's
/// calls wait for older streams as well; 3 (`all`) every recording waits
/// for every recording closed before it began, which is what cost so much
/// on few cores.
///
/// Why the meshlet arguments program's lists are waited for and its calls
/// do not wait (RX 9070 XT, 12 translating threads, some 220 lists and
/// 40,000 calls a frame, 2026-12-05): with the culling programs alone a row
/// of trees still blinked; with either half for the meshlet lists it did
/// not, at the same 40 frames a second, and with both it did not at 35 (some
/// 13 such lists a frame, each then a line all the lists before it and all
/// after it meet at; 28 with 3). Of the two halves this one adds no call
/// that sleeps: with the other the translating threads slept 85 ms of a
/// frame between them, with this one 9.5.
///
/// Off by default, because the order is waiting: there the thread that
/// submits stood 11.6 ms of a frame for translation with 1 and 3.0 with 0.
/// At 40 frames a second it had 8.4 ms to stand for the card anyway and the
/// frame grew by 0.3 ms; where the card is not what the frame waits for,
/// those 9 ms are the frame's.
///
/// The menu changes it while the title runs. A change is for the recordings
/// begun and the streams handed over after it: what was noted before is
/// still told and let go as it is translated, so nothing is left held back.
fn order_mode() -> u8 {
    crate::live::THIN_ORDER.get().round().clamp(0.0, 3.0) as u8
}

/// The title's programs that cull what is drawn, by the hashes the log names
/// shaders with: the three for trees (found by kroeeee-eeee/RDNA-proton-line
/// 606ff7d), and those for grass, props (with and without culling), simple
/// and far objects that `flashrec` and the walls trace name. With the trees'
/// alone, plants and road studs still blinked on an RX 7900 XTX with 16
/// translating threads. The depth pyramid program is left out (never bound
/// in the runs looked at); the meshlet arguments program is [`MESHLETS`].
const CULLING: [&str; 8] = [
    "55679a0547649d0b",
    "89d08e561897d4e5",
    "f8f50ab85e7b10bb",
    "9209777e8face9dd",
    "17af15c4015cb4b6",
    "fdd56d97a806bcca",
    "42f717f1b4d18e94",
    "1c4b3c0547e3e6fa",
];

/// The program that writes the arguments the meshlet draws are made with
/// (`meshlet_args` in `flashrec`'s table). Apart from [`CULLING`], because
/// it is bound in many lists (some 13 a frame) and asks less of the order
/// ([`meshlets_ask`]): an RX 9060 XT lost the primitives of its mesh shader
/// culling pipelines for single frames with [`CULLING`] alone, and an
/// RX 9070 XT a row of trees.
const MESHLETS: [&str; 1] = ["9146291b38ea9ce1"];

/// What a dispatch or indirect execution asks of the order
/// ([`older::at_call`]).
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
struct Asks {
    /// The call waits for the streams handed over before it ([`older`]).
    waits: bool,
    /// Its recording is one those begun after it is closed wait for
    /// ([`Front::marked`]).
    waited_for: bool,
}

/// What a call made with `pipeline` bound (the title's, alive, or null)
/// asks: both of a culling program, and of the meshlet arguments program
/// what the mode says.
fn of_culling(pipeline: This) -> Asks {
    let mode = order_mode();
    if mode == 0 {
        return Asks::default();
    }
    if crate::pipeline::has_shader(pipeline, &CULLING) {
        return Asks { waits: true, waited_for: true };
    }
    let (waits, waited_for) = meshlets_ask(mode);
    if (waits || waited_for) && crate::pipeline::has_shader(pipeline, &MESHLETS) {
        Asks { waits, waited_for }
    } else {
        Asks::default()
    }
}

/// Of the meshlet arguments program's calls, by [`order_mode`]: whether
/// they wait for older streams, and whether their recordings are waited
/// for.
const fn meshlets_ask(mode: u8) -> (bool, bool) {
    match mode {
        0 => (false, false),
        1 => (false, true),
        _ => (true, true),
    }
}

/// The culling calls' own wait ([`order_on`]; after
/// kroeeee-eeee/RDNA-proton-line 606ff7d): each stream handed over gets a
/// number; a culling call writes into its stream how many were handed over
/// when the title made it (the title's thread does not wait); the thread of
/// ours that comes to that word sleeps until every older stream is
/// translated, 100 ms at most (`VICTORY_THIN_ORDER_WAIT_MS`, in the menu).
///
/// No two threads wait for each other: a stream is numbered when it is
/// handed over, after every call in it was made, so a call waits only for
/// streams older than its own, and its list's older streams are translated
/// before it. A recording held back by [`Order`] began after the culling
/// recording was closed, so none of its streams is older than a call in
/// that one. The bound is for every thread of ours waiting while an
/// older stream has none to run it.
///
/// What a call waits for goes first ([`go_first`]): the recordings the older
/// streams are of are taken as the submitted ones are. (Before, a submitted
/// culling list could sleep its bound out for a stream of a recording not
/// submitted yet, which gave way to every submitted one meanwhile; a wait
/// that gives up lets the call run before that stream, which is the fault
/// the wait is for.)
mod older {
    use super::*;
    use std::collections::BTreeMap;

    /// The streams not translated yet by number, and the recording each was
    /// handed over by (its first part).
    type Waiting = BTreeMap<u64, Weak<Recording>>;

    /// Streams handed over so far, and those not translated yet.
    static HANDED: AtomicU64 = AtomicU64::new(0);
    static WAITING: Mutex<Waiting> = Mutex::new(BTreeMap::new());
    /// Rung when the oldest stream not translated yet is translated.
    static MOVED: Condvar = Condvar::new();
    /// Threads sleeping on [`MOVED`] (changed under [`WAITING`]'s lock).
    static SLEEPING: AtomicU64 = AtomicU64::new(0);
    /// Since the last line: culling calls, the microseconds the translating
    /// threads waited for older streams, waits that gave up, waits longer
    /// than [`LONG`], the longest wait's microseconds.
    static STATS: [AtomicU64; 5] = [const { AtomicU64::new(0) }; 5];
    /// A wait longer than this is counted on its own in the line: the first
    /// value of the bound, so that a run shows how many of its waits would
    /// have given up with that one.
    const LONG: std::time::Duration = std::time::Duration::from_millis(20);

    /// The longest a call waits (`VICTORY_THIN_ORDER_WAIT_MS`, 100 ms; with
    /// 20 ms, the first value, waits gave up in heavy scenes and where an
    /// older list stood at a pipeline being made, and the ground blinked).
    fn most() -> std::time::Duration {
        std::time::Duration::from_millis(crate::live::THIN_ORDER_WAIT_MS.get().clamp(0.0, 200.0) as u64)
    }

    /// A stream of `recording` is handed over: its number (none with the
    /// order off).
    pub(super) fn handed(recording: &Arc<Recording>) -> Option<u64> {
        if !order_on() {
            return None;
        }
        // (Numbered under the lock, so a number a call wrote down is among
        // the waiting until its stream is translated.)
        let mut waiting = held(&WAITING);
        let number = HANDED.fetch_add(1, AcqRel) + 1;
        waiting.insert(number, Arc::downgrade(recording));
        Some(number)
    }

    /// The stream of that number is translated (or let go of).
    pub(super) fn translated(number: u64) {
        let mut waiting = held(&WAITING);
        let oldest = waiting.first_key_value().is_some_and(|(&first, _)| first == number);
        waiting.remove(&number);
        if oldest && SLEEPING.load(Relaxed) != 0 {
            MOVED.notify_all();
        }
    }

    /// In the title's call, before a dispatch or indirect execution is
    /// written down: one made with a culling program bound marks its
    /// recording and notes how far the handing over was (each as the
    /// program asks: [`of_culling`]).
    #[inline]
    pub(super) fn at_call(front: &mut Front) {
        if front.culling.waited_for {
            front.marked = true;
        }
        if front.culling.waits {
            front.put(OLDER, &[HANDED.load(Acquire)]);
        }
    }

    /// The call after this was made when `before` streams were handed over:
    /// they are waited for.
    pub(super) fn at_translation(before: u64) {
        STATS[0].fetch_add(1, Relaxed);
        let older = |w: &mut Waiting| w.first_key_value().is_some_and(|(&oldest, _)| oldest <= before);
        let most = most();
        if most.is_zero() {
            return;
        }
        // Whose the older streams are: they go first, so that the wait is
        // not for a recording that gives way to the submitted ones.
        let owners = {
            let mut waiting = held(&WAITING);
            if !older(&mut waiting) {
                return;
            }
            let mut owners: Vec<Arc<Recording>> = Vec::new();
            for owner in waiting.range(..=before).filter_map(|(_, owner)| owner.upgrade()) {
                if !owners.iter().any(|o| Arc::ptr_eq(o, &owner)) {
                    owners.push(owner);
                }
            }
            owners
        };
        for owner in &owners {
            go_first(owner, before);
        }
        // (Let go of with no lock held: the last of a recording ends it.)
        drop(owners);
        let waiting = held(&WAITING);
        let began = std::time::Instant::now();
        SLEEPING.fetch_add(1, Relaxed);
        let (waiting, result) = MOVED.wait_timeout_while(waiting, most, older).unwrap_or_else(|e| e.into_inner());
        SLEEPING.fetch_sub(1, Relaxed);
        drop(waiting);
        let waited = began.elapsed();
        if result.timed_out() {
            STATS[2].fetch_add(1, Relaxed);
        }
        if waited > LONG {
            STATS[3].fetch_add(1, Relaxed);
        }
        let micros = waited.as_micros() as u64;
        STATS[1].fetch_add(micros, Relaxed);
        STATS[4].fetch_max(micros, Relaxed);
    }

    /// For the frame-rate line.
    pub(super) fn line(frames: f64) {
        let [calls, micros, gave_up, long, longest] = STATS.each_ref().map(|n| n.swap(0, Relaxed) as f64);
        tracing::info!(
            "culling calls per frame (VICTORY_THIN_ORDER): {:.1}; the translating threads waited {:.2} ms for older streams; {:.2} waits gave up after {} ms (VICTORY_THIN_ORDER_WAIT_MS); since the last line {long:.0} waits were longer than {} ms, the longest {:.1} ms",
            calls / frames,
            micros / 1000.0 / frames,
            gave_up / frames,
            most().as_millis(),
            LONG.as_millis(),
            longest / 1000.0
        );
    }
}

/// The order of what the title recorded ([`order_on`]): stamps that count
/// its recordings' beginnings and closings, the closings of the recordings
/// not translated to their end yet, and what is held back for them (`T`: a
/// recording; `P`: what names a closed one, for [`go_first`]).
struct Order<T, P = ()> {
    /// The stamp given last.
    last: u64,
    /// The stamps at which the recordings closed and not translated to their
    /// end yet were closed, and whose each is.
    pending: std::collections::BTreeMap<u64, P>,
    /// Held back: the stamp it began at, and what it is.
    held: Vec<(u64, T)>,
}

impl<T, P> Order<T, P> {
    const fn new() -> Self {
        Order { last: 0, pending: std::collections::BTreeMap::new(), held: Vec::new() }
    }

    /// The next stamp: a recording begins.
    fn stamp(&mut self) -> u64 {
        self.last += 1;
        self.last
    }

    /// A recording (`whose`) is closed: the stamp to tell [`Self::finished`]
    /// once it is translated to its end.
    fn closed(&mut self, whose: P) -> u64 {
        let at = self.stamp();
        self.pending.insert(at, whose);
        at
    }

    /// Whose the closed recordings are that what began at `began` waits for.
    fn before(&self, began: u64) -> impl Iterator<Item = &P> {
        self.pending.range(..began).map(|(_, whose)| whose)
    }

    /// Whether what began at `began` may be translated now: nothing closed
    /// before it began is left. (Its own closing is later than its beginning.)
    fn may_run(&self, began: u64) -> bool {
        self.pending.first_key_value().is_none_or(|(&closed, _)| closed >= began)
    }

    /// Holds `what` back until [`Self::may_run`] says so for `began`.
    fn hold(&mut self, began: u64, what: T) {
        self.held.push((began, what));
    }

    /// The recording closed at `closed` is translated to its end: what may
    /// run now of what was held back, the earliest first.
    fn finished(&mut self, closed: u64) -> Vec<T> {
        self.pending.remove(&closed);
        if self.held.is_empty() {
            return Vec::new();
        }
        let first = self.pending.first_key_value().map_or(u64::MAX, |(&closed, _)| closed);
        let mut free = Vec::new();
        let mut i = 0;
        while i < self.held.len() {
            if self.held[i].0 <= first {
                free.push(self.held.swap_remove(i));
            } else {
                i += 1;
            }
        }
        free.sort_by_key(|f| f.0);
        free.into_iter().map(|f| f.1).collect()
    }
}

static ORDER: Mutex<Order<Arc<Recording>, Weak<Recording>>> = Mutex::new(Order::new());
/// Since the last line: recordings held back for the order ([`order_on`]).
static ORDER_HELD: AtomicU64 = AtomicU64::new(0);

/// The recording closed at `closed` is translated to its end
/// ([`Order::finished`]): what was held back for it goes among the
/// recordings to translate, ahead of those that came since.
fn order_finished(closed: u64) {
    let free = held(&ORDER).finished(closed);
    if free.is_empty() {
        return;
    }
    let several = free.len() > 1;
    {
        let mut ready = held(&READY);
        let urgent = urgent_on();
        for r in free.into_iter().rev() {
            if urgent && r.goes_first() {
                held(&URGENT).push_front(r);
                URGENT_LEN.fetch_add(1, Relaxed);
            } else {
                ready.push_front(r);
            }
        }
    }
    if several {
        WORK.notify_all();
    } else {
        WORK.notify_one();
    }
}

std::thread_local! {
    /// This thread translates lists (one of [`start`]'s).
    static TRANSLATOR: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// Its number from 1 among them ([`lane`]); 0 on every other thread.
    static LANE: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// This thread's number among those that translate lists, from 1; 0 for any
/// other thread.
#[inline]
pub(crate) fn lane() -> usize {
    LANE.get()
}

/// What a translating thread spends its time on besides translating, for the
/// line ([`timed`]): making a texture's host copy, making a buffer's (or a
/// window's), taking staging for an upload, waiting for new memory to be
/// mapped (inside the others), waiting for the buffer maps' locks; and the
/// locks it waited for ([`locked`]): a shard of a heap's queue of textures
/// picked by index, a slot's (`Made`), the map of placed textures, the
/// runtime's changes of mapping (a texture copied back); and read-back
/// buffers made by the driver (it waits for the card's paging there).
#[derive(Clone, Copy)]
pub(crate) enum Cost {
    Texture,
    Buffer,
    Staging,
    Mapped,
    Lock,
    TextureQueue,
    Slot,
    Placed,
    Mapping,
    ReadBack,
    Windows,
}

/// Per [`Cost`]: since the last line, times and microseconds, and the
/// longest.
static COSTS: [[AtomicU64; 3]; 11] = [const { [const { AtomicU64::new(0) }; 3] }; 11];

/// `m` locked, the wait timed as `cost` on a translating thread when it is
/// taken by another ([`timed`]; nothing is timed when it is free).
#[inline]
pub(crate) fn locked<T>(m: &Mutex<T>, cost: Cost) -> std::sync::MutexGuard<'_, T> {
    match m.try_lock() {
        Ok(guard) => guard,
        Err(std::sync::TryLockError::Poisoned(e)) => e.into_inner(),
        Err(std::sync::TryLockError::WouldBlock) => {
            let _wait = timed(cost);
            held(m)
        }
    }
}

/// Times the scope it lives in, on a translating thread only.
pub(crate) struct Timed(Option<(Cost, std::time::Instant)>);

impl Drop for Timed {
    fn drop(&mut self) {
        if let Some((cost, since)) = self.0 {
            let us = since.elapsed().as_micros() as u64;
            let c = &COSTS[cost as usize];
            c[0].fetch_add(1, Relaxed);
            c[1].fetch_add(us, Relaxed);
            c[2].fetch_max(us, Relaxed);
            if matches!(cost, Cost::Lock | Cost::TextureQueue | Cost::Slot | Cost::Placed | Cost::Mapping | Cost::Windows) {
                WAITED.set(WAITED.get() + us);
            }
        }
    }
}

std::thread_local! {
    /// Microseconds this translating thread waited for the locks [`Timed`]
    /// times, since it began: what of a list's time went to them
    /// ([`LONGEST`]).
    static WAITED: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// [`Timed`] for `cost`.
#[inline]
pub(crate) fn timed(cost: Cost) -> Timed {
    Timed(TRANSLATOR.get().then(|| (cost, std::time::Instant::now())))
}

/// Whether this thread translates lists.
#[inline]
pub(crate) fn translating() -> bool {
    TRANSLATOR.get()
}

/// Tests: this thread is taken for one that translates lists.
#[cfg(test)]
pub(crate) fn translate_here(on: bool) {
    TRANSLATOR.set(on);
}

/// The costs' part of the line, per frame.
fn costs_line(frames: f64) -> String {
    const NAMES: [&str; 11] = [
        "textures made",
        "buffers made",
        "staging",
        "mapped waits (inside those)",
        "title buffers map lock waits (shadow BUFFERS)",
        "texture queue lock waits",
        "slot lock waits",
        "placed textures lock waits",
        "mapping lock waits",
        "read-back buffers made",
        "windows map lock waits (shadow LOOSE)",
    ];
    let mut out = String::new();
    for (name, c) in NAMES.iter().zip(&COSTS) {
        let (n, us, most) = (c[0].swap(0, Relaxed), c[1].swap(0, Relaxed), c[2].swap(0, Relaxed));
        if !out.is_empty() {
            out.push_str(", ");
        }
        out.push_str(&format!(
            "{name} {:.1} in {:.2} ms (longest {:.1} ms)",
            n as f64 / frames,
            us as f64 / 1000.0 / frames,
            most as f64 / 1000.0
        ));
    }
    out
}
static WORK: Condvar = Condvar::new();
/// How long a translating thread waits for work before it lets go of what it
/// holds and waits again.
const IDLE: std::time::Duration = std::time::Duration::from_millis(250);
/// Lists of ours nobody uses, closed.
static BACKS: Mutex<Vec<usize>> = Mutex::new(Vec::new());
/// Since the last line of the log: streams handed over; calls translated and
/// the microseconds that took (all threads), recordings translated, and
/// recordings let go of in the middle.
static CHUNKS: AtomicU64 = AtomicU64::new(0);
static STATS: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];
/// Since the last line: recordings the title submitted before they were
/// translated, the microseconds they were late in all, the most of one: what
/// the submitting thread can have stood waiting for us (the card's line
/// counts it as the title not having submitted).
static LATE: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];

/// For the overlay: [`STATS`] and [`LATE`] as they stand (the line takes
/// them every second); `None` when the line is not made.
pub(crate) fn peek() -> Option<([u64; 4], [u64; 3])> {
    (wanted() && on()).then(|| (STATS.each_ref().map(|s| s.load(Relaxed)), LATE.each_ref().map(|s| s.load(Relaxed))))
}

/// Resets the per-second [`STATS`] and [`LATE`] counters when the verbose
/// stats log line is skipped (release builds) so the overlay shows the last
/// second rather than a cumulative lifetime total and frozen startup spike.
pub(crate) fn reset_line() {
    if !wanted() || !on() {
        return;
    }
    for s in &STATS {
        s.swap(0, Relaxed);
    }
    for l in &LATE {
        l.swap(0, Relaxed);
    }
}
/// The clock of [`Recording::submitted_at`].
static EPOCH: std::sync::LazyLock<std::time::Instant> = std::sync::LazyLock::new(std::time::Instant::now);

fn micros_now() -> u64 {
    (EPOCH.elapsed().as_micros() as u64).max(1)
}

fn held<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// One recording of a title list: what was written of it and not translated
/// yet, and the list of ours it goes to.
pub(crate) struct Recording {
    kind: u32,
    inner: Mutex<Inner>,
    /// Translated to its end.
    done: AtomicBool,
    moved: Condvar,
    abandoned: AtomicBool,
    /// When the title submitted it ([`micros_now`]; 0: not yet).
    submitted_at: AtomicU64,
    /// When it last went among the recordings waiting for a thread
    /// ([`micros_now`]; 0: never), for [`QUEUED`].
    queued_at: AtomicU64,
    /// Microseconds its translation took so far, calls translated, and when
    /// its first words began to be translated (0: not yet): [`LONGEST`].
    busy: AtomicU64,
    calls: AtomicU64,
    began: AtomicU64,
    /// Of that: draws, dispatches and indirect executions translated, and
    /// microseconds its threads waited for locks meanwhile ([`WAITED`]).
    work: AtomicU64,
    waited: AtomicU64,
    /// Pieces handed over, pieces taken to translate (in order, so a piece
    /// numbered below `taken` is translated or being translated).
    handed: AtomicU64,
    taken: AtomicU64,
    /// Pieces queued behind its thread when it took one: the most; the first
    /// piece taken with [`DEEP`] or more behind it (`u64::MAX`: none), and
    /// pieces taken so (where a second thread could have begun).
    backlog: AtomicU64,
    deep_from: AtomicU64,
    deep: AtomicU64,
    /// Its words read ahead of its translation ([`ahead_hand`]).
    ahead: Mutex<Ahead>,
    /// Of the later part of a split recording: the recording it is part of
    /// ([`Recording::split`]); the records its targets were given at its
    /// start (its state points into them).
    parent: OnceLock<Weak<Recording>>,
    records: Mutex<Box<[u64]>>,
    /// Of a split recording: parts not translated to their end yet.
    segments_left: AtomicU32,
    /// Of a later part: the number its first piece has in the whole
    /// recording, and which part it is (1: the first later one).
    base: AtomicU64,
    part: AtomicU32,
    /// Claimed once by an R2 `SubmissionPrep` (prevents background inspection
    /// if the same recording is ever submitted twice without reset).
    prep_claimed: AtomicBool,
    /// Something waits in the title's order for its pieces numbered up to
    /// this ([`older`]'s numbers; `u64::MAX`: for all of it; 0: nothing
    /// does): it is taken as a submitted one is ([`go_first`]).
    wanted: AtomicU64,
    /// Of the first part of a split recording: what its closing piece tells
    /// the order ([`order_finished`]), kept until every part is translated
    /// ([`Recording::told`]).
    tell: AtomicU64,
}

/// Since the last line, of the recordings translated to their end: the one
/// that took longest to translate (microseconds on its threads, its calls,
/// microseconds from its first words translated to its end), and how many
/// took over [`LONG_LIST_US`]. A recording is translated by one thread at a
/// time, in order: such a list is what the submitting thread waits for
/// while the other threads have nothing to do.
static LONGEST: Mutex<Longest> = Mutex::new(Longest { busy: 0, calls: 0, span: 0, work: 0, waited: 0, kind: 0, pieces: 0, backlog: 0, deep_from: 0, deep: 0 });

/// What [`LONGEST`] keeps of a recording: microseconds translating, calls,
/// microseconds from its first words to its end, draws and dispatches,
/// microseconds waited for locks, and the kind of list (0 direct, 2 compute,
/// 3 copy).
#[derive(Clone, Copy, Default)]
struct Longest {
    busy: u64,
    calls: u64,
    span: u64,
    work: u64,
    waited: u64,
    kind: u32,
    /// Its pieces, the most queued behind its thread, the first taken with
    /// [`DEEP`] or more behind it, pieces taken so.
    pieces: u64,
    backlog: u64,
    deep_from: u64,
    deep: u64,
}
static LONG_LISTS: AtomicU64 = AtomicU64::new(0);
/// Pieces queued behind a translating thread from which a second could take
/// the rest ([`Recording::deep`]).
const DEEP: u64 = 4;
/// Pieces queued behind a translating thread from which a second takes
/// some (`VICTORY_THIN_SPLIT`).
const SPLIT_MIN: u64 = 8;
/// Since the last line: recordings split, pieces moved to second threads,
/// second parts begun with a state not the title's, splits not made for
/// want of where to begin.
static SPLITS: [AtomicU64; 5] = [const { AtomicU64::new(0) }; 5];

/// The most parts a recording is split into (`VICTORY_THIN_SPLIT_PARTS`,
/// 4; each later part can be split again while it has [`SPLIT_MIN`]
/// pieces behind its thread).
fn split_parts() -> u32 {
    static PARTS: OnceLock<u32> = OnceLock::new();
    *PARTS.get_or_init(|| std::env::var("VICTORY_THIN_SPLIT_PARTS").ok().and_then(|v| v.trim().parse().ok()).unwrap_or(4u32).clamp(2, 16))
}
const LONG_LIST_US: u64 = 8_000;
/// Since the last line: submitted recordings that waited for a thread
/// (among [`READY`] or [`URGENT`] after their submission), the microseconds
/// they waited in all, the most of one. Waits here are what more threads
/// would take away; the rest of the lateness is translation itself.
static QUEUED: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];

#[derive(Default)]
struct Inner {
    chunks: VecDeque<Vec<u64>>,
    /// For each of `chunks`: the stamp to ask [`Order::may_run`] with before
    /// it is translated, and the one to tell [`Order::finished`] after (0:
    /// none; `Front::hand_over`).
    marks: VecDeque<(u64, u64)>,
    /// For each of `chunks`: its number among all streams handed over
    /// ([`older`]; none with the order off).
    numbers: VecDeque<Option<u64>>,
    /// Streams translated (commands may name places in them until the end).
    kept: Vec<Vec<u64>>,
    /// It is among [`READY`] or being translated.
    scheduled: bool,
    /// The title needs the open back list for a synchronous host API call.
    waiting_for_back: bool,
    /// The list of ours (0: none yet).
    back: usize,
    /// That list was closed by the stream.
    closed: bool,
    /// The part of it a second thread translates, once split
    /// ([`Recording::split`]), and whether this one's part is translated.
    child: Option<Arc<Recording>>,
    first_done: bool,
    /// Callbacks invoked once `closed` becomes true (used by R2 / M4 to detect
    /// the exact instant all recordings of a submission finish translating).
    on_done: Vec<Box<dyn FnOnce() + Send>>,
}

impl Recording {
    fn new(kind: u32) -> Self {
        Recording {
            kind,
            inner: Mutex::default(),
            done: AtomicBool::new(false),
            moved: Condvar::new(),
            abandoned: AtomicBool::new(false),
            submitted_at: AtomicU64::new(0),
            queued_at: AtomicU64::new(0),
            busy: AtomicU64::new(0),
            calls: AtomicU64::new(0),
            began: AtomicU64::new(0),
            work: AtomicU64::new(0),
            waited: AtomicU64::new(0),
            handed: AtomicU64::new(0),
            taken: AtomicU64::new(0),
            backlog: AtomicU64::new(0),
            deep_from: AtomicU64::new(u64::MAX),
            deep: AtomicU64::new(0),
            ahead: Mutex::default(),
            parent: OnceLock::new(),
            records: Mutex::default(),
            segments_left: AtomicU32::new(0),
            base: AtomicU64::new(0),
            part: AtomicU32::new(0),
            prep_claimed: AtomicBool::new(false),
            wanted: AtomicU64::new(0),
            tell: AtomicU64::new(0),
        }
    }

    /// Taken before the recordings the title has not submitted: it is
    /// submitted, or something waits for it in the title's order.
    fn goes_first(&self) -> bool {
        self.submitted_at.load(Relaxed) != 0 || self.wanted.load(Relaxed) != 0
    }

    /// Something waits for its pieces numbered up to `to` ([`go_first`]):
    /// if it waits among [`READY`], it goes before the submitted ones.
    fn wanted_to(self: &Arc<Self>, to: u64) {
        if self.wanted.load(Relaxed) >= to {
            return;
        }
        // (Under the lock `enqueue` reads it under: a recording is in
        // `READY` only if nothing waited for it when it went there, and
        // the first that does takes it out.)
        let mut ready = held(&READY);
        if self.wanted.fetch_max(to, Relaxed) != 0 {
            return;
        }
        if let Some(at) = ready.iter().position(|r| Arc::ptr_eq(r, self))
            && let Some(r) = ready.remove(at)
        {
            held(&URGENT).push_front(r);
            URGENT_LEN.fetch_add(1, Relaxed);
            WENT_FIRST.fetch_add(1, Relaxed);
        }
    }

    /// Whether something waits in the title's order for its next piece,
    /// numbered `next` (none: no number, or no piece). Once the pieces
    /// waited for are taken it is a recording like the others again.
    fn awaited(&self, next: Option<u64>) -> bool {
        loop {
            match self.wanted.load(Relaxed) {
                0 => return false,
                u64::MAX => return true,
                to if next.is_some_and(|n| n <= to) => return true,
                to => {
                    if self.wanted.compare_exchange(to, 0, Relaxed, Relaxed).is_ok() {
                        return false;
                    }
                }
            }
        }
    }

    /// Its closing piece is translated, which tells the order `tell`
    /// ([`order_finished`]): now, or, said by a later part of a split
    /// recording, once every part is translated ([`Recording::complete`]).
    /// (The closing piece of a split recording is in its last part, and the
    /// parts before it may still be at their pieces.)
    fn told(self: &Arc<Self>, tell: u64) {
        match self.parent.get().and_then(|_| self.root()) {
            Some(first) => first.tell.store(tell, Release),
            None => order_finished(tell),
        }
    }

    /// Claims exclusive R2 background-planning ownership of this recording's
    /// backing list (returns `false` if already claimed by an earlier submit).
    pub(crate) fn claim_prep(&self) -> bool {
        !self.prep_claimed.swap(true, AcqRel)
    }

    /// Registers `f` to run once this recording finishes translating (or runs
    /// `f` immediately on the calling thread if it is already translated).
    pub(crate) fn on_done(&self, f: impl FnOnce() + Send + 'static) {
        if self.done.load(Acquire) {
            f();
            return;
        }
        let mut inner = held(&self.inner);
        if self.done.load(Acquire) {
            drop(inner);
            f();
            return;
        }
        inner.on_done.push(Box::new(f));
    }

    /// A thread took it to translate: how long it stood waiting for one
    /// after it was submitted ([`QUEUED`]).
    fn picked(&self) {
        let submitted = self.submitted_at.load(Relaxed);
        if submitted == 0 {
            return;
        }
        let since = submitted.max(self.queued_at.load(Relaxed));
        let waited = micros_now().saturating_sub(since);
        QUEUED[0].fetch_add(1, Relaxed);
        QUEUED[1].fetch_add(waited, Relaxed);
        QUEUED[2].fetch_max(waited, Relaxed);
    }

    /// Translated to its end: noted for [`LONGEST`].
    fn finished(&self) {
        let busy = self.busy.load(Relaxed);
        if busy > LONG_LIST_US {
            LONG_LISTS.fetch_add(1, Relaxed);
        }
        let span = micros_now().saturating_sub(self.began.load(Relaxed));
        let mut longest = held(&LONGEST);
        if busy > longest.busy {
            *longest = Longest {
                busy,
                calls: self.calls.load(Relaxed),
                span,
                work: self.work.load(Relaxed),
                waited: self.waited.load(Relaxed),
                kind: self.kind,
                pieces: self.handed.load(Relaxed),
                backlog: self.backlog.load(Relaxed),
                deep_from: self.deep_from.load(Relaxed),
                deep: self.deep.load(Relaxed),
            };
        }
    }

    pub(crate) fn done(&self) -> bool {
        self.done.load(Acquire)
    }

    /// Before piece `seq` is translated into `back`: what the words before
    /// it say the title set, against the state they left
    /// (`VICTORY_THIN_SPLIT_CHECK`).
    #[cfg(windows)]
    fn check(&self, seq: u64, back: This) {
        use crate::draw::checkpoint::{COUNTS, compared};
        let mark = {
            let mut ahead = held(&self.ahead);
            while ahead.marks.front().is_some_and(|m| m.0 < seq) {
                ahead.marks.pop_front();
            }
            ahead.marks.front().filter(|m| m.0 == seq).map(|m| m.1)
        };
        let (Some(mark), Some(state)) = (mark, super::title_digest(back)) else {
            COUNTS[2].fetch_add(1, Relaxed);
            return;
        };
        compared(mark, state);
    }

    /// With [`SPLIT_MIN`] or more pieces queued behind this thread after
    /// piece `seq` (`left` of them): a second thread takes those from about
    /// the middle on, and what the title hands over from now on, into a
    /// list of ours of its own begun where they begin (what the title set
    /// there, followed from the words: [`Ahead::snaps`]). Its host lists
    /// run after this one's ([`super::join_split`]). Once per recording.
    #[cfg(windows)]
    fn split(self: &Arc<Self>, seq: u64, left: u64) {
        if self.abandoned.load(Acquire) {
            return;
        }
        {
            let inner = held(&self.inner);
            if inner.child.is_some() || inner.waiting_for_back {
                return;
            }
        }
        let part = self.part.load(Relaxed);
        if part + 1 >= split_parts() {
            return;
        }
        // (Pieces are numbered in the whole recording, whose first part
        // follows what the title set.)
        let Some(root) = self.root() else { return };
        let seq = seq + self.base.load(Relaxed);
        let target = seq + 1 + left / 2;
        let snap = {
            let ahead = held(&root.ahead);
            ahead
                .snaps
                .iter()
                .filter(|(s, _)| *s > seq + 1 && *s <= seq + left)
                .min_by_key(|(s, _)| s.abs_diff(target))
                .map(|(s, shadow)| (*s, shadow.clone()))
        };
        let Some((at, shadow)) = snap else {
            SPLITS[3].fetch_add(1, Relaxed);
            return;
        };
        let child = Arc::new(Recording::new(self.kind));
        let _ = child.parent.set(Arc::downgrade(self));
        child.base.store(at, Relaxed);
        child.part.store(part + 1, Relaxed);
        let back = back_list(self.kind);
        held(&child.inner).back = back as usize;
        let mut records = Box::default();
        if !super::begin_split(back, &shadow, &mut records) {
            SPLITS[2].fetch_add(1, Relaxed);
            static SAID: std::sync::Once = std::sync::Once::new();
            SAID.call_once(|| tracing::warn!("a split list's second part began with a state other than the title's; aborting split (VICTORY_THIN_SPLIT)"));
            return;
        }
        *held(&child.records) = records;
        child.submitted_at.store(self.submitted_at.load(Relaxed), Relaxed);
        self.segments_left.store(2, Release);
        let moved = {
            let mut inner = held(&self.inner);
            let from = (at - seq - 1) as usize;
            let seq = seq - self.base.load(Relaxed);
            let _ = seq;
            let mut later = held(&child.inner);
            if inner.waiting_for_back || from >= inner.chunks.len() {
                drop(later);
                drop(inner);
                self.segments_left.store(0, Release);
                return;
            }
            later.chunks = inner.chunks.split_off(from);
            // (The order's marks and the streams' numbers go with their
            // pieces: one each per chunk.)
            let marks_from = from.min(inner.marks.len());
            later.marks = inner.marks.split_off(marks_from);
            let numbers_from = from.min(inner.numbers.len());
            later.numbers = inner.numbers.split_off(numbers_from);
            later.scheduled = true;
            let moved = later.chunks.len() as u64;
            drop(later);
            inner.child = Some(child.clone());
            moved
        };
        if self.abandoned.load(Acquire) {
            child.abandoned.store(true, Release);
        }
        SPLITS[0].fetch_add(1, Relaxed);
        SPLITS[1].fetch_add(moved, Relaxed);
        SPLITS[4].fetch_max(u64::from(part) + 2, Relaxed);
        child.queued_at.store(micros_now(), Relaxed);
        // (After it is linked: `go_ahead`.)
        child.wanted.fetch_max(self.wanted.load(Relaxed), Relaxed);
        enqueue(child, false);
        WORK.notify_one();
    }

    /// One part of a split recording is translated to its end: with both,
    /// the second's host lists join the first's, and it is done.
    fn segment_done(&self) {
        if self.segments_left.fetch_sub(1, AcqRel) != 1 {
            return;
        }
        let (first, child) = {
            let inner = held(&self.inner);
            (inner.back as This, inner.child.clone())
        };
        let Some(child) = child else { return };
        let second = held(&child.inner).back as This;
        #[cfg(windows)]
        super::join_split(first, second);
        self.whole(held(&self.inner));
    }

    /// Waits until it is translated. While waiting on a non-translator thread
    /// (such as `victory-submit`), helps translate any unstarted `URGENT`
    /// recordings instead of sleeping idle.
    pub(crate) fn wait(&self) {
        while !self.done() {
            if !TRANSLATOR.get()
                && let Some(urgent) = try_pop_urgent()
            {
                urgent.picked();
                if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| urgent.run())).is_err() {
                    crate::host::fail(format_args!("a thread helping translate urgent lists panicked"));
                }
                crate::host::flush_retired_local();
                continue;
            }
            let inner = held(&self.inner);
            if !self.done() {
                drop(self.moved.wait(inner).unwrap_or_else(|e| e.into_inner()));
            }
        }
    }

    /// The list of ours it went to (null: it was never begun).
    pub(crate) fn back(&self) -> This {
        held(&self.inner).back as This
    }

    /// Translates what there is. Unsubmitted recordings yield between chunks
    /// when submitted `URGENT` recordings are waiting for a worker, unless
    /// something waits in the title's order for the next chunk
    /// ([`Recording::awaited`]). A thread that only helps while it waits for
    /// a submitted one ([`Recording::wait`]) takes of an unsubmitted
    /// recording no more than what is waited for.
    fn run(self: &Arc<Self>) {
        loop {
            let (chunk, back, seq, left, tell, number) = {
                let mut inner = held(&self.inner);
                if self.submitted_at.load(Relaxed) == 0
                    && !inner.chunks.is_empty()
                    && (!TRANSLATOR.get() || (self.calls.load(Relaxed) < 512 && URGENT_LEN.load(Relaxed) > 0))
                    && !self.awaited(inner.numbers.front().copied().flatten())
                {
                    drop(inner);
                    enqueue(self.clone(), false);
                    WORK.notify_one();
                    return;
                }
                // In the title's order (`order_on`): held back while a
                // recording closed before this one began is not translated
                // to its end. It stays scheduled; `order_finished` puts it
                // back among the recordings to translate.
                if let Some(&(ask, _)) = inner.marks.front()
                    && ask != 0
                {
                    let mut order = held(&ORDER);
                    if !order.may_run(ask) {
                        order.hold(ask, self.clone());
                        ORDER_HELD.fetch_add(1, Relaxed);
                        // What a submitted or awaited recording is held
                        // back for goes ahead with it (`go_first`; read
                        // under the order's lock, as `hurry` and
                        // `go_first` look under it for what is held).
                        let ahead: Vec<Arc<Recording>> =
                            if self.goes_first() { order.before(ask).filter_map(Weak::upgrade).collect() } else { Vec::new() };
                        drop(order);
                        drop(inner);
                        for waited_for in &ahead {
                            go_ahead(waited_for, u64::MAX);
                        }
                        return;
                    }
                }
                // Pieces queued behind the one taken now.
                let left = inner.chunks.len().saturating_sub(1) as u64;
                let mut seq = 0;
                let Some(chunk) = inner.chunks.pop_front().inspect(|_| {
                    seq = self.taken.fetch_add(1, Relaxed);
                    self.backlog.fetch_max(left, Relaxed);
                    if left >= DEEP {
                        self.deep.fetch_add(1, Relaxed);
                        self.deep_from.fetch_min(seq, Relaxed);
                    }
                }) else {
                    inner.scheduled = false;
                    if inner.waiting_for_back {
                        self.moved.notify_all();
                    }
                    // (Split: this part is all there is of it.)
                    if inner.child.is_some() && !std::mem::replace(&mut inner.first_done, true) {
                        drop(inner);
                        self.segment_done();
                    }
                    return;
                };
                let (_, tell) = inner.marks.pop_front().unwrap_or_default();
                let number = inner.numbers.pop_front().flatten();
                if inner.back == 0 {
                    inner.back = back_list(self.kind) as usize;
                }
                (chunk, inner.back as This, seq, left, tell, number)
            };
            #[cfg(windows)]
            if seq > 0 && crate::live::THIN_SPLIT_CHECK.get() && self.parent.get().is_none() {
                self.check(seq, back);
            }
            #[cfg(windows)]
            if left >= SPLIT_MIN && crate::live::THIN_SPLIT.get() && self.kind == 0 {
                self.split(seq, left);
            }
            let began = std::time::Instant::now();
            if self.began.load(Relaxed) == 0 {
                self.began.store(micros_now(), Relaxed);
            }
            let waited = WAITED.get();
            let (calls, closed, work) = translate(back, &chunk, || self.abandoned.load(Acquire));
            if let Some(number) = number {
                older::translated(number);
            }
            if tell != 0 {
                self.told(tell);
            }
            self.work.fetch_add(work, Relaxed);
            self.waited.fetch_add(WAITED.get().saturating_sub(waited), Relaxed);
            let us = began.elapsed().as_micros() as u64;
            STATS[0].fetch_add(calls, Relaxed);
            STATS[1].fetch_add(us, Relaxed);
            self.busy.fetch_add(us, Relaxed);
            self.calls.fetch_add(calls, Relaxed);
            let mut inner = held(&self.inner);
            inner.kept.push(chunk);
            if closed {
                self.whole(inner);
            }
        }
    }

    /// Translated to its end, with its later parts joined to it: a later
    /// part tells the one before it ([`Recording::segment_done`]); the
    /// recording is done.
    fn whole(&self, mut inner: std::sync::MutexGuard<'_, Inner>) {
        if let Some(parent) = self.parent.get().and_then(Weak::upgrade) {
            inner.closed = true;
            let kept = std::mem::take(&mut inner.kept);
            self.done.store(true, Release);
            self.moved.notify_all();
            drop(inner);
            give_back(kept);
            self.finished();
            parent.segment_done();
            return;
        }
        self.complete(inner);
    }

    /// The first part of a recording (itself if it is not a later one).
    fn root(self: &Arc<Self>) -> Option<Arc<Recording>> {
        let mut at = self.clone();
        while let Some(parent) = at.parent.get() {
            at = parent.upgrade()?;
        }
        Some(at)
    }

    /// Its later parts, in order.
    fn later_parts(&self) -> Vec<Arc<Recording>> {
        let mut out: Vec<Arc<Recording>> = Vec::new();
        let mut next = held(&self.inner).child.clone();
        while let Some(c) = next {
            next = held(&c.inner).child.clone();
            out.push(c);
        }
        out
    }

    /// Translated to its end (all parts of a split one, joined).
    fn complete(&self, mut inner: std::sync::MutexGuard<'_, Inner>) {
        {
            {
                inner.closed = true;
                let kept = std::mem::take(&mut inner.kept);
                let callbacks = std::mem::take(&mut inner.on_done);
                self.done.store(true, Release);
                self.moved.notify_all();
                drop(inner);
                // (Split: every part is translated now, `Recording::told`.)
                let tell = self.tell.swap(0, AcqRel);
                if tell != 0 {
                    order_finished(tell);
                }
                for cb in callbacks {
                    cb();
                }
                give_back(kept);
                STATS[2].fetch_add(1, Relaxed);
                self.finished();
                let at = self.submitted_at.load(Relaxed);
                if at != 0 {
                    let late = micros_now().saturating_sub(at);
                    LATE[0].fetch_add(1, Relaxed);
                    LATE[1].fetch_add(late, Relaxed);
                    LATE[2].fetch_max(late, Relaxed);
                }
                crate::queue::line_moved();
            }
        }
    }
}

impl Drop for Recording {
    fn drop(&mut self) {
        let inner = self.inner.get_mut().unwrap_or_else(|e| e.into_inner());
        // (Closed and never translated: nothing waits for it any longer.)
        for (_, tell) in inner.marks.drain(..) {
            if tell != 0 {
                order_finished(tell);
            }
        }
        for number in inner.numbers.drain(..).flatten() {
            older::translated(number);
        }
        let tell = std::mem::take(self.tell.get_mut());
        if tell != 0 {
            order_finished(tell);
        }
        give_back(inner.chunks.drain(..).chain(std::mem::take(&mut inner.kept)).collect());
        if inner.back != 0 {
            if !inner.closed {
                // Left in the middle.
                STATS[3].fetch_add(1, Relaxed);
                super::close(inner.back as This);
            }
            const BACKS_MOST: usize = 256;
            let keep = {
                let mut backs = held(&BACKS);
                if backs.len() < BACKS_MOST {
                    backs.push(inner.back);
                    true
                } else {
                    false
                }
            };
            if !keep {
                // SAFETY: `back_list` created this with `Box::into_raw(boxed_lazy(..))`.
                unsafe { drop(Box::from_raw(inner.back as *mut List)) };
            }
        }
    }
}

fn give_back(streams: Vec<Vec<u64>>) {
    let mut words = held(&WORDS);
    for mut s in streams {
        if words.len() < 1024 && s.capacity() <= 16 * CHUNK {
            s.clear();
            words.push(s);
        }
    }
}

/// A list of ours, closed (no host command allocator until its first `reset`).
fn back_list(kind: u32) -> This {
    if let Some(back) = held(&BACKS).pop() {
        // SAFETY: a list of ours nobody uses.
        unsafe { (*(back as *mut List)).kind = kind };
        return back as This;
    }
    Box::into_raw(super::boxed_lazy(kind)).cast_const().cast()
}

fn start() {
    let threads = std::env::var("VICTORY_THIN_THREADS").ok().and_then(|v| v.trim().parse().ok()).unwrap_or(8usize).clamp(1, 32);
    for i in 0..threads {
        let worker = move || {
            crate::cores::translates();
            crate::queue::no_drain_here();
            TRANSLATOR.set(true);
            LANE.set(i + 1);
            loop {
                let recording = {
                    let mut ready = held(&READY);
                    loop {
                        // Submitted ones first ([`URGENT`], under the same lock).
                        if let Some(r) = held(&URGENT).pop_front() {
                            URGENT_LEN.fetch_sub(1, Relaxed);
                            break r;
                        }
                        match ready.pop_front() {
                            Some(r) => break r,
                            None => {
                                let (r, waited) = WORK.wait_timeout(ready, IDLE).unwrap_or_else(|e| e.into_inner());
                                ready = r;
                                // Nothing to do for a while: the copies this
                                // thread holds (`crate::shadow::let_go_held`)
                                // must not keep windows from going.
                                if waited.timed_out() {
                                    drop(ready);
                                    crate::shadow::let_go_held();
                                    crate::host::flush_retired_local();
                                    ready = held(&READY);
                                }
                            }
                        }
                    }
                };
                recording.picked();
                if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| recording.run())).is_err() {
                    crate::host::fail(format_args!("a thread that translates lists panicked"));
                }
                crate::host::flush_retired_local();
            }
        };
        if let Err(e) = std::thread::Builder::new().name(format!("victory-list-{i}")).spawn(worker) {
            tracing::warn!(error = %e, "a thread less to translate lists");
        }
    }
    tracing::info!(threads, "list calls are written down and translated by threads of ours (VICTORY_THIN=1)");
    tracing::info!(
        on = order_on(),
        mode = order_mode(),
        "a list is not translated before a culling list the title closed before it began it (VICTORY_THIN_ORDER=0: as their words come; 1: this, and the same of a list of the meshlet arguments program; 2: that program's calls wait for the lists before them too; 3 or all: before any list closed before it began; F1 > Pipelines changes it)"
    );
}

/// The recordings of submitted lists, in order (one that was not begun is left
/// out).
pub(crate) fn submitted(lists: &[This]) -> Arc<[Arc<Recording>]> {
    lists
        .iter()
        .filter(|l| !l.is_null())
        .filter_map(|&l| {
            // SAFETY: the title passes its lists, which nobody records into now.
            let front = unsafe { &mut (*l.cast_mut().cast::<List>()).thin };
            if let Some(r) = &front.recording
                && !r.done()
            {
                r.submitted_at.store(micros_now(), Relaxed);
                for later in r.later_parts() {
                    later.submitted_at.store(micros_now(), Relaxed);
                }
            }
            front.close();
            front.submitted = true;
            let recording = front.recording.clone();
            if let Some(r) = &recording
                && !r.done()
            {
                hurry(r);
                for later in r.later_parts() {
                    hurry(&later);
                }
            }
            recording
        })
        .collect()
}

/// For the frame-rate line.
pub(crate) fn line(frames: f64) {
    if !wanted() || !on() {
        return;
    }
    let s: Vec<f64> = STATS.iter().map(|s| s.swap(0, Relaxed) as f64 / frames).collect();
    let late = [LATE[0].swap(0, Relaxed), LATE[1].swap(0, Relaxed), LATE[2].swap(0, Relaxed)];
    let queued = [QUEUED[0].swap(0, Relaxed), QUEUED[1].swap(0, Relaxed), QUEUED[2].swap(0, Relaxed)];
    let longest = std::mem::take(&mut *held(&LONGEST));
    if order_on() {
        older::line(frames);
        let (waiting, pending) = {
            let order = held(&ORDER);
            (order.held.len(), order.pending.len())
        };
        tracing::info!(
            "lists held back for a culling list recorded before them (VICTORY_THIN_ORDER): {:.1} a frame; held back now {}, culling lists closed and not translated yet {}; mode {}; lists taken first because one of these or a culling call waited for them {:.1} a frame",
            ORDER_HELD.swap(0, Relaxed) as f64 / frames,
            waiting,
            pending,
            order_mode(),
            WENT_FIRST.swap(0, Relaxed) as f64 / frames
        );
    }
    tracing::info!(
        "list calls translated by threads of ours per frame (VICTORY_THIN): {:.0} in {:.1} ms (all threads), {:.1} lists, {:.1} pieces; left in the middle {:.2}; \
         submitted before translated: {:.1} lists, {:.1} ms late in all, the latest {:.1} ms, moved ahead (VICTORY_THIN_URGENT) {:.1}; \
         of them waiting for a thread {:.1} ms in all, the longest {:.1} ms; the longest list since the last line {:.1} ms translating ({} calls, {} of them draws and dispatches, {:.1} ms waiting for locks, a {} list; {:.1} ms from its first words translated to its end; {} pieces, at most {} queued behind its thread, {} pieces taken with {} or more behind, from piece {}), \
         {:.2} lists over {} ms a frame; per-draw work found done (VICTORY_DRAW_MEMO): {}; split check (VICTORY_THIN_SPLIT_CHECK): {}; split (VICTORY_THIN_SPLIT): {}; \
         on these threads (all of them, per frame): {}; {}; read backs given a buffer let go of before {} of {} since the start (VICTORY_READ_BACK_POOL), \
         copies of textures back asked for during a change of mapping, not waited for, {} (VICTORY_TEXBACK_NOWAIT); \
         since the start: textures' mapped bytes answered from what the thread kept {} of {} (VICTORY_MAPPED_CACHE), \
         lists' maps of table entries taken from those of lists gone {}, kept {} (VICTORY_MEMO_ROOMS); \
         big blocks taken from those kept {}, made {}, kept {}, given back {} (VICTORY_BIG_KEEP)",
        s[0],
        s[1] / 1000.0,
        s[2],
        CHUNKS.swap(0, Relaxed) as f64 / frames,
        s[3],
        late[0] as f64 / frames,
        late[1] as f64 / 1000.0 / frames,
        late[2] as f64 / 1000.0,
        HURRIED.swap(0, Relaxed) as f64 / frames,
        queued[1] as f64 / 1000.0 / frames,
        queued[2] as f64 / 1000.0,
        longest.busy as f64 / 1000.0,
        longest.calls,
        longest.work,
        longest.waited as f64 / 1000.0,
        match longest.kind {
            0 => "direct",
            2 => "compute",
            3 => "copy",
            _ => "other",
        },
        longest.span as f64 / 1000.0,
        longest.pieces,
        longest.backlog,
        longest.deep,
        DEEP,
        if longest.deep_from == u64::MAX { String::from("none") } else { longest.deep_from.to_string() },
        LONG_LISTS.swap(0, Relaxed) as f64 / frames,
        LONG_LIST_US / 1000,
        crate::draw::memo_line(frames),
        crate::draw::checkpoint::line(frames),
        {
            let v = SPLITS.each_ref().map(|c| c.swap(0, Relaxed));
            if !crate::live::THIN_SPLIT.get() && v[0] == 0 {
                String::from("off")
            } else {
                format!(
                    "{:.2} splits, {:.1} pieces to later parts' threads, later parts begun wrong {}, not split for want of a checkpoint {:.2}, at most {} parts of one list (of {})",
                    v[0] as f64 / frames,
                    v[1] as f64 / frames,
                    v[2],
                    v[3] as f64 / frames,
                    v[4],
                    split_parts()
                )
            }
        },
        costs_line(frames),
        crate::shadow::held_line(frames),
        crate::host::READ_BACK_COUNTS[0].load(Relaxed),
        crate::host::READ_BACK_COUNTS[0].load(Relaxed) + crate::host::READ_BACK_COUNTS[1].load(Relaxed),
        crate::texback::AMID_CHANGE.load(Relaxed),
        crate::texture::MAPPED_CACHE[0].load(Relaxed),
        crate::texture::MAPPED_CACHE[0].load(Relaxed) + crate::texture::MAPPED_CACHE[1].load(Relaxed),
        crate::draw::ROOM_COUNTS[0].load(Relaxed),
        crate::draw::ROOM_COUNTS[1].load(Relaxed),
        crate::bigalloc::KEPT_COUNTS[0].load(Relaxed),
        crate::bigalloc::KEPT_COUNTS[1].load(Relaxed),
        crate::bigalloc::KEPT_COUNTS[2].load(Relaxed),
        crate::bigalloc::KEPT_COUNTS[3].load(Relaxed)
    );
}

#[inline]
fn front<'a>(this: This) -> &'a mut Front {
    // SAFETY: the title passes one of our lists; a list is recorded by one
    // thread at a time.
    unsafe { &mut (*this.cast_mut().cast::<List>()).thin }
}

/// Lets a host API record at the current position of the title's open list.
/// The caller is the sole writer of this list until its API call returns.
/// Only preceding chunks of this recording have to finish translation.
pub(crate) fn for_external(this: This) -> Option<This> {
    if this.is_null() {
        return None;
    }
    if super::host_list(this).is_some() {
        return Some(this);
    }
    let front = front(this);
    if front.closed {
        return None;
    }
    front.hand_over();
    let mut recording = front.recording.clone()?;
    // Follow any split chain until we own the tail part with no active
    // translator (`!scheduled && child.is_none()`).
    loop {
        let mut inner = held(&recording.inner);
        if let Some(child) = inner.child.clone() {
            drop(inner);
            recording = child;
            continue;
        }
        if inner.scheduled {
            inner.waiting_for_back = true;
            inner = recording
                .moved
                .wait_while(inner, |i| i.scheduled && i.child.is_none())
                .unwrap_or_else(|e| e.into_inner());
            inner.waiting_for_back = false;
            if let Some(child) = inner.child.clone() {
                drop(inner);
                recording = child;
                continue;
            }
        }
        return (inner.back != 0).then_some(inner.back as This);
    }
}

/// An argument as a word.
trait Word: Copy {
    fn word(self) -> u64;
    fn unword(w: u64) -> Self;
}
macro_rules! words {
    ($($t:ty),*) => { $(impl Word for $t {
        #[inline]
        fn word(self) -> u64 { self as u64 }
        #[inline]
        fn unword(w: u64) -> Self { w as $t }
    })* };
}
words!(u8, u32, i32, u64, This);
impl Word for f32 {
    #[inline]
    fn word(self) -> u64 {
        u64::from(self.to_bits())
    }
    #[inline]
    fn unword(w: u64) -> Self {
        f32::from_bits(w as u32)
    }
}

/// The methods whose arguments are all plain values: the one the title calls,
/// and the call made of it later.
macro_rules! plain {
    ($($op:ident $name:ident = $was:path, ($($a:ident: $t:ty),*);)*) => {
        #[allow(clippy::upper_case_acronyms, non_camel_case_types)]
        #[repr(u64)]
        enum Plain { $($op),* , END }
        $(extern "system" fn $name(this: This $(, $a: $t)*) {
            front(this).put(Plain::$op as u64, &[$(Word::word($a)),*]);
        })*
        /// Whether `op` was one of them; done on `list`.
        #[inline]
        fn run_plain(op: u64, list: This, w: &[u64]) -> bool {
            match op {
                $(n if n == Plain::$op as u64 => {
                    let mut words = w.iter();
                    $(let $a: $t = Word::unword(words.next().copied().unwrap_or(0));)*
                    let _ = words;
                    $was(list $(, $a)*);
                })*
                _ => return false,
            }
            true
        }
    };
}

plain! {
    TOPOLOGY topology = state::topology, (v: u32);
    STENCIL_REF stencil_ref = state::stencil_ref, (v: u32);
    DEPTH_BOUNDS depth_bounds = state::depth_bounds, (min: f32, max: f32);
    COMPUTE_TABLE compute_table = state::compute_table, (slot: u32, handle: u64);
    GRAPHICS_TABLE graphics_table = state::graphics_table, (slot: u32, handle: u64);
    COMPUTE_CONSTANT compute_constant = state::compute_constant, (slot: u32, value: u32, offset: u32);
    GRAPHICS_CONSTANT graphics_constant = state::graphics_constant, (slot: u32, value: u32, offset: u32);
    COMPUTE_VIEW compute_view = state::compute_view, (slot: u32, address: u64);
    GRAPHICS_VIEW graphics_view = state::graphics_view, (slot: u32, address: u64);
    SET_PIPELINE set_pipeline = super::set_pipeline, (pipeline: This);
    DRAW draw = state::draw, (vertices: u32, instances: u32, first: u32, first_instance: u32);
    DRAW_INDEXED draw_indexed = state::draw_indexed, (indices: u32, instances: u32, first: u32, base: i32, first_instance: u32);
    DISPATCH dispatch = state::dispatch, (x: u32, y: u32, z: u32);
    DISPATCH_X dispatch_x = super::dispatch_x, (x: u32, y: u32, z: u32, flags: u32);
    DISPATCH_MESH dispatch_mesh = state::dispatch_mesh, (x: u32, y: u32, z: u32);
    DISPATCH_MESH_X dispatch_mesh_x = state::dispatch_mesh_x, (x: u32, flags: u64, indirect: u64, payload: u64);
    COPY_BUFFER copy_buffer_region = super::copy_buffer_region, (dst: This, dst_offset: u64, src: This, src_offset: u64, len: u64);
    COPY_RESOURCE copy_resource = super::copy_resource, (dst: This, src: This);
    COPY_RESOURCE_X copy_resource_x = super::copy_resource_x, (dst: This, src: This, flags: u32);
    COPY_MEMORY copy_memory = super::copy_memory, (dst: u64, src: u64, len: u64, flags: u32);
    RESOLVE resolve = super::resolve, (dst: This, dst_sub: u32, src: This, src_sub: u32, format: u32);
    RESOLVE_QUERIES resolve_queries = super::resolve_queries, (heap: This, kind: u32, first: u32, count: u32, buffer: This, offset: u64);
    EXECUTE_INDIRECT execute_indirect = super::execute_indirect, (signature: This, max: u32, arguments: This, offset: u64, count: This, count_offset: u64);
    WRITE32 write32 = super::write32, (address: u64, value: u32, flush: u32, flags: u32);
    WRITE64 write64 = super::write64, (address: u64, value: u64, flush: u32, flags: u32);
    WAIT_VALUE wait_value = super::wait_value, (address: u64, comparison: u32, reference: u32, mask: u32, flags: u32);
    WAIT_VALUE64 wait_value64 = super::wait_value64, (address: u64, comparison: u32, reference: u64);
    SYNC sync = super::sync, (flags: u32, control: u32, address: u64, size: u64);
    SAMPLE_MASK sample_mask = super::sample_mask_x, (mask: u64);
}

const fn after(n: u64) -> u64 {
    Plain::END as u64 + n
}
const RESET: u64 = after(0);
const CLOSE: u64 = after(1);
const UPLOAD: u64 = after(2);
const BARRIER: u64 = after(3);
const BARRIER_GROUPS: u64 = after(4);
const VIEWPORTS: u64 = after(5);
const SCISSORS: u64 = after(6);
const BLEND_FACTOR: u64 = after(7);
const HEAPS: u64 = after(8);
const COMPUTE_CONSTANTS: u64 = after(9);
const GRAPHICS_CONSTANTS: u64 = after(10);
const INDEX_BUFFER: u64 = after(11);
const VERTEX_BUFFERS: u64 = after(12);
const TARGETS: u64 = after(13);
const CLEAR_RTV: u64 = after(14);
const CLEAR_DSV: u64 = after(15);
const COPY_TEXTURE: u64 = after(16);
const OLDER: u64 = after(17);

/// The bytes of `count` things at `items` (none if null).
fn bytes_of<'a, T>(items: *const T, count: usize) -> &'a [u8] {
    if items.is_null() || count == 0 {
        return &[];
    }
    // SAFETY: the title passes `count` items.
    unsafe { std::slice::from_raw_parts(items.cast(), count * size_of::<T>()) }
}

/// Where the things are in a stream (null for none).
fn at<T>(w: &[u64], from: usize, count: usize) -> *const T {
    if count == 0 || from >= w.len() { std::ptr::null() } else { w[from..].as_ptr().cast() }
}

/// [`at`] where an empty array is not null.
fn at_or<T>(w: &[u64], from: usize) -> *const T {
    // SAFETY: at most one past the end.
    unsafe { w.as_ptr().add(from.min(w.len())).cast() }
}

/// A view's record as it is now (zeros for no view), so that its slot may be
/// written again: the copy stands for the handle.
fn record(handle: u64) -> [u64; RECORD] {
    let mut words = [0u64; RECORD];
    if handle != 0 {
        // SAFETY: a descriptor slot the title passes (they are larger).
        unsafe {
            std::ptr::copy_nonoverlapping(handle as *const u8, words.as_mut_ptr().cast(), size_of::<RtvRecord>())
        };
    }
    words
}
const RECORD: usize = size_of::<RtvRecord>().div_ceil(8);

/// The entries the order looks at ([`order_on`]).
extern "system" fn set_pipeline_noted(this: This, pipeline: This) {
    front(this).culling = of_culling(pipeline);
    set_pipeline(this, pipeline);
}
extern "system" fn dispatch_noted(this: This, x: u32, y: u32, z: u32) {
    older::at_call(front(this));
    dispatch(this, x, y, z);
}
extern "system" fn dispatch_x_noted(this: This, x: u32, y: u32, z: u32, flags: u32) {
    older::at_call(front(this));
    dispatch_x(this, x, y, z, flags);
}
extern "system" fn execute_indirect_noted(
    this: This,
    signature: This,
    max: u32,
    arguments: This,
    offset: u64,
    count: This,
    count_offset: u64,
) {
    older::at_call(front(this));
    execute_indirect(this, signature, max, arguments, offset, count, count_offset);
}

extern "system" fn list_close(this: This) -> HRESULT {
    front(this).close();
    S_OK
}
extern "system" fn list_reset(this: This, allocator: This, pipeline: This) -> HRESULT {
    if allocator.is_null() {
        return E_INVALIDARG;
    }
    // SAFETY: the title passes one of our lists.
    let kind = unsafe { (*this.cast::<List>()).kind };
    front(this).begin(kind, pipeline);
    S_OK
}
extern "system" fn list_reset_x(this: This, allocator: This, pipeline: This, _flags: u32) -> HRESULT {
    list_reset(this, allocator, pipeline)
}
/// As [`super::allocate_upload`]: 32-bit size and alignment.
extern "system" fn allocate_upload(this: This, size: u32, alignment: u32) -> *mut u8 {
    let align = (alignment as usize).max(16);
    let Some(len) = (size as usize).checked_add(align) else {
        return std::ptr::null_mut();
    };
    if this.is_null() || !align.is_power_of_two() {
        return std::ptr::null_mut();
    }
    let front = front(this);
    if front.closed || front.recording.is_none() {
        return std::ptr::null_mut();
    }
    let Some(mut block) = Upload::new(len) else {
        return std::ptr::null_mut();
    };
    let start = block.start();
    // SAFETY: the offset is below `align`, so `size` bytes fit after it.
    let place = unsafe { start.add(start.align_offset(align)) };
    front.put(UPLOAD, &[Box::into_raw(Box::new(block)) as u64]);
    place
}
extern "system" fn barrier(this: This, count: u32, barriers: *const Barrier) -> u32 {
    if !barriers.is_null() {
        front(this).put_with(BARRIER, &[u64::from(count)], &[bytes_of(barriers, count as usize)]);
    }
    0
}
/// `(count, carried)`, and with `VICTORY_PRECISE_BARRIERS=1` the groups and
/// their barriers ([`super::groups::blobs`]); without them the translator
/// drains.
extern "system" fn barrier_groups(this: This, count: u32, groups: *const u8) {
    // SAFETY: the title passes `count` groups, or null.
    let blobs = if super::groups::on() { unsafe { super::groups::blobs(count, groups.cast()) } } else { None };
    match blobs {
        Some(blobs) => front(this).put_with(BARRIER_GROUPS, &[u64::from(count), 1], &blobs),
        None => front(this).put(BARRIER_GROUPS, &[u64::from(count), 0]),
    }
}
extern "system" fn viewports(this: This, count: u32, items: *const D3D12_VIEWPORT) {
    let count = if items.is_null() { 0 } else { count };
    front(this).put_with(VIEWPORTS, &[u64::from(count)], &[bytes_of(items, count as usize)]);
}
extern "system" fn scissors(this: This, count: u32, items: *const RECT) {
    let count = if items.is_null() { 0 } else { count };
    front(this).put_with(SCISSORS, &[u64::from(count)], &[bytes_of(items, count as usize)]);
}
extern "system" fn blend_factor(this: This, factor: *const [f32; 4]) {
    let given = !factor.is_null();
    front(this).put_with(BLEND_FACTOR, &[u64::from(given)], &[bytes_of(factor, usize::from(given))]);
}
extern "system" fn heaps(this: This, count: u32, items: *const This) {
    let count = if items.is_null() { 0 } else { count };
    front(this).put_with(HEAPS, &[u64::from(count)], &[bytes_of(items, count as usize)]);
}
fn constants(this: This, op: u64, slot: u32, count: u32, values: *const u32, offset: u32) {
    let count = if values.is_null() { 0 } else { count };
    front(this).put_with(
        op,
        &[u64::from(slot) | u64::from(offset) << 32, u64::from(count)],
        &[bytes_of(values, count as usize)],
    );
}
extern "system" fn compute_constants(this: This, slot: u32, count: u32, values: *const u32, offset: u32) {
    constants(this, COMPUTE_CONSTANTS, slot, count, values, offset);
}
extern "system" fn graphics_constants(this: This, slot: u32, count: u32, values: *const u32, offset: u32) {
    constants(this, GRAPHICS_CONSTANTS, slot, count, values, offset);
}
extern "system" fn index_buffer(this: This, view: *const IndexView) {
    let given = !view.is_null();
    front(this).put_with(INDEX_BUFFER, &[u64::from(given)], &[bytes_of(view, usize::from(given))]);
}
extern "system" fn vertex_buffers(this: This, start: u32, count: u32, views: *const VertexView) {
    let given = !views.is_null();
    front(this).put_with(
        VERTEX_BUFFERS,
        &[u64::from(start) | u64::from(count) << 32, u64::from(given)],
        &[bytes_of(views, count as usize)],
    );
}
extern "system" fn targets(this: This, count: u32, handles: *const u64, one_range: i32, depth: *const u64) {
    let count = if handles.is_null() { 0 } else { (count as usize).min(8) };
    // SAFETY: the title passes a handle or null.
    let depth = unsafe { depth.as_ref() }.copied().unwrap_or(0);
    let mut records = [0u64; RECORD * 9];
    let mut present = 0u64;
    for i in 0..count {
        // SAFETY: the title passes `count` handles, or the first of a range
        // of views of 128 bytes.
        let handle = unsafe { if one_range != 0 { *handles + 128 * i as u64 } else { *handles.add(i) } };
        present |= u64::from(handle != 0) << i;
        records[i * RECORD..(i + 1) * RECORD].copy_from_slice(&record(handle));
    }
    records[count * RECORD..(count + 1) * RECORD].copy_from_slice(&record(depth));
    let records = &records[..(count + 1) * RECORD];
    front(this).put_with(
        TARGETS,
        &[count as u64, present, u64::from(depth != 0)],
        &[bytes_of(records.as_ptr(), records.len())],
    );
}
extern "system" fn clear_rtv(this: This, handle: u64, color: *const [f32; 4], count: u32, rects: *const Rect) {
    if handle == 0 || color.is_null() {
        return;
    }
    let count = if rects.is_null() { 0 } else { count };
    let view = record(handle);
    front(this).put_with(
        CLEAR_RTV,
        &[u64::from(count)],
        &[bytes_of(view.as_ptr(), RECORD), bytes_of(color, 1), bytes_of(rects, count as usize)],
    );
}
extern "system" fn clear_dsv(
    this: This,
    handle: u64,
    flags: u32,
    depth: f32,
    stencil: u8,
    count: u32,
    rects: *const Rect,
) {
    if handle == 0 {
        return;
    }
    let count = if rects.is_null() { 0 } else { count };
    let view = record(handle);
    front(this).put_with(
        CLEAR_DSV,
        &[u64::from(count), u64::from(flags) | u64::from(stencil) << 32, Word::word(depth)],
        &[bytes_of(view.as_ptr(), RECORD), bytes_of(rects, count as usize)],
    );
}
extern "system" fn copy_texture_region(
    this: This,
    dst: *const CopyLocation,
    x: u32,
    y: u32,
    z: u32,
    src: *const CopyLocation,
    source_box: *const [u32; 6],
) {
    if dst.is_null() || src.is_null() {
        return;
    }
    let boxed = !source_box.is_null();
    front(this).put_with(
        COPY_TEXTURE,
        &[u64::from(x) | u64::from(y) << 32, u64::from(z) | u64::from(boxed) << 32],
        &[bytes_of(dst, 1), bytes_of(src, 1), bytes_of(source_box, usize::from(boxed))],
    );
}
#[allow(clippy::too_many_arguments)] // the method's own arguments
extern "system" fn copy_texture_region_x(
    this: This,
    dst: *const CopyLocation,
    x: u32,
    y: u32,
    z: u32,
    src: *const CopyLocation,
    source_box: *const [u32; 6],
    _flags: u32,
) {
    copy_texture_region(this, dst, x, y, z, src, source_box);
}

/// Makes the calls of a stream on `list`: how many, whether the last one
/// closed it, and how many of them drew or dispatched. Once `left` says so only what must not be lost is done.
fn translate(list: This, stream: &[u64], left: impl Fn() -> bool) -> (u64, bool, u64) {
    let (mut i, mut calls, mut closed, mut work) = (0, 0, false, 0);
    let mut skip = left();
    #[cfg(windows)]
    let mut state_hold = super::StateHold::acquire(list);
    while i < stream.len() {
        let (op, len) = (stream[i] & 0xffff, (stream[i] >> 16) as usize);
        let w = &stream[i + 1..i + 1 + len];
        i += 1 + len;
        calls += 1;
        if calls % 64 == 0 {
            skip = left();
        }
        if op == UPLOAD {
            // SAFETY: made by `allocate_upload`, named once.
            let block = *unsafe { Box::from_raw(w[0] as *mut Upload) };
            // SAFETY: a list of ours.
            let uploads = unsafe { &(*list.cast::<List>()).uploads };
            held(uploads).push(block);
            continue;
        }
        if skip && op != CLOSE && op != RESET {
            continue;
        }
        if op == OLDER {
            older::at_translation(w[0]);
            continue;
        }
        work += u64::from(WORK_OPS.contains(&op));
        if run_plain(op, list, w) {
            continue;
        }
        let n = w.first().map_or(0, |&n| n as usize);
        match op {
            RESET => {
                #[cfg(windows)]
                drop(state_hold.take());
                // (Only whether there is an allocator is looked at.)
                let allocator: This = std::ptr::NonNull::<u64>::dangling().as_ptr().cast_const().cast();
                super::reset(list, allocator, w[0] as This);
                #[cfg(windows)]
                {
                    state_hold = super::StateHold::acquire(list);
                }
            }
            CLOSE => {
                #[cfg(windows)]
                drop(state_hold.take());
                super::close(list);
                closed = true;
            }
            BARRIER => {
                super::barrier(list, n as u32, at_or(w, 1));
            }
            BARRIER_GROUPS => {
                let carried = w.get(1) == Some(&1);
                let groups = if carried { super::groups::rebuild(n as u32, &w[2..]) } else { None };
                let at = groups.as_ref().map_or(std::ptr::null(), |g| g.as_ptr().cast());
                super::barrier_groups(list, n as u32, at);
            }
            VIEWPORTS => state::viewports(list, n as u32, at(w, 1, n)),
            SCISSORS => state::scissors(list, n as u32, at(w, 1, n)),
            BLEND_FACTOR => state::blend_factor(list, at(w, 1, n)),
            HEAPS => state::heaps(list, n as u32, at(w, 1, n)),
            COMPUTE_CONSTANTS => {
                state::compute_constants(list, w[0] as u32, w[1] as u32, at(w, 2, w[1] as usize), (w[0] >> 32) as u32)
            }
            GRAPHICS_CONSTANTS => {
                state::graphics_constants(list, w[0] as u32, w[1] as u32, at(w, 2, w[1] as usize), (w[0] >> 32) as u32)
            }
            INDEX_BUFFER => state::index_buffer(list, at(w, 1, n)),
            VERTEX_BUFFERS => {
                let views = if w[1] != 0 { at_or(w, 2) } else { std::ptr::null() };
                state::vertex_buffers(list, w[0] as u32, (w[0] >> 32) as u32, views);
            }
            TARGETS => {
                let mut handles = [0u64; 8];
                let place = |k: usize| w[3 + k * RECORD..].as_ptr() as u64;
                for (k, h) in handles.iter_mut().enumerate().take(n) {
                    if w[1] >> k & 1 != 0 {
                        *h = place(k);
                    }
                }
                let depth = if w[2] != 0 { place(n) } else { 0 };
                state::targets(list, n as u32, handles.as_ptr(), 0, &depth);
            }
            CLEAR_RTV => {
                super::clear_rtv(
                    list,
                    w[1..].as_ptr() as u64,
                    at_or(w, 1 + RECORD),
                    n as u32,
                    at(w, 1 + RECORD + 2, n),
                );
            }
            CLEAR_DSV => {
                super::clear_dsv(
                    list,
                    w[3..].as_ptr() as u64,
                    w[1] as u32,
                    Word::unword(w[2]),
                    (w[1] >> 32) as u8,
                    n as u32,
                    at(w, 3 + RECORD, n),
                );
            }
            COPY_TEXTURE => {
                let step = size_of::<CopyLocation>().div_ceil(8);
                let boxed = (w[1] >> 32) as usize;
                super::copy_texture_region(
                    list,
                    at_or(w, 2),
                    w[0] as u32,
                    (w[0] >> 32) as u32,
                    w[1] as u32,
                    at_or(w, 2 + step),
                    at(w, 2 + 2 * step, boxed),
                );
            }
            _ => {}
        }
    }
    (calls, closed, work)
}

/// The calls that draw or dispatch ([`translate`]'s count of them).
const WORK_OPS: [u64; 7] = [
    Plain::DRAW as u64,
    Plain::DRAW_INDEXED as u64,
    Plain::DISPATCH as u64,
    Plain::DISPATCH_X as u64,
    Plain::DISPATCH_MESH as u64,
    Plain::DISPATCH_MESH_X as u64,
    Plain::EXECUTE_INDIRECT as u64,
];

/// The table of a list whose calls are written down: that of the others with
/// the methods that record replaced (slots as in [`super::METHODS`]).
pub(super) const fn table(newer: bool) -> [*const (); 160] {
    let mut f = super::list_table(newer);
    let mut i = 0;
    while i < MINE.len() {
        let (slot, method) = MINE[i];
        f[if newer { newer_slot(slot) } else { slot }] = method;
        i += 1;
    }
    if newer {
        // (`OMSetSampleMaskX`: in order with the draws it is for.)
        f[142] = sample_mask as *const ();
        f[146] = barrier_groups as *const ();
        f[148] = allocate_upload as *const ();
    }
    f
}

const MINE: [(usize, *const ()); 50] = [
    (9, list_close as *const ()),
    (10, list_reset as *const ()),
    (12, draw as *const ()),
    (13, draw_indexed as *const ()),
    (14, dispatch_noted as *const ()),
    (15, copy_buffer_region as *const ()),
    (16, copy_texture_region as *const ()),
    (17, copy_resource as *const ()),
    (19, resolve as *const ()),
    (20, topology as *const ()),
    (21, viewports as *const ()),
    (22, scissors as *const ()),
    (23, blend_factor as *const ()),
    (24, stencil_ref as *const ()),
    (25, set_pipeline_noted as *const ()),
    (26, barrier as *const ()),
    (30, resolve_queries as *const ()),
    (32, heaps as *const ()),
    (35, compute_table as *const ()),
    (36, graphics_table as *const ()),
    (37, compute_constant as *const ()),
    (38, graphics_constant as *const ()),
    (39, compute_constants as *const ()),
    (40, graphics_constants as *const ()),
    (41, compute_view as *const ()),
    (42, graphics_view as *const ()),
    (43, compute_view as *const ()),
    (44, graphics_view as *const ()),
    (45, compute_view as *const ()),
    (46, graphics_view as *const ()),
    (47, index_buffer as *const ()),
    (48, vertex_buffers as *const ()),
    (50, targets as *const ()),
    (51, clear_dsv as *const ()),
    (52, clear_rtv as *const ()),
    (59, execute_indirect_noted as *const ()),
    (60, copy_memory as *const ()),
    (68, depth_bounds as *const ()),
    (69, write32 as *const ()),
    (70, write64 as *const ()),
    (71, wait_value as *const ()),
    (72, wait_value64 as *const ()),
    (78, dispatch_x_noted as *const ()),
    (83, copy_texture_region_x as *const ()),
    (84, copy_resource_x as *const ()),
    (98, dispatch_mesh_x as *const ()),
    (127, dispatch_mesh as *const ()),
    (129, sync as *const ()),
    (130, sync as *const ()),
    (137, list_reset_x as *const ()),
];

#[cfg(test)]
mod tests {
    use super::*;

    /// Every method of the tables that records is written down too: what is
    /// left in both tables alike records nothing.
    /// The order of [`order_on`]: what the title records side by side runs
    /// side by side; what it began after it closed something waits for it.
    #[test]
    fn a_list_waits_for_those_closed_before_it_began() {
        // c is closed before d begins; e begins while d is recorded.
        let mut order = Order::<char>::new();
        let c = order.stamp();
        let c_closed = order.closed(());
        let d = order.stamp();
        let e = order.stamp();
        let d_closed = order.closed(());
        let e_closed = order.closed(());
        assert!(order.may_run(c));
        assert!(!order.may_run(d) && !order.may_run(e));
        order.hold(e, 'e');
        order.hold(d, 'd');
        // The earliest first; d and e do not wait for each other.
        assert_eq!(order.finished(c_closed), ['d', 'e']);
        assert!(order.may_run(d) && order.may_run(e));
        // f begins after d is closed and before d is translated.
        let f = order.stamp();
        assert!(!order.may_run(f));
        order.hold(f, 'f');
        assert!(order.finished(e_closed).is_empty());
        assert_eq!(order.finished(d_closed), ['f']);
        assert!(order.pending.is_empty() && order.held.is_empty());
        // Whatever is left, the recording closed first of it may run: it
        // began before it was closed.
        let (g, g_closed) = (order.stamp(), order.closed(()));
        let (h, _) = (order.stamp(), order.closed(()));
        assert!(g < g_closed && order.may_run(g) && !order.may_run(h));
    }

    /// What goes first with a recording held back ([`go_first`]): the
    /// recordings closed before it began, and no later one.
    #[test]
    fn what_a_held_list_waits_for_is_named() {
        let mut order = Order::<char, char>::new();
        let _a = order.stamp();
        let a_closed = order.closed('a');
        let b = order.stamp();
        let b_closed = order.closed('b');
        let c = order.stamp();
        let _late = order.closed('l');
        assert!(order.before(b).eq(&['a']));
        assert!(order.before(c).eq(&['a', 'b']));
        order.hold(c, 'c');
        // Translated, a closed one is waited for no longer.
        assert!(order.finished(a_closed).is_empty());
        assert!(order.before(c).eq(&['b']));
        assert_eq!(order.finished(b_closed), ['c']);
        assert_eq!(order.before(c).count(), 0);
    }

    /// A recording gives way again once the pieces waited for are taken
    /// ([`Recording::awaited`]); one waited for to its end never does.
    #[test]
    fn a_recording_is_awaited_up_to_a_piece() {
        let r = Recording::new(0);
        assert!(!r.awaited(Some(3)) && !r.goes_first());
        r.wanted.store(5, Relaxed);
        assert!(r.goes_first() && r.awaited(Some(5)) && r.awaited(Some(2)));
        assert!(!r.awaited(Some(6)) && !r.goes_first());
        r.wanted.store(5, Relaxed);
        assert!(!r.awaited(None) && r.wanted.load(Relaxed) == 0);
        r.wanted.store(u64::MAX, Relaxed);
        assert!(r.awaited(Some(u64::MAX - 1)) && r.awaited(None) && r.goes_first());
    }

    #[test]
    fn every_recording_method_is_written_down() {
        const NOTHING: [usize; 16] = [0, 1, 2, 3, 4, 5, 6, 7, 8, 28, 29, 33, 34, 73, 99, 124];
        let mine: Vec<usize> = MINE.iter().map(|m| m.0).collect();
        for (slot, _) in METHODS.iter().chain(MORE_METHODS.iter()) {
            assert!(mine.contains(slot) != NOTHING.contains(slot), "slot {slot}");
        }
        for &slot in &mine {
            assert!(
                METHODS.iter().chain(MORE_METHODS.iter()).any(|m| m.0 == slot),
                "slot {slot} is written down and not there"
            );
        }
    }

    /// Arguments come out of a stream as they went in.
    #[test]
    fn a_stream_gives_back_what_was_written() {
        let mut f = Front::default();
        f.recording = Some(Arc::new(Recording::new(0)));
        f.put(Plain::DRAW_INDEXED as u64, &[3, 1, 0, Word::word(-7i32), 5]);
        let viewport = [1.0f32, 2.0, 3.0, 4.0, 0.0, 1.0];
        f.put_with(VIEWPORTS, &[1], &[bytes_of(viewport.as_ptr(), 6)]);
        f.put_with(COMPUTE_CONSTANTS, &[4 | 2 << 32, 3], &[bytes_of([7u32, 8, 9].as_ptr(), 3)]);
        let s = std::mem::take(&mut f.words);
        assert_eq!((s[0] & 0xffff, s[0] >> 16), (Plain::DRAW_INDEXED as u64, 5));
        assert_eq!(<i32 as Word>::unword(s[4]), -7);
        let w = &s[6..];
        assert_eq!((w[0] & 0xffff, w[0] >> 16, w[1]), (VIEWPORTS, 4, 1));
        // SAFETY: what was written just now.
        assert_eq!(unsafe { *at::<[f32; 6]>(&w[1..], 1, 1) }, viewport);
        let w = &w[5..];
        assert_eq!((w[0] & 0xffff, w[0] >> 16), (COMPUTE_CONSTANTS, 4));
        // SAFETY: as above.
        assert_eq!(unsafe { *at::<[u32; 3]>(&w[1..], 2, 3) }, [7, 8, 9]);
        assert!(at::<u32>(&w[1..], 2, 0).is_null());
    }

    /// What the words of a stream set, followed as a split part begins from,
    /// is what the same calls set directly.
    #[test]
    fn following_a_stream_gives_what_the_title_set() {
        use crate::draw::checkpoint::TitleShadow;
        let mut f = Front::default();
        f.recording = Some(Arc::new(Recording::new(0)));
        f.put(RESET, &[0x1000]);
        f.put(Plain::SET_PIPELINE as u64, &[0x2000]);
        f.put(Plain::GRAPHICS_TABLE as u64, &[2, 0xabc0]);
        f.put(Plain::COMPUTE_VIEW as u64, &[1, 0x5000]);
        f.put(Plain::GRAPHICS_CONSTANT as u64, &[0, 7, 3]);
        f.put_with(GRAPHICS_CONSTANTS, &[1 | 2 << 32, 3], &[bytes_of([4u32, 5, 6].as_ptr(), 3)]);
        f.put(Plain::TOPOLOGY as u64, &[4]);
        f.put(Plain::STENCIL_REF as u64, &[9]);
        let viewport = [1.0f32, 2.0, 3.0, 4.0, 0.0, 1.0];
        f.put_with(VIEWPORTS, &[1], &[bytes_of(viewport.as_ptr(), 6)]);
        f.put_with(VERTEX_BUFFERS, &[3 | 1 << 32, 0], &[]);
        let words = std::mem::take(&mut f.words);

        let mut followed = TitleShadow::default();
        follow_words(&words, &mut followed);

        let mut direct = TitleShadow::default();
        direct.reset(0x1000);
        direct.set_pipeline(0x2000);
        direct.set_table(false, 2, 0xabc0);
        direct.set_view(true, 1, 0x5000);
        direct.set_constants(false, 0, &[7], 3);
        direct.set_constants(false, 1, &[4, 5, 6], 2);
        direct.set_topology(4);
        direct.set_stencil_ref(9);
        // SAFETY: plain data of the same layout.
        direct.set_viewports(&[unsafe { std::mem::transmute::<[f32; 6], D3D12_VIEWPORT>(viewport) }]);
        direct.set_vertex_buffers(3, None, 1);
        assert_eq!(followed.digest(), direct.digest());

        // A call left out is told apart: the stream without its last two
        // (the viewports, 5 words, and the vertex buffers cleared, 3 words).
        let mut short = TitleShadow::default();
        follow_words(&words[..words.len() - 8], &mut short);
        assert_ne!(short.digest(), direct.digest());
    }

    /// Once a recording is split, what the title hands over goes to its last
    /// part, not to the part before it.
    #[test]
    fn hand_over_goes_to_the_last_part() {
        let first = Arc::new(Recording::new(0));
        let second = Arc::new(Recording::new(0));
        let third = Arc::new(Recording::new(0));
        held(&first.inner).child = Some(second.clone());
        held(&second.inner).child = Some(third.clone());
        // (Not scheduled: nothing goes among `READY`.)
        for r in [&first, &second, &third] {
            held(&r.inner).scheduled = true;
        }
        let mut f = Front::default();
        f.recording = Some(first.clone());
        f.put(Plain::TOPOLOGY as u64, &[4]);
        f.hand_over();
        assert!(held(&first.inner).chunks.is_empty());
        assert!(held(&second.inner).chunks.is_empty());
        assert_eq!(held(&third.inner).chunks.len(), 1);
        let later: Vec<_> = first.later_parts().iter().map(Arc::as_ptr).collect();
        assert_eq!(later, [Arc::as_ptr(&second), Arc::as_ptr(&third)]);
        f.recording = None;
    }

    /// A view's record is the one at the call, also if its slot is written
    /// again right after.
    #[test]
    fn a_target_is_the_one_at_the_call() {
        let mut slot = [0x5256_5476u64, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16];
        let kept = record(slot.as_ptr() as u64);
        slot[1] = 99;
        assert_eq!(slot[1], 99);
        assert_eq!(kept[1], 2);
        assert_eq!(record(0), [0; RECORD]);
    }

    /// R2 / M4: `Recording::on_done` invokes immediately if already done, or
    /// once translation completes; `claim_prep` succeeds at most once.
    #[test]
    fn recording_on_done_and_claim_prep() {
        let rec = Arc::new(Recording::new(0));
        assert!(rec.claim_prep());
        assert!(!rec.claim_prep(), "second claim on the same recording must fail");

        let fired = Arc::new(AtomicU64::new(0));
        let f1 = fired.clone();
        rec.on_done(move || {
            f1.fetch_add(1, Relaxed);
        });
        assert_eq!(fired.load(Relaxed), 0);

        // Simulate translation completion.
        let callbacks = {
            let mut inner = held(&rec.inner);
            inner.closed = true;
            rec.done.store(true, Release);
            std::mem::take(&mut inner.on_done)
        };
        for cb in callbacks {
            cb();
        }
        assert_eq!(fired.load(Relaxed), 1);

        // Registering after completion fires immediately on the caller thread.
        let f2 = fired.clone();
        rec.on_done(move || {
            f2.fetch_add(10, Relaxed);
        });
        assert_eq!(fired.load(Relaxed), 11);
    }
}
