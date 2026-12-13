//! Refresh batching, memory copy helpers, and pooled read-back buffers.

use super::*;

/// A table by a copy's address.
pub(crate) type ByCopy<T> = std::collections::HashMap<usize, T, std::hash::BuildHasherDefault<AddressHash>>;

/// A hash for addresses of ours: the bits that tell them apart, spread. The
/// tables it serves are asked 40,000 times a frame, and hold no one's keys
/// but our own.
#[derive(Default)]
pub(crate) struct AddressHash(u64);

impl std::hash::Hasher for AddressHash {
    fn finish(&self) -> u64 {
        self.0
    }
    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.write_usize(usize::from(b));
        }
    }
    fn write_usize(&mut self, n: usize) {
        let h = (self.0.rotate_left(5) ^ n as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15);
        self.0 = h ^ (h >> 32);
    }
    fn write_u64(&mut self, n: u64) {
        self.write_usize(n as usize);
    }
    fn write_u32(&mut self, n: u32) {
        self.write_usize(n as usize);
    }
}

/// Since the last frame-rate line, nanoseconds of the submitting thread's
/// preparing: the write-watch asking for a submission; the title's bytes put
/// in under flights' writes; the lists' steps, the refreshes among them; the
/// snapshots; what goes to copies in the card's memory; the lists sent; and
/// of the steps: the refreshes, and the copies and fills (those with the
/// refreshes a copy of title memory flushes). Of the asking, which ranges it
/// is of. Of the refreshes, those before ranges are given to shaders, one
/// copy at a time: nanoseconds, and how many. Ahead of all that: the wait for
/// the submission lock, the steps done on the card planned ([`card_steps`]),
/// the flights waited for, the heaps' records and what is swept; and, at the
/// end, the wait for the heaps' records.
///
/// Then what of the lists' steps the parts above leave unnamed (some 5 ms a
/// frame of 14-18 in runs of 2026-11-27): the planning of the refreshes in
/// front of the steps, before their threads are woken; the lists' preludes
/// made; the end of each list's steps (its textures brought up to date and
/// taken for its upload); the going through the steps itself, without the
/// steps timed on their own (the copies and fills, our own steps, those
/// before shader writes); those two kinds of steps, with what they flush;
/// and how many steps were gone through (a count).
#[cfg(feature = "diagnostics")]
pub(super) static SPLIT: [std::sync::atomic::AtomicU64; 22] = [const { std::sync::atomic::AtomicU64::new(0) }; 22];

/// Since the last frame-rate line: flushes of refreshes, their refreshes,
/// those known to copy nothing, and those done on several threads.
#[cfg(feature = "diagnostics")]
pub(super) static FLUSHES: [std::sync::atomic::AtomicU64; 4] = [const { std::sync::atomic::AtomicU64::new(0) }; 4];

/// Diagnostics, since the last frame-rate line: the shape of the flushes of
/// refreshes spread over the kept threads ([`refresh_each`]), which the
/// submitting thread waits for (the frame line's "refreshes", 11 ms a frame
/// in ~30 flushes in the runs of 2026-11-27, against some 22 ms of copying
/// on all threads): flushes; nanoseconds from each one's start to its end;
/// the refreshes' own nanoseconds, all threads; the longest refresh of each
/// flush, summed; from each flush's start to the start of its last refresh,
/// summed (after that the flush only waits for the refreshes under way);
/// refreshes.
///
/// A flush as long as its longest refresh waits for one copy; one as long as
/// the refreshes' sum over the threads is bound by their work; one longer
/// than both waits for something else (locks, the threads waking).
#[cfg(feature = "diagnostics")]
pub(super) static FLUSH_SHAPE: [std::sync::atomic::AtomicU64; 6] = [const { std::sync::atomic::AtomicU64::new(0) }; 6];

/// Release-mode `copy_mapped` sparse-fallback timing (`[ns, calls]`) and
/// `refresh_spans` straggler telemetry (`[wall_ns, max_span_ns, flushes]`).
static SPARSE_STATS: [std::sync::atomic::AtomicU64; 2] = [const { std::sync::atomic::AtomicU64::new(0) }; 2];
static REFRESH_SPAN_STATS: [std::sync::atomic::AtomicU64; 3] = [const { std::sync::atomic::AtomicU64::new(0) }; 3];
static SOFT_GUARD_US: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

pub(super) fn soft_guard_us_total() -> u64 {
    SOFT_GUARD_US.load(Ordering::Relaxed)
}

#[inline]
fn track_prep_timing() -> bool {
    victory_core::logging::stats_enabled()
        || crate::host::panel::log_hitches_on()
        || crate::overlay::hud_shown()
}

/// Converts batch-local worker sums (`summed0` for buffer copies, `summed1` for
/// texture refreshes) from a parallel refresh batch into proportional
/// wall-clock microseconds excluding pre-guarding overhead, and adds them once to
/// global `PREPARING[0]` / `PREPARING[2]` so both counters remain strictly
/// monotonic.
fn finish_parallel_prep_timing(summed0: u64, summed1: u64, took_us: u64, guard_us: u64) {
    let wall_work = took_us.saturating_sub(guard_us);
    let total_sum = summed0.saturating_add(summed1);
    let (copy_took, tex_took) = if total_sum == 0 {
        (wall_work, 0)
    } else {
        let tex_took = ((wall_work as u128 * summed1 as u128) / total_sum as u128) as u64;
        (wall_work.saturating_sub(tex_took), tex_took)
    };
    if copy_took > 0 {
        PREPARING[0].fetch_add(copy_took, Ordering::Relaxed);
    }
    if tex_took > 0 {
        PREPARING[2].fetch_add(tex_took, Ordering::Relaxed);
    }
}

pub(super) fn refresh_diag_stats() -> ([u64; 2], [u64; 3]) {
    (
        [SPARSE_STATS[0].swap(0, Ordering::Relaxed), SPARSE_STATS[1].swap(0, Ordering::Relaxed)],
        [
            REFRESH_SPAN_STATS[0].swap(0, Ordering::Relaxed),
            REFRESH_SPAN_STATS[1].swap(0, Ordering::Relaxed),
            REFRESH_SPAN_STATS[2].swap(0, Ordering::Relaxed),
        ],
    )
}

/// [`crate::shadow::wide_each`] for a flush of refreshes; in diagnostics
/// builds each refresh timed for [`FLUSH_SHAPE`].
pub(super) fn refresh_each(n: usize, work: impl Fn(usize) + Send + Sync + 'static) {
    #[cfg(feature = "diagnostics")]
    {
        use std::sync::atomic::AtomicU64;
        if n == 0 {
            return;
        }
        let began = std::time::Instant::now();
        // Own nanoseconds summed, the longest, the latest start (from `began`).
        let shape: std::sync::Arc<[AtomicU64; 3]> = std::sync::Arc::new([const { AtomicU64::new(0) }; 3]);
        let seen = shape.clone();
        crate::shadow::wide_each(n, move |i| {
            let start = std::time::Instant::now();
            work(i);
            let own = start.elapsed().as_nanos() as u64;
            let lag = (start - began).as_nanos() as u64;
            seen[0].fetch_add(own, Ordering::Relaxed);
            if own > seen[1].load(Ordering::Relaxed) {
                seen[1].fetch_max(own, Ordering::Relaxed);
            }
            if lag > seen[2].load(Ordering::Relaxed) {
                seen[2].fetch_max(lag, Ordering::Relaxed);
            }
        });
        let wall = began.elapsed().as_nanos() as u64;
        let add = |i: usize, v: u64| FLUSH_SHAPE[i].fetch_add(v, Ordering::Relaxed);
        add(0, 1);
        add(1, wall);
        add(2, shape[0].load(Ordering::Relaxed));
        add(3, shape[1].load(Ordering::Relaxed));
        add(4, shape[2].load(Ordering::Relaxed));
        add(5, n as u64);
    }
    #[cfg(not(feature = "diagnostics"))]
    crate::shadow::wide_each(n, work);
}

/// Asynchronous [`refresh_each`]: spawns guided worker jobs onto `victory-wide-*`
/// so the submitting thread can overlap work (e.g. soft-page alias guarding)
/// before joining via [`crate::shadow::Spawned::wait`].
pub(super) fn refresh_each_spawn(
    n: usize,
    work: impl Fn(usize) + Send + Sync + 'static,
) -> crate::shadow::Spawned {
    crate::shadow::wide_each_spawn(n, work)
}

/// Counts into [`SPLIT`].
#[cfg(feature = "diagnostics")]
pub(super) struct Split(std::cell::Cell<std::time::Instant>);

#[cfg(feature = "diagnostics")]
impl Split {
    pub(super) fn begin() -> Split {
        Split(std::cell::Cell::new(std::time::Instant::now()))
    }

    /// Nanoseconds since the last part.
    pub(super) fn so_far(&self) -> u64 {
        self.0.get().elapsed().as_nanos() as u64
    }

    /// What came since the last part was part `i`.
    pub(super) fn part(&self, i: usize) {
        let now = std::time::Instant::now();
        SPLIT[i].fetch_add((now - self.0.replace(now)).as_nanos() as u64, Ordering::Relaxed);
    }
}

/// The split of the preparing, per frame, for the frame-rate line.
#[cfg(feature = "diagnostics")]
pub(super) fn split_line(frames: f64) {
    let ms: Vec<f64> = SPLIT.iter().map(|n| n.swap(0, Ordering::Relaxed) as f64 / 1e6 / frames).collect();
    let f: Vec<f64> = FLUSHES.iter().map(|n| n.swap(0, Ordering::Relaxed) as f64 / frames).collect();
    let e: Vec<f64> = crate::watch::early_asks().iter().map(|&n| n as f64 / frames).collect();
    let a: Vec<f64> = crate::watch::asks().iter().map(|&n| n as f64 / frames).collect();
    let h: Vec<f64> = crate::draw::HEAP_SPLIT.iter().map(|n| n.swap(0, Ordering::Relaxed) as f64 / 1e6 / frames).collect();
    let s: Vec<f64> = crate::shadow::send_stats().iter().map(|&n| n as f64 / frames).collect();
    let p: Vec<f64> = PLANNED.iter().map(|n| n.swap(0, Ordering::Relaxed) as f64 / frames).collect();
    tracing::info!(
        "preparing per frame, the submitting thread: {:.1} ms asking the write watch ({:.1} of them finding what to ask), {:.1} putting the title's bytes under flights' \
         writes, {:.1} in the lists' steps (refreshes {:.1} in {:.0} flushes of {:.0}, {:.0} of them known to copy nothing, {:.0} on \
         several threads, {:.1} one at a time in {:.0} before shader writes; copies and fills {:.1}, the refreshes before copies among them), {:.1} snapshots, {:.1} for copies in the \
         card's memory, {:.1} sending the lists (VICTORY_LIGHT_REFRESH is {}); ahead of these {:.1} waiting for the submission lock, {:.1} \
         planning steps done on the card, {:.1} waiting for flights, {:.1} the heaps' records and what is swept; at the end {:.1} waiting \
         for the heaps' records; asked early by a thread of its own {:.0} pieces of 2 MiB, {:.1} ms (VICTORY_ASK_EARLY){}{}",
        ms[0],
        ms[8],
        ms[1],
        ms[2],
        ms[6],
        f[0],
        f[1],
        f[2],
        f[3],
        ms[9],
        ms[10] * 1e6,
        ms[7],
        ms[3],
        ms[4],
        ms[5],
        if crate::watch::light() { "on" } else { "off" },
        ms[11],
        ms[12],
        ms[13],
        ms[14],
        ms[15],
        e[0],
        e[1] / 1e3,
        send_stage::split_text(frames),
        present_stage::split_text(frames),
    );
    tracing::info!(
        "of the lists' steps per frame, the submitting thread: {:.2} ms planning the refreshes in front (before their threads), \
         {:.2} going through {:.0} steps (noting refreshes, fills and textures; {:.0} ns a step), {:.2} our own steps and those before \
         shader writes (with the refreshes they flush), {:.2} the lists' textures brought up to date and taken for their uploads, \
         {:.2} the lists' preludes made; the lists folded per copy beside while the submission waits and asks (VICTORY_PLAN_AHEAD): \
         {:.1} submissions, {:.1} lists, {:.1} folded where taken, {:.2} ms waited for the folds",
        ms[16],
        ms[19],
        ms[21] * 1e6,
        ms[19] * 1e6 / (ms[21] * 1e6).max(1.0),
        ms[20],
        ms[18],
        ms[17],
        p[0],
        p[1],
        p[2],
        p[3] / 1e6,
    );
    let cover: Vec<u64> = ASK_COVER.iter().map(|n| n.swap(0, Ordering::Relaxed)).collect();
    if cover[2] > 0 {
        let mb = |b: u64| b as f64 / cover[2] as f64 / 1048576.0;
        tracing::info!(
            "a submission's asking of the write watch, on average over {} sampled: {:.1} MB of title memory from each copy's first \
             refreshed byte to its last, of which the lists refresh {:.1} MB ({:.0}%)",
            cover[2],
            mb(cover[0]),
            mb(cover[1]),
            100.0 * cover[1] as f64 / cover[0].max(1) as f64,
        );
    }
    let shape: Vec<f64> = FLUSH_SHAPE.iter().map(|n| n.swap(0, Ordering::Relaxed) as f64 / frames).collect();
    let u = crate::shadow::update_split();
    tracing::info!(
        "refresh flushes spread over threads per frame ({} kept threads and the submitting one): {:.1} flushes of {:.0} \
         refreshes, {:.2} ms from their starts to their ends (what the submitting thread waits), {:.2} ms the refreshes' own time \
         on all threads ({:.2} ms a thread), {:.2} ms the longest refresh of each flush, {:.2} ms to the start of each one's last \
         refresh (the rest: waiting for the refreshes under way); of the refreshes that asked, on all threads, {:.2} ms asking \
         what was written in {:.0} askings, {:.2} ms taking the pages found stale",
        crate::shadow::kept_threads(),
        shape[0],
        shape[5],
        shape[1] / 1e6,
        shape[2] / 1e6,
        shape[2] / 1e6 / (crate::shadow::kept_threads() + 1) as f64,
        shape[3] / 1e6,
        shape[4] / 1e6,
        u[0] as f64 / 1e6 / frames,
        u[2] as f64 / frames,
        u[1] as f64 / 1e6 / frames,
    );
    tracing::info!(
        "asking about title memory per frame, all threads: {:.0} kernel askings over {:.0} MB ({:.1} ms, {:.0} pages of 4 KiB found \
         written, {:.0} askings refused); {:.0} questions about holes; view ranges: {:.0} answered by their \
         bits, {:.0} by the guards whole, {:.0} block by block; {:.0} blocks made read-only, {:.0} opened by ourselves; {:.1} ms \
         waiting for the guards, {:.1} ms changing protections; pages taken for the card: {:.1} MB compared, {:.1} MB of them \
         as they were, {:.1} MB to go up in {:.0} runs (VICTORY_SEND_CHANGED)",
        a[0],
        a[1] / 1024.0,
        a[11] / 1e6,
        a[12],
        a[10],
        a[9],
        a[2],
        a[3],
        a[4],
        a[5],
        a[6],
        a[7] / 1e6,
        a[8] / 1e6,
        s[0] / 1048576.0,
        s[1] / 1048576.0,
        s[2] / 1048576.0,
        s[3],
    );
    let per_frame = |n: &std::sync::atomic::AtomicU64| n.swap(0, Ordering::Relaxed) as f64 / frames;
    let t: Vec<f64> = crate::draw::TEXTURE_PASS_NS.iter().map(|n| per_frame(n) / 1e6).collect();
    tracing::info!(
        "the pass over the heap's views per frame: {:.1} ms looking at slots ({:.0} buffer slots, {:.0} of them written since), {:.1} their \
         copies' spans and refreshes, {:.1} textures; the first two beside the recording (VICTORY_HEAP_PASS_ASIDE), {:.1} ms waited for at \
         the lists' close; the texture pass {:.1} ms on its thread beside the lists and {:.1} ms on the lists' threads ({:.1} of them the \
         slots handed back to them; VICTORY_HEAP_TEXTURES_ASIDE {}), {:.1} slots given to the uploads ahead, {:.1} handed back to the lists \
         ({} waiting there), {:.1} slots made from their new texture once its upload had run",
        h[0],
        per_frame(&crate::draw::HEAP_BUFFER_LOOKED[0]),
        per_frame(&crate::draw::HEAP_BUFFER_LOOKED[1]),
        h[1],
        h[2],
        aside::WAITED.swap(0, Ordering::Relaxed) as f64 / 1e3 / frames,
        t[0],
        t[1] + t[2],
        t[2],
        if crate::draw::textures_aside() { "on" } else { "off" },
        per_frame(&crate::draw::AHEAD_SLOTS),
        per_frame(&crate::draw::HANDED_BACK),
        crate::descriptor::with_view_heap(|h| h.handed.lock().unwrap_or_else(|e| e.into_inner()).len()).unwrap_or(0),
        per_frame(&crate::descriptor::host::FLIPS_MADE),
    );
}

/// Whether a submission's refreshes of host copies run on several threads,
/// a copy to a thread (`VICTORY_WIDE_REFRESH=0` disables it; `=1` forces it).
///
/// A submission brings some sixty copies up to date, one after the other
/// on the submitting thread: for each, the pages the title wrote are asked
/// for and read through the kernel into the copy. That is the frame line's
/// "copies", 45-50 ms a frame, and the copies have nothing to do with one
/// another: each refresh writes its own copy and its own notes, and reads
/// title memory. With the switch the copies of a flush (four or more) are
/// spread over the threads kept for the snapshots (`crate::shadow::wide`).
/// The write-watch journal and the guards are behind their own locks, as
/// they are for the title's threads.
fn should_wide_refresh(refreshes: &[(std::sync::Arc<crate::shadow::Shadow>, usize, usize)]) -> bool {
    if !wide_refresh() || refreshes.len() < 2 {
        return false;
    }
    let bytes: usize = refreshes.iter().map(|r| r.2.saturating_sub(r.1)).sum();
    (refreshes.len() >= 4 && bytes >= (128 << 10)) || bytes >= (512 << 10)
}

pub(super) fn wide_refresh() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        wide_refresh_enabled(
            std::env::var("VICTORY_WIDE_REFRESH").ok().as_deref(),
            std::thread::available_parallelism().ok().map(|n| n.get()),
        )
    })
}

pub(super) fn wide_refresh_enabled(setting: Option<&str>, logical_cpus: Option<usize>) -> bool {
    match setting {
        Some("1") => true,
        Some("0") => false,
        _ => logical_cpus.is_some_and(|n| n >= 4),
    }
}

#[cfg(test)]
mod wide_refresh_tests {
    use super::wide_refresh_enabled;

    #[test]
    fn parallel_refresh_is_default_on_multicore_and_can_be_overridden() {
        assert!(wide_refresh_enabled(None, Some(4)));
        assert!(wide_refresh_enabled(None, Some(16)));
        assert!(!wide_refresh_enabled(None, Some(2)));
        assert!(!wide_refresh_enabled(None, None));
        assert!(wide_refresh_enabled(Some("1"), Some(1)));
        assert!(!wide_refresh_enabled(Some("0"), Some(16)));
        assert!(wide_refresh_enabled(Some("auto"), Some(4)));
    }
}

/// A submission's refreshes not done yet, merged per buffer copy into the
/// range that covers them: done before a step that writes title memory or
/// gives a range to shaders, and before the lists run.
///
/// Also the textures brought up to date in the submission so far: most
/// lists of a world submission sample the same textures, and a texture in
/// physical-page memory is hashed whole each time it is checked. Checked
/// once, it is checked again only after a step that writes title memory.
pub(super) struct Batch {
    pub(super) refreshes: Vec<(std::sync::Arc<crate::shadow::Shadow>, usize, usize)>,
    /// Where each copy (by address) is in `refreshes`: the list that makes
    /// the heap's buffers ready adds some 4,100 copies, and searching them
    /// for every refresh of a submission was tens of millions of
    /// comparisons a frame.
    pub(super) index: ByCopy<usize>,
    /// Staging buffers (by address) refreshed since the last title write (storing
    /// each buffer's `[from, to)` title memory span so non-overlapping CPU writes
    /// retain unrelated textures), or due to be.
    pub(super) textures: ByCopy<(usize, usize)>,
    /// Those due ([`Batch::refresh_textures`]).
    pub(super) due: Vec<std::sync::Arc<crate::texture::Staging>>,
    /// What copies at their place in the submission's lists put into title
    /// memory ([`place`]): the host copy, the title address, the bytes.
    pub(super) placed: Vec<(std::sync::Arc<crate::shadow::Shadow>, usize, Vec<u8>)>,
    /// What title memory does not have yet of what flights and the
    /// submission write.
    pub(super) unlanded: early::Unlanded,
    /// Fills not done yet (destination, source, bytes): [`wide_fills`].
    pub(super) fills: Vec<(usize, usize, usize)>,
    /// Copies (by address) brought up to date ahead of the steps, and the
    /// range (from, to) ([`Batch::refresh_ahead`]).
    pub(super) ahead: ByCopy<(usize, usize)>,
    /// `ahead` holds everything the submission refreshes
    /// ([`Batch::refresh_front`]).
    pub(super) front: bool,
    /// Set once a title-writing step (`Step::Copy` / `Step::Placed` / `Step::Run`)
    /// executes during this turn so subsequent early fills are not skipped (R2).
    pub(super) title_wrote_since_turn: bool,
    /// Set once any `Step::GpuWrite` executes during this submission so later
    /// lists do not assume `self.ahead` covers refreshes of written copies.
    pub(super) gpu_wrote_since_turn: bool,
    /// Title byte ranges (plus any 64 KiB physical aliases) written by `Step::Copy` /
    /// `Step::Placed` during this submission so `run_deferred` filters `deferred.given`.
    pub(super) written_ranges: Vec<(usize, usize)>,
    /// Reused per-list [`crate::texture::PreludeUpload`] scratch inside [`HostList::run_deferred`].
    pub(super) prelude_textures: Vec<crate::texture::PreludeUpload>,
    pub(super) written_min: usize,
    pub(super) written_max: usize,
}

impl Default for Batch {
    fn default() -> Self {
        Self {
            refreshes: Vec::new(),
            index: ByCopy::default(),
            textures: ByCopy::default(),
            due: Vec::new(),
            placed: Vec::new(),
            unlanded: early::Unlanded::default(),
            fills: Vec::new(),
            ahead: ByCopy::default(),
            front: false,
            title_wrote_since_turn: false,
            gpu_wrote_since_turn: false,
            written_ranges: Vec::new(),
            prelude_textures: Vec::new(),
            written_min: usize::MAX,
            written_max: 0,
        }
    }
}

/// Whether the copies that a submission's shaders write are brought up to
/// date together, on several threads, ahead of its steps
/// (`VICTORY_REFRESH_AHEAD=0`: each before the step that gives it to them).
///
/// 580 copies a frame, one after the other on the submitting thread, 3.4 to
/// 6.5 ms (session play-1125-0203).
pub(super) fn ahead_of_writes() -> bool {
    wide_refresh() && crate::watch::light()
}

/// Whether everything a submission refreshes is brought up to date in one go,
/// on several threads, ahead of its steps (`VICTORY_REFRESH_FRONT=1`, and with
/// `VICTORY_JOIN_PARTS`, which needs it; else in groups where the steps ask
/// for it). Measured on its own at nothing (run submit-1: refreshes 17.1 ms a
/// frame without, 18.3 with).
///
/// A submission's refreshes were done in up to five groups one after the other
/// (the copies its shaders write, those between its steps, what is left),
/// each ending with the threads waiting for the last copy; and the submitting
/// thread went over all the steps once for each question it has (what to ask
/// about, what flights may write too, what shaders write). A refresh may come
/// earlier than its step: the title's bytes are the same until a step writes
/// title memory, and behind such a step everything is asked for again, as it
/// was.
pub(super) fn refresh_front() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    ahead_of_writes() && (joins_asked().0 > 1 || *ON.get_or_init(|| crate::switch::on("VICTORY_REFRESH_FRONT")))
}

/// What a step is to the copies' refreshes, for [`written_spans`].
pub(super) enum Touch {
    /// A refresh of a copy (by address), from, to.
    Refresh(usize, usize, usize),
    /// The copy is given to shaders.
    Write(usize),
    /// Title memory is written.
    #[cfg(test)]
    Title,
    Nothing,
    /// Another part of the submission begins.
    Part,
}

/// Of `steps`, up to the first that writes title memory: the copies given to
/// shaders, each with the range its refreshes before that cover.
pub(super) fn written_spans(steps: impl Iterator<Item = Touch>) -> Vec<(usize, usize, usize)> {
    // (From, to, given to shaders.)
    let mut spans: ByCopy<(usize, usize, bool)> = ByCopy::default();
    for step in steps {
        match step {
            Touch::Refresh(copy, from, to) => {
                let span = spans.entry(copy).or_insert((from, to, false));
                if !span.2 {
                    (span.0, span.1) = (span.0.min(from), span.1.max(to));
                }
            }
            // (Not refreshed before: nothing of it is due.)
            Touch::Write(copy) => {
                if let Some(span) = spans.get_mut(&copy) {
                    span.2 = true;
                }
            }
            #[cfg(test)]
            Touch::Title => break,
            Touch::Nothing | Touch::Part => {}
        }
    }
    spans.into_iter().filter(|(_, s)| s.2).map(|(copy, (from, to, _))| (copy, from, to)).collect()
}

#[cfg(test)]
mod written_spans_tests {
    use super::{Touch, front_spans, split, written_spans};

    #[test]
    fn everything_is_refreshed_in_front_but_what_a_part_gave_its_shaders() {
        use Touch::{Nothing, Part, Refresh, Title, Write};
        let found = front_spans(
            [
                Refresh(1, 10, 20),
                Refresh(1, 12, 25),
                Refresh(2, 0, 5),
                Nothing,
                Write(1),
                // (Around what the part's own shaders write.)
                Refresh(1, 0, 100),
                Write(3),
                Refresh(3, 1, 2),
                Title,
                Refresh(4, 7, 9),
                Part,
                // The next part's bytes under the first one's writes.
                Refresh(1, 30, 40),
                Write(4),
                Refresh(4, 0, 9),
            ]
            .into_iter(),
        );
        assert_eq!(found, [(1, 10, 40), (2, 0, 5), (4, 7, 9)]);
    }

    #[test]
    fn a_submission_is_cut_between_its_lists() {
        // Lists c and e are in neither half's order: they go with the first.
        let Ok([first, second]) = split(vec!['a', 'b', 'c', 'd', 'e'], vec![1, 3, 0], 1) else {
            panic!("no list is named twice");
        };
        let run = |(lists, order): &(Vec<char>, Vec<usize>)| order.iter().map(|&i| lists[i]).collect::<String>();
        assert_eq!((run(&first), run(&second)), ("b".into(), "da".into()));
        assert_eq!(first.0.len() + second.0.len(), 5);
        assert!(split(vec!['a', 'b'], vec![0, 1, 0], 2).is_err());
        assert!(split(vec!['a', 'b'], vec![0, 1], 0).is_err());
    }

    #[test]
    fn what_is_written_is_refreshed_ahead_up_to_its_write_and_to_title_writes() {
        use Touch::{Nothing, Refresh, Title, Write};
        let mut found = written_spans(
            [
                Refresh(1, 10, 20),
                Refresh(2, 0, 5),
                Nothing,
                Refresh(1, 30, 40),
                Write(1),
                Refresh(1, 0, 100),
                Write(3),
                Refresh(3, 1, 2),
                Refresh(4, 7, 9),
                Write(4),
                Title,
                Write(2),
            ]
            .into_iter(),
        );
        found.sort_unstable();
        assert_eq!(found, [(1, 10, 40), (4, 7, 9)]);
    }
}

/// Whether the fills of a submission's upload memory are done together on
/// several threads (`VICTORY_WIDE_FILLS=0`: one after the other, where the
/// lists name them).
///
/// They are 7,000 to 12,000 a frame, some 500 bytes each, 5 ms of the
/// submitting thread. Each reads title memory and writes memory of its own
/// that the card alone reads, when the lists run; they are done before the
/// next step that writes title memory or runs code of ours, and before the
/// submission goes on from its steps.
pub(super) fn wide_fills() -> bool {
    wide_refresh()
}

pub(super) fn wide_textures() -> bool {
    wide_refresh()
}

pub(super) const fn longest_first_on() -> bool {
    true
}

/// `refreshes` (copy, from, to) longest first, with [`longest_first_on`].
pub(super) fn longest_first(refreshes: &mut [(std::sync::Arc<crate::shadow::Shadow>, usize, usize)]) {
    if longest_first_on() && refreshes.len() > 1 {
        refreshes.sort_by_key(|r| std::cmp::Reverse(r.2.saturating_sub(r.1)));
    }
}

pub(super) trait DueSpan {
    fn due_title_span(&self) -> (usize, usize);
}

impl DueSpan for crate::texture::Staging {
    fn due_title_span(&self) -> (usize, usize) {
        self.title_span()
    }
}

#[cfg(test)]
impl DueSpan for [u8; 16] {
    fn due_title_span(&self) -> (usize, usize) {
        (0, usize::MAX)
    }
}

#[cfg(test)]
impl DueSpan for u32 {
    fn due_title_span(&self) -> (usize, usize) {
        (0, usize::MAX)
    }
}

impl Batch {
    /// Resets per-submission state while retaining reusable scratch capacities.
    pub(super) fn clear(&mut self) {
        self.refreshes.clear();
        if self.refreshes.capacity() > 4096 {
            self.refreshes.shrink_to(4096);
        }
        self.index.clear();
        self.textures.clear();
        self.due.clear();
        if self.due.capacity() > 1024 {
            self.due.shrink_to(1024);
        }
        self.placed.clear();
        if self.placed.capacity() > 1024 {
            self.placed.shrink_to(1024);
        }
        self.unlanded = early::Unlanded::default();
        self.fills.clear();
        if self.fills.capacity() > 4096 {
            self.fills.shrink_to(4096);
        }
        self.ahead.clear();
        self.front = false;
        self.title_wrote_since_turn = false;
        self.gpu_wrote_since_turn = false;
        self.written_ranges.clear();
        if self.written_ranges.capacity() > 1024 {
            self.written_ranges.shrink_to(1024);
        }
        self.prelude_textures.clear();
        if self.prelude_textures.capacity() > 1024 {
            self.prelude_textures.shrink_to(1024);
        }
        self.written_min = usize::MAX;
        self.written_max = 0;
    }

    pub(super) fn add(&mut self, shadow: &std::sync::Arc<crate::shadow::Shadow>, address: usize, len: usize) {
        let end = address + len;
        let key = std::sync::Arc::as_ptr(shadow) as usize;
        if self.ahead.get(&key).is_some_and(|&(from, to)| from <= address && end <= to) {
            return;
        }
        match self.index.get(&key) {
            Some(&at) => {
                let r = &mut self.refreshes[at];
                (r.1, r.2) = (r.1.min(address), r.2.max(end));
            }
            None => {
                self.index.insert(key, self.refreshes.len());
                self.refreshes.push((shadow.clone(), address, end));
            }
        }
    }

    /// Before shaders are given a range of `shadow`'s copy: its pending
    /// refresh is done, the others stay pending.
    pub(super) fn flush_one(&mut self, shadow: &std::sync::Arc<crate::shadow::Shadow>) {
        // From here on it is refreshed around what the shaders write. (What
        // is in front of all the steps was, up to here.)
        if !self.front {
            self.ahead.remove(&(std::sync::Arc::as_ptr(shadow) as usize));
        }
        let Some(at) = self.index.remove(&(std::sync::Arc::as_ptr(shadow) as usize)) else {
            return;
        };
        let (shadow, from, to) = self.refreshes.swap_remove(at);
        // The last entry took its place.
        if let Some(moved) = self.refreshes.get(at) {
            self.index.insert(std::sync::Arc::as_ptr(&moved.0) as usize, at);
        }
        #[cfg(feature = "diagnostics")]
        let started = std::time::Instant::now();
        if !(crate::watch::light() && shadow.nothing_new(from, to - from)) {
            Self::update(&shadow, from, to);
        }
        #[cfg(feature = "diagnostics")]
        {
            let ns = started.elapsed().as_nanos() as u64;
            SPLIT[6].fetch_add(ns, Ordering::Relaxed);
            SPLIT[9].fetch_add(ns, Ordering::Relaxed);
            SPLIT[10].fetch_add(1, Ordering::Relaxed);
        }
    }

    /// Brings `[from, to)` of a copy up to date, timed.
    pub(super) fn update(shadow: &crate::shadow::Shadow, from: usize, to: usize) {
        Self::update_with(shadow, from, to, None);
    }

    /// Brings `[from, to)` of a copy up to date, recording microseconds into
    /// `copy_sum_us` when running inside a parallel batch so global `PREPARING[0]`
    /// never exposes transient multi-thread sums.
    fn update_with(
        shadow: &crate::shadow::Shadow,
        from: usize,
        to: usize,
        copy_sum_us: Option<&std::sync::atomic::AtomicU64>,
    ) {
        let track = cfg!(feature = "diagnostics") || track_prep_timing();
        let started = track.then(std::time::Instant::now);
        let _one = crate::timeline::span("a copy's refresh");
        let copied = shadow.update(from, to - from);
        if let Some(started) = started {
            let us = started.elapsed().as_micros() as u64;
            #[cfg(feature = "diagnostics")]
            crate::copystat::range(from, to - from, us, 0);
            if let Some(acc) = copy_sum_us {
                acc.fetch_add(us, Ordering::Relaxed);
            } else {
                PREPARING[0].fetch_add(us, Ordering::Relaxed);
            }
        }
        PREPARING[1].fetch_add(copied as u64, Ordering::Relaxed);
    }

    /// Whether `staging` is still to be refreshed in this submission (and
    /// notes it refreshed alongside its title memory span).
    pub(super) fn texture_due<T: DueSpan>(&mut self, staging: &std::sync::Arc<T>) -> bool {
        use std::collections::hash_map::Entry;
        let key = std::sync::Arc::as_ptr(staging) as *const () as usize;
        match self.textures.entry(key) {
            Entry::Vacant(v) => {
                v.insert(staging.due_title_span());
                true
            }
            Entry::Occupied(_) => false,
        }
    }

    /// Before a step that writes title memory in `[dst, dst + len)` (`Step::Copy`,
    /// `Step::Placed`): flushes only pending refreshes overlapping `[dst, dst + len)`
    /// (or any physical alias of those 64 KiB pages) and invalidates only
    /// overlapping entries of `self.ahead` and `self.textures`, instead of wiping
    /// the whole submission's tables and forcing unrelated no-op refreshes.
    pub(super) fn title_written_range(&mut self, dst: usize, len: usize) {
        const K64: usize = 64 * 1024;
        self.title_wrote_since_turn = true;
        if len == 0 {
            return;
        }
        let end = dst.saturating_add(len);
        self.written_ranges.push((dst, end));
        self.written_min = self.written_min.min(dst);
        self.written_max = self.written_max.max(end);
        // Gather physical aliases (if any) of 64 KiB pages touched by [dst, end),
        // skipping `VIEWS.read()` whenever lock-free `ALIASES` already knows every page.
        let mut alias_others = Vec::new();
        let page_start = dst & !(K64 - 1);
        let page_end = end.next_multiple_of(K64);
        let mut need_census = (page_end - page_start) / K64 > 64;
        if !need_census {
            for page in (page_start..page_end).step_by(K64) {
                match crate::inplace::alias_known(page) {
                    Some(crate::inplace::Alias::Alone) => {}
                    Some(crate::inplace::Alias::One(other)) => alias_others.push(other),
                    Some(crate::inplace::Alias::Two(a, b)) => {
                        alias_others.push(a);
                        alias_others.push(b);
                    }
                    Some(crate::inplace::Alias::Many) | None => {
                        need_census = true;
                        break;
                    }
                }
            }
        }
        if need_census {
            let mut alias_pages = Vec::new();
            alias_others.clear();
            crate::inplace::shown_elsewhere_into(dst, end, |_| true, &mut alias_pages, &mut alias_others);
        }
        for &other in &alias_others {
            let other_end = other.saturating_add(K64);
            self.written_ranges.push((other, other_end));
            self.written_min = self.written_min.min(other);
            self.written_max = self.written_max.max(other_end);
        }
        let overlaps_any = |from: usize, to: usize| -> bool {
            if from < end && dst < to {
                return true;
            }
            for &other in &alias_others {
                let other_end = other.saturating_add(K64);
                if from < other_end && other < to {
                    return true;
                }
            }
            false
        };
        // Flush only pending refreshes overlapping the written range or its aliases.
        if !self.refreshes.is_empty() {
            let mut hit = Vec::new();
            let mut i = 0;
            while i < self.refreshes.len() {
                let (_, from, to) = &self.refreshes[i];
                if overlaps_any(*from, *to) {
                    let entry = self.refreshes.swap_remove(i);
                    self.index.remove(&(std::sync::Arc::as_ptr(&entry.0) as usize));
                    if let Some(moved) = self.refreshes.get(i) {
                        self.index.insert(std::sync::Arc::as_ptr(&moved.0) as usize, i);
                    }
                    hit.push(entry);
                } else {
                    i += 1;
                }
            }
            if !hit.is_empty() {
                #[cfg(feature = "diagnostics")]
                let started = std::time::Instant::now();
                let count = hit.len() as u64;
                for (shadow, from, to) in hit {
                    if !(crate::watch::light() && shadow.nothing_new(from, to - from)) {
                        Self::update(&shadow, from, to);
                    }
                }
                #[cfg(feature = "diagnostics")]
                {
                    let ns = started.elapsed().as_nanos() as u64;
                    SPLIT[6].fetch_add(ns, Ordering::Relaxed);
                    SPLIT[9].fetch_add(ns, Ordering::Relaxed);
                    SPLIT[10].fetch_add(count, Ordering::Relaxed);
                }
                let _ = count;
            }
        }
        // Invalidate only `ahead` and `textures` entries that overlap the written range or its aliases.
        self.ahead.retain(|_, &mut (from, to)| !overlaps_any(from, to));
        self.textures.retain(|_, &mut (from, to)| !overlaps_any(from, to));
    }

    #[inline]
    pub(super) fn overlaps_written(&self, from: usize, to: usize) -> bool {
        from < self.written_max
            && self.written_min < to
            && self.written_ranges.iter().any(|&(wa, wb)| from < wb && wa < to)
    }

    /// Before the steps of `runs` ([`refresh_front`]), a new part of the
    /// submission beginning at each of `parts`; `folded`: the lists' folds,
    /// made ahead ([`plan_ahead`]).
    pub(super) fn refresh_front(&mut self, runs: &[&HostList], parts: &[usize], folded: Option<Vec<ListFront>>) {
        #[cfg(feature = "diagnostics")]
        let began = std::time::Instant::now();
        #[cfg(feature = "diagnostics")]
        let planned = || SPLIT[16].fetch_add(began.elapsed().as_nanos() as u64, Ordering::Relaxed);
        let mut planning = crate::timeline::span("refreshes in front: the steps gathered");
        let mut due = Vec::new();
        if let Some(fronts) = folded {
            planning.next("refreshes in front: the spans");
            for front in &fronts {
                for staging in &front.textures {
                    if self.texture_due(staging) {
                        due.push(staging.clone());
                    }
                }
            }
            let (spans, pure_given) = join_fronts_split(&fronts, parts);
            #[cfg(feature = "diagnostics")]
            planned();
            self.refresh_spans_with_given(spans, pure_given, due, planning);
            return;
        }
        // Renderer port #6: each list's part made on the threads beside, and
        // joined here in order (`list_front`, `join_fronts`): one submission
        // a frame has most of the frame's steps, 3-6 ms of this alone (run
        // guard-4).
        let steps: usize = runs.iter().map(|list| list.deferred().copies.len()).sum();
        if crate::watch::port_guard_plan() && runs.len() >= 2 && steps >= WIDE_PLAN_STEPS {
            #[derive(Clone, Copy)]
            struct Lists(*const *const HostList, usize);
            // SAFETY: the lists outlive the call, which waits for every job.
            unsafe impl Send for Lists {}
            unsafe impl Sync for Lists {}
            let lists: Vec<*const HostList> = runs.iter().map(|&list| std::ptr::from_ref(list)).collect();
            let at = Lists(lists.as_ptr(), lists.len());
            let fronts: std::sync::Arc<Vec<std::sync::Mutex<Option<ListFront>>>> =
                std::sync::Arc::new((0..runs.len()).map(|_| std::sync::Mutex::new(None)).collect());
            let out = fronts.clone();
            let textures = wide_textures();
            crate::shadow::wide_each(runs.len(), move |n| {
                let at = at;
                // SAFETY: as above; a list's deferred steps are behind its lock.
                let list = unsafe { &**at.0.add(n) };
                debug_assert!(n < at.1);
                let d = list.deferred_read();
                let front = d.front.to_front(&d.copies, &d.given, textures);
                *out[n].lock().unwrap_or_else(|e| e.into_inner()) = Some(front);
            });
            drop(lists);
            planning.next("refreshes in front: the spans");
            let fronts: Vec<ListFront> = fronts.iter().map(|m| m.lock().unwrap_or_else(|e| e.into_inner()).take().unwrap_or_default()).collect();
            for front in &fronts {
                for staging in &front.textures {
                    if self.texture_due(staging) {
                        due.push(staging.clone());
                    }
                }
            }
            let (spans, pure_given) = join_fronts_split(&fronts, parts);
            #[cfg(feature = "diagnostics")]
            planned();
            self.refresh_spans_with_given(spans, pure_given, due, planning);
            return;
        }
        let mut copies: ByCopy<std::sync::Arc<crate::shadow::Shadow>> = ByCopy::default();
        let mut touches = Vec::new();
        for (n, list) in runs.iter().enumerate() {
            if parts.contains(&n) {
                touches.push(Touch::Part);
            }
            let mut last = 0;
            let def = list.deferred_read();
            for g in &def.given {
                for (shadow, from, to) in g.iter() {
                    let key = std::sync::Arc::as_ptr(shadow) as usize;
                    if key != last {
                        copies.entry(key).or_insert_with(|| shadow.clone());
                        last = key;
                    }
                    touches.push(Touch::Refresh(key, *from as usize, *to as usize));
                }
            }
            for step in &def.copies {
                match step {
                    Step::Refresh(shadow, at, len) => {
                        let key = std::sync::Arc::as_ptr(shadow) as usize;
                        if key != last {
                            copies.entry(key).or_insert_with(|| shadow.clone());
                            last = key;
                        }
                        touches.push(Touch::Refresh(key, *at, *at + *len));
                    }
                    Step::GpuWrite(shadow, ..) => touches.push(Touch::Write(std::sync::Arc::as_ptr(shadow) as usize)),
                    Step::Texture(upload) if wide_textures() => {
                        if self.texture_due(&upload.staging) {
                            due.push(upload.staging.clone());
                        }
                    }
                    _ => {}
                }
            }
        }
        planning.next("refreshes in front: the spans");
        let spans: Vec<_> = front_spans(touches.into_iter())
            .into_iter()
            .filter_map(|(key, from, to)| Some((copies.remove(&key)?, from, to)))
            .collect();
        #[cfg(feature = "diagnostics")]
        planned();
        self.refresh_spans_with_given(spans, None, due, planning);
    }

    /// The rest of [`Batch::refresh_front`]: `spans` (plus optional detached
    /// `pure_given` with sorted `skipped` indices already folded into `spans`)
    /// brought up to date in front, and the textures `due`.
    pub(super) fn refresh_spans_with_given(
        &mut self,
        spans: Vec<(std::sync::Arc<crate::shadow::Shadow>, usize, usize)>,
        pure_given: Option<(std::sync::Arc<Vec<aside::Refresh>>, Vec<usize>)>,
        due: Vec<std::sync::Arc<crate::texture::Staging>>,
        planning: crate::timeline::Span,
    ) {
        planning.end();
        self.front = true;
        self.ahead.reserve(spans.len());
        for (shadow, from, to) in &spans {
            self.ahead.insert(std::sync::Arc::as_ptr(shadow) as usize, (*from, *to));
        }
        // Lock-free fast-filter BEFORE ask_ahead, sorting, or waking worker
        // threads: drops ~80%+ of no-op refreshes in ~0.1 ms, and marks spans
        // where `nothing_new_quick` already returned `Some(false)` so worker
        // threads skip redundant second `nothing_new()` calls.
        #[cfg(feature = "diagnostics")]
        let all_before_fast = spans.len()
            + pure_given.as_ref().map_or(0, |(g, skipped)| g.len().saturating_sub(skipped.len()));
        let spans_len = spans.len();
        let given_len = pure_given.as_ref().map_or(0, |(g, _)| g.len());
        let total = spans_len + given_len;
        let mut work: Vec<(std::sync::Arc<crate::shadow::Shadow>, usize, usize, bool)> = Vec::with_capacity(spans_len);
        if total >= 128 {
            // Single fused parallel lock-free pre-filter over `spans` + borrowed
            // `pure_given` (zero 4,500-entry `AtomicU8` allocation, one wakeup,
            // and only surviving indices are scanned when building `work`).
            let spans_arc = std::sync::Arc::new(spans);
            let (given_opt, skipped_arc) = match pure_given {
                Some((g, sk)) => (Some(g), std::sync::Arc::new(sk)),
                None => (None, std::sync::Arc::new(Vec::new())),
            };
            let chunks = (crate::shadow::wide_threads_count() + 1).min(total).max(1);
            let chunk_len = total.div_ceil(chunks);
            let out: std::sync::Arc<Vec<std::sync::Mutex<Vec<(usize, u8)>>>> =
                std::sync::Arc::new((0..chunks).map(|_| std::sync::Mutex::new(Vec::new())).collect());
            let s_in = spans_arc.clone();
            let g_in = given_opt.clone();
            let sk_in = skipped_arc;
            let out_w = out.clone();
            crate::shadow::wide_each(chunks, move |c| {
                let lo = c * chunk_len;
                let hi = (lo + chunk_len).min(total);
                if lo >= hi {
                    return;
                }
                let mut kept: Vec<(usize, u8)> = Vec::new();
                if lo < spans_len {
                    let s_hi = hi.min(spans_len);
                    for i in lo..s_hi {
                        let (ref shadow, from, to) = s_in[i];
                        let code = match shadow.nothing_new_fast_state(from, to - from) {
                            Some(true) => 0u8,
                            Some(false) => 1u8,
                            None => 2u8,
                        };
                        if code != 0 {
                            kept.push((i, code));
                        }
                    }
                }
                if hi > spans_len
                    && let Some(ref g) = g_in
                {
                    let glo = lo.saturating_sub(spans_len);
                    let ghi = hi - spans_len;
                    let mut sk = sk_in.partition_point(|&idx| idx < glo);
                    for gi in glo..ghi {
                        if sk_in.get(sk) == Some(&gi) {
                            sk += 1;
                            continue;
                        }
                        let (ref shadow, from, to) = g[gi];
                        let (from, to) = (from as usize, to as usize);
                        let code = match shadow.nothing_new_fast_state(from, to - from) {
                            Some(true) => 0u8,
                            Some(false) => 1u8,
                            None => 2u8,
                        };
                        if code != 0 {
                            kept.push((spans_len + gi, code));
                        }
                    }
                }
                if !kept.is_empty() {
                    *out_w[c].lock().unwrap_or_else(|e| e.into_inner()) = kept;
                }
            });
            for slot in out.iter() {
                let kept = std::mem::take(&mut *slot.lock().unwrap_or_else(|e| e.into_inner()));
                for (idx, code) in kept {
                    if idx < spans_len {
                        let (ref shadow, from, to) = spans_arc[idx];
                        work.push((shadow.clone(), from, to, code == 2));
                    } else if let Some(ref g) = given_opt {
                        let (ref shadow, from, to) = g[idx - spans_len];
                        work.push((shadow.clone(), from as usize, to as usize, code == 2));
                    }
                }
            }
        } else {
            for (shadow, from, to) in spans {
                match shadow.nothing_new_fast_state(from, to - from) {
                    Some(true) => {}
                    Some(false) => work.push((shadow, from, to, false)),
                    None => work.push((shadow, from, to, true)),
                }
            }
            if let Some((given, skipped)) = pure_given {
                let mut sk = 0usize;
                for (i, (shadow, from, to)) in given.iter().enumerate() {
                    if skipped.get(sk) == Some(&i) {
                        sk += 1;
                        continue;
                    }
                    let (from, to) = (*from as usize, *to as usize);
                    match shadow.nothing_new_fast_state(from, to - from) {
                        Some(true) => {}
                        Some(false) => work.push((shadow.clone(), from, to, false)),
                        None => work.push((shadow.clone(), from, to, true)),
                    }
                }
            }
        }
        #[cfg(feature = "diagnostics")]
        FLUSHES[2].fetch_add((all_before_fast - work.len()) as u64, Ordering::Relaxed);
        if work.is_empty() && due.is_empty() {
            return;
        }
        #[cfg(feature = "diagnostics")]
        {
            FLUSHES[0].fetch_add(1, Ordering::Relaxed);
            FLUSHES[1].fetch_add(all_before_fast as u64, Ordering::Relaxed);
        }
        let _flush = crate::timeline::span("refreshes of copies");
        let track_time = track_prep_timing();
        let started = (cfg!(feature = "diagnostics") || track_time).then(std::time::Instant::now);
        let copy_sum_us = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
        let tex_sum_us = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
        // Partition `work` into unsettled soft-table spans (`soft_work`) versus
        // non-soft / already-settled spans (`ready_work`) so only unsettled soft
        // spans wait on `guard_views_ranges_scoped_inline`.
        let mut ready_work = Vec::with_capacity(work.len());
        let mut soft_work = Vec::new();
        for item in work {
            if crate::soft::any(item.1, item.2)
                && !crate::watch::soft_only_settled(
                    item.1 / crate::watch::PAGE,
                    item.2.div_ceil(crate::watch::PAGE),
                )
            {
                soft_work.push(item);
            } else {
                ready_work.push(item);
            }
        }
        let mut ready_due = Vec::with_capacity(due.len());
        let mut soft_due = Vec::new();
        for s in due {
            let (at, len) = s.memory();
            if crate::soft::any(at, at + len)
                && !crate::watch::soft_only_settled(
                    at / crate::watch::PAGE,
                    (at + len).div_ceil(crate::watch::PAGE),
                )
            {
                soft_due.push(s);
            } else {
                ready_due.push(s);
            }
        }
        let track_spans = victory_core::logging::stats_enabled();
        let max_span_ns = track_spans.then(|| std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0)));
        let ready_bytes: usize = ready_work.iter().map(|r| r.2.saturating_sub(r.1)).sum::<usize>()
            + ready_due.iter().map(|s| s.memory().1).sum::<usize>();
        let can_overlap = crate::watch::once_kept()
            && (!soft_work.is_empty() || !soft_due.is_empty())
            && (!ready_work.is_empty() || !ready_due.is_empty())
            && (ready_work.len() + ready_due.len() >= 8 || ready_bytes >= (512 << 10));
        if can_overlap {
            // Overlap `VirtualProtect` soft-alias guarding on `victory-submit`
            // with `victory-wide-*` refreshing all non-soft spans and textures
            // concurrently.
            #[cfg(feature = "diagnostics")]
            FLUSHES[3].fetch_add((ready_work.len() + soft_work.len()) as u64, Ordering::Relaxed);
            if longest_first_on() && ready_work.len() > 1 {
                ready_work.sort_by_key(|r| std::cmp::Reverse(r.2.saturating_sub(r.1)));
            }
            if longest_first_on() && ready_due.len() > 1 {
                ready_due.sort_by_key(|s| std::cmp::Reverse(s.memory().1));
            }
            let soft_sr: Vec<(usize, usize)> = soft_work
                .iter()
                .map(|r| (r.1, r.2))
                .chain(soft_due.iter().map(|s| {
                    let (at, len) = s.memory();
                    (at, at.saturating_add(len))
                }))
                .collect();
            let max_ready = max_span_ns.clone();
            let copy_sum_ready = copy_sum_us.clone();
            let tex_sum_ready = tex_sum_us.clone();
            let ready_len = ready_work.len() + ready_due.len();
            let ready_handle = refresh_each_spawn(ready_len, move |i| {
                let t0 = max_ready.is_some().then(std::time::Instant::now);
                if let Some(i) = i.checked_sub(ready_due.len()) {
                    let (shadow, from, to, check_per_page) = &ready_work[i];
                    if *check_per_page && shadow.nothing_new(*from, *to - *from) {
                        #[cfg(feature = "diagnostics")]
                        FLUSHES[2].fetch_add(1, Ordering::Relaxed);
                        return;
                    }
                    Self::update_with(shadow, *from, *to, Some(&copy_sum_ready));
                } else {
                    ready_due[i].refresh_with(Some(&tex_sum_ready));
                }
                if let (Some(t0), Some(max)) = (t0, &max_ready) {
                    max.fetch_max(t0.elapsed().as_nanos() as u64, Ordering::Relaxed);
                }
            });
            let guard_started = track_time.then(std::time::Instant::now);
            // Fan out soft-table scans onto `victory-wide-*` when few ready
            // items are running, or when soft scans are large enough to amortize
            // without queuing behind heavy copy waves.
            let soft_blocks: usize = soft_sr
                .iter()
                .map(|&(s, e)| e.saturating_sub(s).div_ceil(crate::watch::PAGE))
                .sum();
            let parallel_guard = ready_len < crate::shadow::wide_threads_count() / 2
                || (soft_blocks >= 1024 && ready_bytes < (2 << 20));
            let _soft_preguarded = crate::soft::guard_views_ranges_scoped_with(&soft_sr, parallel_guard);
            let guard_us = guard_started.map_or(0, |s| s.elapsed().as_micros() as u64);
            if guard_us > 0 {
                SOFT_GUARD_US.fetch_add(guard_us, Ordering::Relaxed);
            }
            #[cfg(feature = "diagnostics")]
            let before_recull = soft_work.len();
            // Re-cull soft spans now that `_soft_preguarded` settled them.
            soft_work.retain_mut(|(shadow, from, to, check_per_page)| {
                match shadow.nothing_new_fast_state(*from, *to - *from) {
                    Some(true) => false,
                    Some(false) => {
                        *check_per_page = false;
                        true
                    }
                    None => {
                        *check_per_page = true;
                        true
                    }
                }
            });
            #[cfg(feature = "diagnostics")]
            FLUSHES[2].fetch_add((before_recull - soft_work.len()) as u64, Ordering::Relaxed);
            if !soft_work.is_empty() || !soft_due.is_empty() {
                if longest_first_on() && soft_work.len() > 1 {
                    soft_work.sort_by_key(|r| std::cmp::Reverse(r.2.saturating_sub(r.1)));
                }
                if longest_first_on() && soft_due.len() > 1 {
                    soft_due.sort_by_key(|s| std::cmp::Reverse(s.memory().1));
                }
                let max_soft = max_span_ns.clone();
                let copy_sum_soft = copy_sum_us.clone();
                let tex_sum_soft = tex_sum_us.clone();
                refresh_each(soft_work.len() + soft_due.len(), move |i| {
                    let t0 = max_soft.is_some().then(std::time::Instant::now);
                    if let Some(i) = i.checked_sub(soft_due.len()) {
                        let (shadow, from, to, check_per_page) = &soft_work[i];
                        if *check_per_page && shadow.nothing_new(*from, *to - *from) {
                            #[cfg(feature = "diagnostics")]
                            FLUSHES[2].fetch_add(1, Ordering::Relaxed);
                            return;
                        }
                        Self::update_with(shadow, *from, *to, Some(&copy_sum_soft));
                    } else {
                        soft_due[i].refresh_with(Some(&tex_sum_soft));
                    }
                    if let (Some(t0), Some(max)) = (t0, &max_soft) {
                        max.fetch_max(t0.elapsed().as_nanos() as u64, Ordering::Relaxed);
                    }
                });
            }
            ready_handle.wait();
            drop(_soft_preguarded);
            if let Some(max) = max_span_ns {
                if let Some(started) = started {
                    REFRESH_SPAN_STATS[0].fetch_add(started.elapsed().as_nanos() as u64, Ordering::Relaxed);
                }
                REFRESH_SPAN_STATS[1].fetch_add(max.load(Ordering::Relaxed), Ordering::Relaxed);
                REFRESH_SPAN_STATS[2].fetch_add(1, Ordering::Relaxed);
            }
            if track_time && let Some(started) = started {
                let took = started.elapsed().as_micros() as u64;
                finish_parallel_prep_timing(
                    copy_sum_us.load(Ordering::Relaxed),
                    tex_sum_us.load(Ordering::Relaxed),
                    took,
                    guard_us,
                );
            }
            #[cfg(feature = "diagnostics")]
            if let Some(started) = started {
                SPLIT[6].fetch_add(started.elapsed().as_nanos() as u64, Ordering::Relaxed);
            }
            return;
        }
        // Standard path (`!once_kept()`, or no soft spans, or no non-soft ready
        // work to overlap): guard all soft spans and soft textures once, then re-cull unsettled ones.
        let mut guard_us = 0u64;
        let _soft_preguarded = if !soft_work.is_empty() || !soft_due.is_empty() {
            let sr: Vec<(usize, usize)> = soft_work
                .iter()
                .map(|r| (r.1, r.2))
                .chain(soft_due.iter().map(|s| {
                    let (at, len) = s.memory();
                    (at, at.saturating_add(len))
                }))
                .collect();
            let guard_started = track_time.then(std::time::Instant::now);
            let guard = crate::soft::guard_views_ranges_scoped(&sr);
            guard_us = guard_started.map_or(0, |s| s.elapsed().as_micros() as u64);
            if guard_us > 0 {
                SOFT_GUARD_US.fetch_add(guard_us, Ordering::Relaxed);
            }
            #[cfg(feature = "diagnostics")]
            let before_recull = soft_work.len();
            soft_work.retain_mut(|(shadow, from, to, check_per_page)| {
                match shadow.nothing_new_fast_state(*from, *to - *from) {
                    Some(true) => false,
                    Some(false) => {
                        *check_per_page = false;
                        true
                    }
                    None => {
                        *check_per_page = true;
                        true
                    }
                }
            });
            #[cfg(feature = "diagnostics")]
            FLUSHES[2].fetch_add((before_recull - soft_work.len()) as u64, Ordering::Relaxed);
            Some(guard)
        } else {
            None
        };
        ready_work.extend(soft_work);
        let mut work = ready_work;
        ready_due.extend(soft_due);
        let mut due = ready_due;
        if work.is_empty() && due.is_empty() {
            if track_time && let Some(started) = started {
                let took = started.elapsed().as_micros() as u64;
                PREPARING[0].fetch_add(took.saturating_sub(guard_us), Ordering::Relaxed);
            }
            #[cfg(feature = "diagnostics")]
            if let Some(started) = started {
                SPLIT[6].fetch_add(started.elapsed().as_nanos() as u64, Ordering::Relaxed);
            }
            return;
        }
        // Those known to copy nothing are said so here, unless they are very
        // many: then beside the others.
        const FEW: usize = 256;
        // (Renderer port #6: on the threads beside, whatever their number.)
        let many = work.len() > FEW || crate::watch::port_guard_plan() && work.len() + due.len() >= 4;
        if !many {
            let _known = crate::timeline::span("refreshes in front: those known to copy nothing");
            #[cfg(feature = "diagnostics")]
            let all = work.len();
            work.retain(|(shadow, from, to, check_per_page)| !(*check_per_page && shadow.nothing_new(*from, *to - *from)));
            #[cfg(feature = "diagnostics")]
            FLUSHES[2].fetch_add((all - work.len()) as u64, Ordering::Relaxed);
            if work.is_empty() && due.is_empty() {
                if track_time && let Some(started) = started {
                    let took = started.elapsed().as_micros() as u64;
                    PREPARING[0].fetch_add(took.saturating_sub(guard_us), Ordering::Relaxed);
                }
                #[cfg(feature = "diagnostics")]
                if let Some(started) = started {
                    SPLIT[6].fetch_add(started.elapsed().as_nanos() as u64, Ordering::Relaxed);
                }
                return;
            }
        }
        let ahead = work.len() > 1 && !crate::watch::once_kept();
        if ahead {
            let ranges: Vec<(usize, usize)> = work.iter().filter(|r| r.0.asked_ahead()).map(|r| (r.1, r.2)).collect();
            crate::watch::ask_ahead(&ranges);
        }
        #[cfg(feature = "diagnostics")]
        FLUSHES[3].fetch_add(work.len() as u64, Ordering::Relaxed);
        if longest_first_on() && work.len() > 1 {
            work.sort_by_key(|r| std::cmp::Reverse(r.2.saturating_sub(r.1)));
        }
        if longest_first_on() && due.len() > 1 {
            due.sort_by_key(|s| std::cmp::Reverse(s.memory().1));
        }
        if !work.is_empty() || !due.is_empty() {
            let max_span_seen = max_span_ns.clone();
            let copy_sum_all = copy_sum_us.clone();
            let tex_sum_all = tex_sum_us.clone();
            refresh_each(work.len() + due.len(), move |i| {
                let t0 = max_span_seen.is_some().then(std::time::Instant::now);
                // The textures first: they are the longer pieces.
                if let Some(i) = i.checked_sub(due.len()) {
                    let (shadow, from, to, check_per_page) = &work[i];
                    if many && *check_per_page && shadow.nothing_new(*from, *to - *from) {
                        #[cfg(feature = "diagnostics")]
                        FLUSHES[2].fetch_add(1, Ordering::Relaxed);
                        return;
                    }
                    Self::update_with(shadow, *from, *to, Some(&copy_sum_all));
                } else {
                    due[i].refresh_with(Some(&tex_sum_all));
                }
                if let (Some(t0), Some(max)) = (t0, &max_span_seen) {
                    max.fetch_max(t0.elapsed().as_nanos() as u64, Ordering::Relaxed);
                }
            });
        }
        if let Some(max) = max_span_ns {
            if let Some(started) = started {
                REFRESH_SPAN_STATS[0].fetch_add(started.elapsed().as_nanos() as u64, Ordering::Relaxed);
            }
            REFRESH_SPAN_STATS[1].fetch_add(max.load(Ordering::Relaxed), Ordering::Relaxed);
            REFRESH_SPAN_STATS[2].fetch_add(1, Ordering::Relaxed);
        }
        if ahead {
            crate::watch::ask_ahead_done();
        }
        // The time counted is the time it took, not the threads' sum.
        if track_time && let Some(started) = started {
            let took = started.elapsed().as_micros() as u64;
            finish_parallel_prep_timing(
                copy_sum_us.load(Ordering::Relaxed),
                tex_sum_us.load(Ordering::Relaxed),
                took,
                guard_us,
            );
        }
        #[cfg(feature = "diagnostics")]
        if let Some(started) = started {
            SPLIT[6].fetch_add(started.elapsed().as_nanos() as u64, Ordering::Relaxed);
        }
    }

    /// Before the steps of `runs` ([`ahead_of_writes`]); copies and fills
    /// that `taken` names are not done on the CPU.
    pub(super) fn refresh_ahead(&mut self, runs: &[&HostList], taken: impl Fn(&HostList, usize) -> bool) {
        #[cfg(feature = "diagnostics")]
        let planning = std::time::Instant::now();
        let mut copies: ByCopy<std::sync::Arc<crate::shadow::Shadow>> = ByCopy::default();
        let mut touches = Vec::new();
        'steps: for list in runs {
            for (i, step) in list.deferred().copies.iter().enumerate() {
                touches.push(match step {
                    Step::Refresh(shadow, at, len) => {
                        let key = std::sync::Arc::as_ptr(shadow) as usize;
                        copies.entry(key).or_insert_with(|| shadow.clone());
                        Touch::Refresh(key, *at, *at + *len)
                    }
                    Step::GpuWrite(shadow, ..) => Touch::Write(std::sync::Arc::as_ptr(shadow) as usize),
                    Step::Copy(..) if taken(list, i) => Touch::Nothing,
                    Step::Copy(..) | Step::Placed(_) => break 'steps,
                    _ => Touch::Nothing,
                });
            }
        }
        let mut due: Vec<_> = written_spans(touches.into_iter())
            .into_iter()
            .filter_map(|(key, from, to)| Some((copies.get(&key)?.clone(), from, to)))
            .collect();
        for (shadow, from, to) in &due {
            self.ahead.insert(std::sync::Arc::as_ptr(shadow) as usize, (*from, *to));
        }
        #[cfg(feature = "diagnostics")]
        SPLIT[16].fetch_add(planning.elapsed().as_nanos() as u64, Ordering::Relaxed);
        #[cfg(feature = "diagnostics")]
        let began = std::time::Instant::now();
        let track_time = track_prep_timing();
        let started = track_time.then(std::time::Instant::now);
        let copy_sum_us = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
        due.retain(|(shadow, from, to)| !shadow.nothing_new_fast(*from, *to - *from));
        let mut guard_started_elapsed_us = 0u64;
        let _soft_preguarded = if !due.is_empty() {
            let sr: Vec<(usize, usize)> = due
                .iter()
                .filter(|r| {
                    crate::soft::any(r.1, r.2)
                        && !crate::watch::soft_only_settled(
                            r.1 / crate::watch::PAGE,
                            r.2.div_ceil(crate::watch::PAGE),
                        )
                })
                .map(|r| (r.1, r.2))
                .collect();
            if !sr.is_empty() {
                let guard_started = track_time.then(std::time::Instant::now);
                let guard = crate::soft::guard_views_ranges_scoped(&sr);
                if let Some(guard_started) = guard_started {
                    let g_us = guard_started.elapsed().as_micros() as u64;
                    guard_started_elapsed_us = g_us;
                    SOFT_GUARD_US.fetch_add(g_us, Ordering::Relaxed);
                }
                due.retain(|(shadow, from, to)| !shadow.nothing_new_fast(*from, *to - *from));
                Some(guard)
            } else {
                None
            }
        } else {
            None
        };
        if !due.is_empty() {
            longest_first(&mut due);
            const BIG_FANOUT: usize = 2 << 20;
            let big = due
                .iter()
                .take(2)
                .take_while(|(_, from, to)| to.saturating_sub(*from) >= BIG_FANOUT)
                .count();
            for (shadow, from, to) in due.drain(..big) {
                if !shadow.nothing_new(from, to - from) {
                    Self::update_with(&shadow, from, to, Some(&copy_sum_us));
                }
            }
            if !due.is_empty() {
                let copy_sum = copy_sum_us.clone();
                refresh_each(due.len(), move |i| {
                    let (shadow, from, to) = &due[i];
                    if !shadow.nothing_new(*from, *to - *from) {
                        Self::update_with(shadow, *from, *to, Some(&copy_sum));
                    }
                });
            }
        }
        // The time counted is the time it took, not the threads' sum (excluding pre-guarding).
        if let Some(started) = started {
            let guard_us = guard_started_elapsed_us;
            PREPARING[0].fetch_add((started.elapsed().as_micros() as u64).saturating_sub(guard_us), Ordering::Relaxed);
        }
        #[cfg(feature = "diagnostics")]
        {
            let ns = began.elapsed().as_nanos() as u64;
            SPLIT[6].fetch_add(ns, Ordering::Relaxed);
            SPLIT[9].fetch_add(ns, Ordering::Relaxed);
        }
    }

    /// The fills noted are done.
    pub(super) fn fill(&mut self) {
        // Below this many the threads cost more than they save.
        const FEW: usize = 96;
        const PART: usize = 64;
        if self.fills.is_empty() {
            return;
        }
        let track_time = track_prep_timing();
        let started = (cfg!(feature = "diagnostics") || track_time).then(std::time::Instant::now);
        let total_bytes: usize = self.fills.iter().map(|f| f.2).sum();
        if total_bytes < (256 << 10) && (self.fills.len() < FEW || total_bytes < (64 << 10)) {
            for (dst, src, len) in self.fills.drain(..) {
                copy_mapped(dst as *mut u8, src as *const u8, len, false);
            }
        } else {
            const CHUNK: usize = 256 << 10;
            let raw_fills = std::mem::take(&mut self.fills);
            let fills = if raw_fills
                .iter()
                .any(|&(dst, src, len)| len > CHUNK && (dst.saturating_add(len) <= src || src.saturating_add(len) <= dst))
            {
                let mut split = Vec::with_capacity(raw_fills.len());
                for (dst, src, len) in raw_fills {
                    if len > CHUNK && (dst.saturating_add(len) <= src || src.saturating_add(len) <= dst) {
                        let mut off = 0;
                        while off < len {
                            let n = (len - off).min(CHUNK);
                            split.push((dst + off, src + off, n));
                            off += n;
                        }
                    } else {
                        split.push((dst, src, len));
                    }
                }
                split
            } else {
                raw_fills
            };
            let workers = crate::shadow::wide_threads_count().max(8);
            let part = fills.len().div_ceil(workers).clamp(1, PART);
            crate::shadow::wide_each(fills.len().div_ceil(part), move |i| {
                for &(dst, src, len) in fills.iter().skip(i * part).take(part) {
                    copy_mapped(dst as *mut u8, src as *const u8, len, false);
                }
            });
        }
        if let Some(started) = started {
            let took = started.elapsed();
            if track_time {
                PREPARING[0].fetch_add(took.as_micros() as u64, Ordering::Relaxed);
            }
            #[cfg(feature = "diagnostics")]
            SPLIT[7].fetch_add(took.as_nanos() as u64, Ordering::Relaxed);
        }
    }

    /// The textures due are brought up to date.
    pub(super) fn refresh_textures(&mut self) {
        if self.due.is_empty() {
            return;
        }
        let soft_sr: Vec<(usize, usize)> = self
            .due
            .iter()
            .filter_map(|s| {
                let (at, len) = s.memory();
                let end = at.saturating_add(len);
                (crate::soft::any(at, end)
                    && !crate::watch::soft_only_settled(
                        at / crate::watch::PAGE,
                        end.div_ceil(crate::watch::PAGE),
                    ))
                .then_some((at, end))
            })
            .collect();
        let track_time = track_prep_timing();
        let _soft_preguarded = (!soft_sr.is_empty()).then(|| {
            let guard_started = track_time.then(std::time::Instant::now);
            let guard = crate::soft::guard_views_ranges_scoped(&soft_sr);
            if let Some(guard_started) = guard_started {
                SOFT_GUARD_US.fetch_add(guard_started.elapsed().as_micros() as u64, Ordering::Relaxed);
            }
            guard
        });
        if self.due.len() < 2 || !wide_textures() {
            self.due.drain(..).for_each(|staging| staging.refresh());
            return;
        }
        let _textures = crate::timeline::span("textures brought up to date");
        // The time counted is the time it took, not the threads' sum.
        let started = track_time.then(std::time::Instant::now);
        let tex_sum_us = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
        let due = std::mem::take(&mut self.due);
        crate::shadow::wide_each(due.len(), move |i| due[i].refresh_with(Some(&tex_sum_us)));
        if let Some(started) = started {
            PREPARING[2].fetch_add(started.elapsed().as_micros() as u64, Ordering::Relaxed);
        }
    }

    pub(super) fn flush(&mut self) {
        self.refresh_textures();
        self.index.clear();
        if self.refreshes.is_empty() {
            return;
        }
        #[cfg(feature = "diagnostics")]
        let (began, all) = (std::time::Instant::now(), self.refreshes.len());
        let _flush = crate::timeline::span("refreshes of copies");
        self.flush_all();
        #[cfg(feature = "diagnostics")]
        {
            SPLIT[6].fetch_add(began.elapsed().as_nanos() as u64, Ordering::Relaxed);
            FLUSHES[0].fetch_add(1, Ordering::Relaxed);
            FLUSHES[1].fetch_add(all as u64, Ordering::Relaxed);
        }
    }

    pub(super) fn flush_all(&mut self) {
        // Most of a flush's copies are as they were: they are told so here,
        // from what the submission's asking found, before anything is asked
        // and any thread woken. (Thousands of them, the heap's buffer views
        // once a frame: on the threads, below.)
        const FEW: usize = 256;
        let light = crate::watch::light();
        let track_time = track_prep_timing();
        let _soft_preguarded = if light {
            let started = track_time.then(std::time::Instant::now);
            #[cfg(feature = "diagnostics")]
            let all = self.refreshes.len();
            self.refreshes.retain(|(shadow, from, to)| !shadow.nothing_new_fast(*from, *to - *from));
            if let Some(started) = started {
                PREPARING[0].fetch_add(started.elapsed().as_micros() as u64, Ordering::Relaxed);
            }
            #[cfg(feature = "diagnostics")]
            FLUSHES[2].fetch_add((all - self.refreshes.len()) as u64, Ordering::Relaxed);
            if self.refreshes.is_empty() {
                return;
            }
            let sr: Vec<(usize, usize)> = self
                .refreshes
                .iter()
                .filter(|r| {
                    crate::soft::any(r.1, r.2)
                        && !crate::watch::soft_only_settled(
                            r.1 / crate::watch::PAGE,
                            r.2.div_ceil(crate::watch::PAGE),
                        )
                })
                .map(|r| (r.1, r.2))
                .collect();
            if !sr.is_empty() {
                let recull_started = track_time.then(std::time::Instant::now);
                let guard = crate::soft::guard_views_ranges_scoped(&sr);
                let guard_us = recull_started.map_or(0, |s| s.elapsed().as_micros() as u64);
                if guard_us > 0 {
                    SOFT_GUARD_US.fetch_add(guard_us, Ordering::Relaxed);
                }
                #[cfg(feature = "diagnostics")]
                let before_recull = self.refreshes.len();
                self.refreshes
                    .retain(|(shadow, from, to)| !shadow.nothing_new_fast(*from, *to - *from));
                if let Some(recull_started) = recull_started {
                    PREPARING[0].fetch_add(
                        (recull_started.elapsed().as_micros() as u64).saturating_sub(guard_us),
                        Ordering::Relaxed,
                    );
                }
                #[cfg(feature = "diagnostics")]
                FLUSHES[2].fetch_add((before_recull - self.refreshes.len()) as u64, Ordering::Relaxed);
                if self.refreshes.is_empty() {
                    return;
                }
                Some(guard)
            } else {
                None
            }
        } else {
            None
        };
        // Renderer port #6: looked at on the threads beside, below.
        let go_wide = should_wide_refresh(&self.refreshes);
        let beside = light && crate::watch::port_guard_plan() && go_wide;
        if light && self.refreshes.len() <= FEW && !beside {
            let started = track_time.then(std::time::Instant::now);
            #[cfg(feature = "diagnostics")]
            let all = self.refreshes.len();
            self.refreshes.retain(|(shadow, from, to)| !shadow.nothing_new(*from, *to - *from));
            if let Some(started) = started {
                PREPARING[0].fetch_add(started.elapsed().as_micros() as u64, Ordering::Relaxed);
            }
            #[cfg(feature = "diagnostics")]
            FLUSHES[2].fetch_add((all - self.refreshes.len()) as u64, Ordering::Relaxed);
            if self.refreshes.is_empty() {
                return;
            }
        }
        // One write-watch asking for the copies that lie close together,
        // not one per copy.
        let ahead = self.refreshes.len() > 1 && !crate::watch::once_kept();
        if ahead {
            let started = track_time.then(std::time::Instant::now);
            let ranges: Vec<(usize, usize)> = self
                .refreshes
                .iter()
                .filter(|r| r.0.asked_ahead())
                .map(|r| (r.1, r.2))
                .collect();
            crate::watch::ask_ahead(&ranges);
            if let Some(started) = started {
                PREPARING[0].fetch_add(started.elapsed().as_micros() as u64, Ordering::Relaxed);
            }
        }
        if go_wide {
            // Each copy on its own, several at a time: a copy's refresh
            // writes that copy and reads title memory, nothing of another's.
            // The time counted is the time it took, not the threads' sum.
            let started = track_time.then(std::time::Instant::now);
            let copy_sum_us = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
            #[cfg(feature = "diagnostics")]
            FLUSHES[3].fetch_add(self.refreshes.len() as u64, Ordering::Relaxed);
            if light {
                // A number to a free thread, not a job to each copy.
                let mut refreshes = std::mem::take(&mut self.refreshes);
                longest_first(&mut refreshes);
                let total = refreshes.len();
                if !refreshes.is_empty() {
                    let copy_sum = copy_sum_us.clone();
                    refresh_each(refreshes.len(), move |i| {
                        let (shadow, from, to) = &refreshes[i];
                        if (total > FEW || beside) && shadow.nothing_new(*from, *to - *from) {
                            #[cfg(feature = "diagnostics")]
                            FLUSHES[2].fetch_add(1, Ordering::Relaxed);
                            return;
                        }
                        Self::update_with(shadow, *from, *to, Some(&copy_sum));
                    });
                }
            } else {
                let jobs: Vec<Box<dyn FnOnce() + Send>> = self
                    .refreshes
                    .drain(..)
                    .map(|(shadow, from, to)| {
                        let copy_sum = copy_sum_us.clone();
                        Box::new(move || Self::update_with(&shadow, from, to, Some(&copy_sum)))
                            as Box<dyn FnOnce() + Send>
                    })
                    .collect();
                crate::shadow::wide_run(jobs);
            }
            if let Some(started) = started {
                PREPARING[0].fetch_add(started.elapsed().as_micros() as u64, Ordering::Relaxed);
            }
        } else {
            for (shadow, from, to) in self.refreshes.drain(..) {
                Self::update(&shadow, from, to);
            }
        }
        if ahead {
            crate::watch::ask_ahead_done();
        }
    }
}

/// Copies title memory at submission. The ranges were checked against their
/// resources when recorded, but the title may since have unmapped pages of
/// them (tiled memory, page mappings), which read as zeros here; a title
/// destination (`title_dst`) that is not all mapped is left alone.
///
/// The source is read through the kernel (`ReadProcessMemory`), which
/// reports an unmapped page instead of faulting. Asking `VirtualQuery` first
/// cost about 2 ms per copy in the title's big pools (it walks the page
/// tables to the region's end), which made copies run at 100-200 MB/s.
pub(crate) fn copy_mapped(dst: *mut u8, src: *const u8, len: usize, title_dst: bool) -> bool {
    #[cfg(feature = "diagnostics")]
    match crate::copystat::mode() {
        1 => {
            // SAFETY: timing only: the caller vouches for the source.
            unsafe { std::ptr::copy(src, dst, len) };
            return true;
        }
        2 => return true,
        _ => {}
    }
    if len == 0 {
        return true;
    }
    // A title destination that is not all mapped is left alone. Asking
    // Windows first (`VirtualQuery`) walks the page tables to the end of
    // the destination's region: in the title's big blocks that is
    // milliseconds a copy, and it was a seventh of the submitting thread's
    // time in gameplay (run 60: 71 of 500 looks). The kernel's copy below
    // says the same when it fails, so the question is only asked then.
    // `VICTORY_COPY_ASK=1` asks first, as before.
    static ASK: OnceLock<bool> = OnceLock::new();
    let ask_first = title_dst
        && *ASK.get_or_init(|| std::env::var_os("VICTORY_COPY_ASK").is_some_and(|v| v == "1"));
    if ask_first && !crate::texture::committed(dst, len) {
        return false;
    }
    let _write_guard = if title_dst {
        // The kernel writes the destination: it must not be guarded.
        crate::watch::writing(dst as usize, len);
        Some(crate::watch::our_write_guard(dst as usize, len))
    } else {
        None
    };
    #[cfg(feature = "diagnostics")]
    let moved = std::time::Instant::now();
    let since = crate::watch::changes();
    // For host-destination reads spanning soft pages alongside unmapped holes,
    // handle any failed non-soft sub-run directly via `read_sparse`/`read_pieces`
    // inside `soft::through` so already-copied soft pages are never read twice.
    if !title_dst {
        let mut had_sparse = false;
        let soft_done = crate::soft::through(src as usize, dst, len, false, |at, to, n| {
            if read_plain(at as *const u8, to, n) {
                return true;
            }
            had_sparse = true;
            #[cfg(feature = "diagnostics")]
            crate::copystat::add(crate::copystat::C::Fallbacks, 1);
            let sparse = std::time::Instant::now();
            if n >= 64 << 10 {
                read_sparse(at as *const u8, to, n, true);
            } else {
                read_pieces(at as *const u8, to, n, true);
            }
            let sparse_elapsed = sparse.elapsed();
            SPARSE_STATS[0].fetch_add(sparse_elapsed.as_nanos() as u64, Ordering::Relaxed);
            SPARSE_STATS[1].fetch_add(1, Ordering::Relaxed);
            #[cfg(feature = "diagnostics")]
            crate::copystat::add(crate::copystat::C::SparseUs, sparse_elapsed.as_micros() as u64);
            true
        });
        if let Some(ok) = soft_done {
            #[cfg(feature = "diagnostics")]
            crate::copystat::add(crate::copystat::C::MoveUs, moved.elapsed().as_micros() as u64);
            if ok {
                return !had_sparse;
            }
            if crate::soft::take_read_raced() {
                return false;
            }
        }
    }
    // (A title destination that is away only while the runtime changes a
    // mapping beside it is written when that is done.)
    let whole = read(src, dst, len) || title_dst && crate::watch::again_after_change(since, || read(src, dst, len));
    #[cfg(feature = "diagnostics")]
    crate::copystat::add(crate::copystat::C::MoveUs, moved.elapsed().as_micros() as u64);
    if whole {
        return true;
    }
    if crate::soft::take_read_raced() {
        return false;
    }
    // The copy failed: a source page is not there, or the destination is
    // not all mapped. Then the destination stays as it is (the kernel may
    // have written its first pages).
    if title_dst && !ask_first && !crate::texture::committed(dst, len) {
        crate::watch::lost("a copy of the title's", dst as usize, len);
        return false;
    }
    #[cfg(feature = "diagnostics")]
    crate::copystat::add(crate::copystat::C::Fallbacks, 1);
    let sparse = std::time::Instant::now();
    if !title_dst && len >= 64 << 10 {
        read_sparse(src, dst, len, true);
    } else {
        read_pieces(src, dst, len, true);
    }
    let sparse_elapsed = sparse.elapsed();
    SPARSE_STATS[0].fetch_add(sparse_elapsed.as_nanos() as u64, Ordering::Relaxed);
    SPARSE_STATS[1].fetch_add(1, Ordering::Relaxed);
    #[cfg(feature = "diagnostics")]
    crate::copystat::add(crate::copystat::C::SparseUs, sparse_elapsed.as_micros() as u64);
    false
}

/// After a failed bulk read into host memory, skip contiguous holes. Never
/// cache the query across copies: the title may remap the same address.
pub(super) fn read_sparse(src: *const u8, dst: *mut u8, len: usize, initial_failed: bool) {
    use windows_sys::Win32::System::Memory::{
        MEM_COMMIT, MEMORY_BASIC_INFORMATION, PAGE_NOACCESS, VirtualQuery,
    };
    let mut offset = 0;
    while offset < len {
        let at = src.wrapping_add(offset);
        let to = dst.wrapping_add(offset);
        let remaining = len - offset;
        let at_usize = at as usize;
        if at_usize.is_multiple_of(64 << 10) && remaining >= (64 << 10) {
            let block = at_usize / (64 << 10);
            if crate::watch::is_unshown_streamed_hole(block) {
                let mut n_zero = 64 << 10;
                while n_zero + (64 << 10) <= remaining
                    && crate::watch::is_unshown_streamed_hole(block + n_zero / (64 << 10))
                {
                    n_zero += 64 << 10;
                }
                #[cfg(feature = "diagnostics")]
                crate::copystat::add(crate::copystat::C::Unmapped, n_zero as u64);
                // SAFETY: writable host destination.
                unsafe { to.write_bytes(0, n_zero) };
                offset += n_zero;
                continue;
            }
            if crate::watch::is_shown_streamed_block(block) {
                let mut n_read = 64 << 10;
                while n_read + (64 << 10) <= remaining
                    && crate::watch::is_shown_streamed_block(block + n_read / (64 << 10))
                {
                    n_read += 64 << 10;
                }
                let doomed = offset == 0 && n_read == len && initial_failed;
                if doomed || !read(at, to, n_read) {
                    read_pieces(at, to, n_read, true);
                }
                offset += n_read;
                continue;
            }
        }
        // Fast O(log V) VAD lookup (~1 us) avoids `VirtualQuery`'s full PTE walk
        // (1-2 ms per call in the title's 24 GiB graphics pools) for placeholders,
        // wholly-uncommitted or wholly-committed private VADs, and mapped views.
        match crate::watch::query_region_addr(at_usize) {
            None => {
                // `at` lies outside tracked reserved/committed VADs (e.g. a `MEM_FREE` gap).
                // Query `VirtualQuery` once to find only this gap's end instead of
                // zeroing the entire tail `remaining`, in case live allocations follow.
                let mut info: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
                // SAFETY: bounded Win32 query on untracked gap.
                let q = unsafe { VirtualQuery(at.cast(), &mut info, size_of_val(&info)) };
                if q != size_of_val(&info) {
                    #[cfg(feature = "diagnostics")]
                    crate::copystat::add(crate::copystat::C::Unmapped, remaining as u64);
                    // SAFETY: writable host destination.
                    unsafe { to.write_bytes(0, remaining) };
                    return;
                }
                let n = (info.BaseAddress as usize)
                    .saturating_add(info.RegionSize)
                    .saturating_sub(at_usize)
                    .min(remaining)
                    .max(4096usize.min(remaining));
                if info.State != MEM_COMMIT || (info.Protect & PAGE_NOACCESS) != 0 {
                    if crate::soft::any(at_usize, at_usize + n) {
                        for_pieces(at_usize, n, 64 << 10, |piece, k| {
                            let into = to.wrapping_add(piece - at_usize);
                            if crate::soft::any(piece, piece + k) {
                                if !read(piece as *const u8, into, k) {
                                    read_pieces(piece as *const u8, into, k, true);
                                }
                            } else {
                                // SAFETY: writable host destination.
                                unsafe { into.write_bytes(0, k) };
                            }
                        });
                    } else {
                        #[cfg(feature = "diagnostics")]
                        crate::copystat::add(crate::copystat::C::Unmapped, n as u64);
                        // SAFETY: writable host destination.
                        unsafe { to.write_bytes(0, n) };
                    }
                    offset += n;
                    continue;
                }
                if read(at, to, n) {
                    offset += n;
                    continue;
                }
                read_pieces(at, to, n, n <= (64 << 10));
                offset += n;
                continue;
            }
            Some(region) => {
                let n = region
                    .allocation_base
                    .saturating_add(region.region_size)
                    .saturating_sub(at_usize)
                    .min(remaining);
                if n > 0 {
                    let is_placeholder = region.region_type & crate::watch::REGION_PLACEHOLDER != 0;
                    let is_private = region.region_type & crate::watch::REGION_PRIVATE != 0;
                    let is_mapped = !is_placeholder && region.region_type & crate::watch::REGION_MAPPED_PAGEFILE != 0;
                    if is_placeholder || (is_private && region.commit_size == 0) {
                        if crate::soft::any(at_usize, at_usize + n) {
                            for_pieces(at_usize, n, 64 << 10, |piece, k| {
                                let into = to.wrapping_add(piece - at_usize);
                                if crate::soft::any(piece, piece + k) {
                                    if !read(piece as *const u8, into, k) {
                                        read_pieces(piece as *const u8, into, k, true);
                                    }
                                } else {
                                    // SAFETY: writable host destination.
                                    unsafe { into.write_bytes(0, k) };
                                }
                            });
                        } else {
                            #[cfg(feature = "diagnostics")]
                            crate::copystat::add(crate::copystat::C::Unmapped, n as u64);
                            // SAFETY: writable host destination.
                            unsafe { to.write_bytes(0, n) };
                        }
                        offset += n;
                        continue;
                    }
                    if (is_mapped || (is_private && region.commit_size >= region.region_size))
                        && region.allocation_protect != PAGE_NOACCESS
                    {
                        let mut already_failed = offset == 0 && n == len && initial_failed;
                        if !already_failed && read(at, to, n) {
                            offset += n;
                            continue;
                        }
                        already_failed = true;
                        let piece_limit = 512 << 10;
                        if n <= piece_limit {
                            read_pieces(at, to, n, already_failed && n <= (64 << 10));
                            offset += n;
                            continue;
                        }
                    }
                    if is_private
                        && region.commit_size > 0
                        && region.commit_size.saturating_mul(2) >= region.region_size
                        && region.allocation_protect != PAGE_NOACCESS
                        && !(offset == 0 && n == len && initial_failed)
                        && read(at, to, n)
                    {
                        offset += n;
                        continue;
                    }
                    if is_private
                        && region.commit_size > 0
                        && region.allocation_protect != PAGE_NOACCESS
                        && n <= (512 << 10)
                        && crate::safecopy::on()
                    {
                        read_pieces(at, to, n, offset == 0 && n == len && initial_failed);
                        offset += n;
                        continue;
                    }
                }
            }
        }
        if remaining <= (512 << 10) && crate::safecopy::on() {
            read_pieces(at, to, remaining, offset == 0 && initial_failed);
            break;
        }
        // SAFETY: the query inspects an address and fills a local structure.
        let mut info: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
        let size = unsafe { VirtualQuery(at.cast(), &mut info, size_of_val(&info)) };
        let n = (info.BaseAddress as usize).saturating_add(info.RegionSize)
            .saturating_sub(at as usize).min(remaining);
        if size != size_of_val(&info) || n == 0 {
            read_pieces(at, to, remaining, offset == 0 && initial_failed);
            break;
        }
        if (info.State != MEM_COMMIT || info.Protect == PAGE_NOACCESS)
            && crate::soft::any(at as usize, at as usize + n)
        {
            // Not mapped, but pages of it the runtime shows through its table
            // (`crate::soft`, VICTORY_SOFT_PAGES): those are read through it,
            // page by page, zeros for the others. (Zeros here were the
            // copy's bytes of streamed pages in a window that also holds a
            // real hole, until the next change of the page: the ground and
            // the body missing, play-20261127-232330.)
            for_pieces(at as usize, n, 64 << 10, |piece, k| {
                let into = to.wrapping_add(piece - at as usize);
                if crate::soft::any(piece, piece + k) {
                    if !read(piece as *const u8, into, k) {
                        read_pieces(piece as *const u8, into, k, true);
                    }
                } else {
                    // SAFETY: as below, a writable host destination.
                    unsafe { into.write_bytes(0, k) };
                }
            });
        } else if info.State != MEM_COMMIT || info.Protect == PAGE_NOACCESS {
            #[cfg(feature = "diagnostics")]
            crate::copystat::add(crate::copystat::C::Unmapped, n as u64);
            // SAFETY: this path is only used with a writable host destination.
            unsafe { to.write_bytes(0, n) };
        } else if !read(at, to, n) {
            // A mapping may change between query and read.
            read_pieces(at, to, n, true);
        }
        offset += n;
    }
}

pub(super) fn read_pieces(src: *const u8, dst: *mut u8, len: usize, initial_failed: bool) {
    // Something is unmapped: page by page (64 KiB, then 4 KiB in a piece
    // that fails), zeros for what cannot be read.
    let src_end = (src as usize).saturating_add(len);
    let mut skip_until = 0usize;
    for_pieces(src as usize, len, 64 << 10, |mut at, mut n| {
        let mut to = dst.wrapping_add(at - src as usize);
        if at < skip_until {
            let z = (skip_until - at).min(n);
            if !crate::soft::any(at, at + z) {
                #[cfg(feature = "diagnostics")]
                crate::copystat::add(crate::copystat::C::Unmapped, z as u64);
                zero(to, z);
                if z == n {
                    return;
                }
                at += z;
                to = to.wrapping_add(z);
                n -= z;
            }
        }
        if n == (64 << 10)
            && (at & ((64 << 10) - 1)) == 0
            && ((!crate::soft::any(at, at + n) && crate::watch::is_known_hole(at / (64 << 10)))
                || crate::watch::is_unshown_streamed_hole(at / (64 << 10)))
        {
            #[cfg(feature = "diagnostics")]
            crate::copystat::add(crate::copystat::C::Unmapped, n as u64);
            zero(to, n);
            return;
        }
        let piece_failed = (initial_failed && len <= (64 << 10)) || !read(at as *const u8, to, n);
        if piece_failed {
            let mut zeroed = 0usize;
            if !crate::soft::any(at, at + n) {
                if let Some(region) = crate::watch::query_region_addr(at) {
                    let reg_end = region.allocation_base.saturating_add(region.region_size);
                    let is_placeholder = region.region_type & crate::watch::REGION_PLACEHOLDER != 0;
                    let is_uncommitted_private =
                        region.region_type & crate::watch::REGION_PRIVATE != 0 && region.commit_size == 0;
                    let is_uncommitted_mapped =
                        region.region_type & crate::watch::REGION_MAPPED_PAGEFILE != 0 && region.commit_size == 0;
                    if reg_end >= at.saturating_add(n)
                        && (is_placeholder || is_uncommitted_private || is_uncommitted_mapped)
                    {
                        skip_until = skip_until.max(reg_end);
                        #[cfg(feature = "diagnostics")]
                        crate::copystat::add(crate::copystat::C::Unmapped, n as u64);
                        zero(to, n);
                        return;
                    }
                }
                // Only query `VirtualQuery` once when at least 128 KiB remains so we
                // can skip the entire contiguous uncommitted span via `skip_until`
                // without calling `VirtualQuery` per 64 KiB piece.
                if src_end.saturating_sub(at) >= (128 << 10) {
                    use windows_sys::Win32::System::Memory::{
                        MEM_COMMIT, MEMORY_BASIC_INFORMATION, PAGE_GUARD, PAGE_NOACCESS, VirtualQuery,
                    };
                    let mut mbi: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
                    // SAFETY: once-per-uncommitted-region Win32 query on remaining >= 128 KiB tail.
                    let queried = unsafe { VirtualQuery(at as *const _, &mut mbi, size_of_val(&mbi)) };
                    if queried == size_of_val(&mbi)
                        && (mbi.State != MEM_COMMIT || (mbi.Protect & (PAGE_NOACCESS | PAGE_GUARD)) != 0)
                    {
                        let reg_end = (mbi.BaseAddress as usize).saturating_add(mbi.RegionSize);
                        skip_until = skip_until.max(reg_end);
                        let z = reg_end.saturating_sub(at).min(n);
                        if z > 0 {
                            #[cfg(feature = "diagnostics")]
                            crate::copystat::add(crate::copystat::C::Unmapped, z as u64);
                            zero(to, z);
                            zeroed = z;
                        }
                    }
                }
            }
            if zeroed < n {
                for_pieces(at + zeroed, n - zeroed, 4 << 10, |at, n| {
                    let to = dst.wrapping_add(at - src as usize);
                    if !read(at as *const u8, to, n) {
                        #[cfg(feature = "diagnostics")]
                        crate::copystat::add(crate::copystat::C::Unmapped, n as u64);
                        zero(to, n);
                    }
                });
            }
        }
    });
}

/// Zeros at `to`, in one 4 KiB page or two. It may be title memory (the
/// destination of a title's copy), which can go between the question whether
/// it is there and this.
pub(super) fn zero(to: *mut u8, n: usize) {
    static ZEROS: [u8; 4096] = [0; 4096];
    if n <= ZEROS.len() && crate::safecopy::on() {
        // SAFETY: a destination that is not there fails the copy.
        if !unsafe { crate::safecopy::copy(to, ZEROS.as_ptr(), n) } {
            crate::watch::lost("zeros", to as usize, n);
        }
        return;
    }
    // SAFETY: inside the destination, which is mapped.
    unsafe { to.write_bytes(0, n) };
}

/// Reads title memory at `src` into `dst`; false if a page of it is not
/// readable.
pub(crate) fn read_into(src: *const u8, dst: &mut [u8]) -> bool {
    read(src, dst.as_mut_ptr(), dst.len())
}

/// Reads what is there of the `dst.len()` bytes of title memory at `src`,
/// zeros for the rest; returns how many bytes were there. Safe while the
/// runtime remaps title memory (the kernel, or a copy that takes the fault,
/// reads). What the runtime's record says is mapped is read in one go each,
/// and by pieces where that fails; memory it has no record of by pieces.
pub(crate) fn read_there(src: *const u8, dst: &mut [u8]) -> usize {
    dst.fill(0);
    let (start, len) = (src as usize, dst.len());
    let mut got = 0;
    let mut runs = crate::inplace::shown_runs(start, len);
    if runs.is_empty() {
        runs.push((start, len));
    }
    for (at, n) in runs {
        let piece = &mut dst[at - start..at - start + n];
        if read_into(at as *const u8, piece) {
            got += n;
            continue;
        }
        // (What failed may have written its first pages.)
        piece.fill(0);
        for_pieces(at, n, 64 << 10, |from, n| {
            if n == (64 << 10)
                && (from & ((64 << 10) - 1)) == 0
                && !crate::soft::any(from, from + n)
                && crate::watch::is_known_hole(from / (64 << 10))
            {
                return;
            }
            let piece = &mut dst[from - start..from - start + n];
            if read_into(from as *const u8, piece) {
                got += n;
                return;
            }
            piece.fill(0);
            for_pieces(from, n, 4 << 10, |from, n| {
                let piece = &mut dst[from - start..from - start + n];
                if read_into(from as *const u8, piece) {
                    got += n;
                } else {
                    piece.fill(0);
                }
            });
        });
    }
    got
}

/// Copies `len` bytes from `src` to `dst` unless a source page is not
/// readable.
pub(super) fn read(src: *const u8, dst: *mut u8, len: usize) -> bool {
    // Pages the runtime shows through its table (`crate::soft`): read there.
    if let Some(done) = crate::soft::through(src as usize, dst, len, false, |at, to, n| read_plain(at as *const u8, to, n)) {
        return done;
    }
    read_plain(src, dst, len)
}

/// [`read`] of memory the runtime's table does not show.
pub(super) fn read_plain(src: *const u8, dst: *mut u8, len: usize) -> bool {
    use windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory;
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    if crate::safecopy::on() {
        // SAFETY: the destination is mapped writable memory of `len` bytes;
        // a source page that is not there fails the copy.
        return unsafe { crate::safecopy::copy(dst, src, len) };
    }
    let mut done = 0;
    // SAFETY: the destination is mapped writable memory of `len` bytes; the
    // kernel checks the source.
    unsafe { ReadProcessMemory(GetCurrentProcess(), src.cast(), dst.cast(), len, &mut done) != 0 }
}

#[link(name = "ntdll", kind = "raw-dylib")]
unsafe extern "system" {
    /// The kernel's write into a process's memory, `(process, address,
    /// bytes, length, written out)`: an NTSTATUS, negative when a page of
    /// the range is not there or not writable. It changes no protection.
    fn NtWriteVirtualMemory(
        process: *mut std::ffi::c_void,
        base: *mut std::ffi::c_void,
        buffer: *const std::ffi::c_void,
        size: usize,
        written: *mut usize,
    ) -> i32;
}

/// Whether title memory is written with the kernel's own call
/// (`NtWriteVirtualMemory`) and not `WriteProcessMemory`, which first asks
/// what the pages are (as `VirtualQuery` does: about 2 ms a call in the
/// title's big pools, see [`copy_mapped`]): putting back what shaders wrote
/// cost 1.2-1.9 s a frame for 430-800 pieces, 2 ms each whatever their size
/// (run 24). On by default; `VICTORY_DIRECT_WRITES=0` writes as before.
pub(super) const fn direct_writes() -> bool {
    true
}

/// Copies host memory into title memory after a submission (what shaders
/// wrote), leaving pages that are not mapped alone.
pub(crate) fn write_mapped(dst: *mut u8, src: *const u8, len: usize) {
    use windows_sys::Win32::System::Diagnostics::Debug::WriteProcessMemory;
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    let direct = direct_writes();
    let since = crate::watch::changes();
    let write = |at: usize, n: usize| {
        let from = src.wrapping_add(at - dst as usize);
        if crate::safecopy::on() {
            // SAFETY: the source is ours; a destination page that is not
            // there, or not writable, fails the copy.
            return unsafe { crate::safecopy::copy(at as *mut u8, from, n) };
        }
        let mut done = 0;
        if direct {
            // SAFETY: as below; the kernel checks the destination and
            // writes nothing it cannot (the caller opened its guards:
            // `crate::watch::writing`).
            return unsafe {
                NtWriteVirtualMemory(GetCurrentProcess(), at as _, from.cast(), n, &mut done) >= 0
            };
        }
        // SAFETY: the source is our mapped host copy; the kernel checks the
        // destination.
        unsafe { WriteProcessMemory(GetCurrentProcess(), at as _, from.cast(), n, &mut done) != 0 }
    };
    let all = |start: usize, len: usize| {
        if write(start, len) {
            return;
        }
        for_pieces(start, len, 64 << 10, |at, n| {
            if !write(at, n) {
                for_pieces(at, n, 4 << 10, |at, n| {
                    if write(at, n) {
                        return;
                    }
                    // The kernel's write (`VICTORY_SAFE_COPY=0`) fails where a
                    // refresh guarded the block again since the caller opened
                    // it; and any where the runtime was changing a mapping.
                    crate::watch::writing(at, n);
                    if !write(at, n) && !crate::watch::again_after_change(since, || write(at, n)) {
                        crate::watch::lost("a host copy's bytes", at, n);
                    }
                });
            }
        });
    };
    if len == 0 {
        return;
    }
    let _write_guard = crate::watch::our_write_guard(dst as usize, len);
    // Pages the runtime shows through its table (`crate::soft`): written
    // there (a page it does not show any more is left alone, as one that
    // is not mapped); the others as before.
    if crate::soft::through(dst as usize, src.cast_mut(), len, true, |at, _, n| {
        all(at, n);
        true
    })
    .is_some()
    {
        return;
    }
    all(dst as usize, len);
}

/// Calls `f` with the pieces of `[start, start + len)` cut at multiples of
/// `step`.
pub(super) fn for_pieces(start: usize, len: usize, step: usize, mut f: impl FnMut(usize, usize)) {
    let end = start + len;
    let mut at = start;
    while at < end {
        let next = ((at / step + 1) * step).min(end);
        f(at, next - at);
        at = next;
    }
}

/// A read-back buffer of a list's ([`Host::read_back_pooled`]): given back to
/// [`READ_BACKS`] when the list lets go of it, which it does once it has run
/// and its bytes went to the title (where the buffer was released before).
pub(crate) struct ReadBack {
    pub(super) buffer: Option<ID3D12Resource>,
    /// Its size class (a power of two); 0: not kept.
    pub(super) class: u64,
}

impl ReadBack {
    /// Classes kept: from 64 KiB to 16 MiB.
    pub(super) const LEAST: u64 = 64 << 10;
    pub(super) const MOST: u64 = 16 << 20;
    /// Kept at most, and bytes kept at most.
    pub(super) const KEPT: usize = 64;
    pub(super) const KEPT_BYTES: u64 = 64 << 20;
}

impl std::ops::Deref for ReadBack {
    type Target = ID3D12Resource;

    fn deref(&self) -> &ID3D12Resource {
        // (Taken out only when dropped.)
        self.buffer.as_ref().unwrap_or_else(|| unreachable!("a read-back buffer let go of"))
    }
}

impl Drop for ReadBack {
    fn drop(&mut self) {
        let Some(buffer) = self.buffer.take() else { return };
        if self.class == 0 {
            return;
        }
        let mut kept = READ_BACKS.lock().unwrap_or_else(|e| e.into_inner());
        let bytes: u64 = kept.iter().map(|k| k.0).sum();
        if kept.len() < Self::KEPT && bytes + self.class <= Self::KEPT_BYTES {
            kept.push((self.class, buffer));
        }
    }
}

/// Read-back buffers lists let go of, by size class, for the next to need one.
pub(super) static READ_BACKS: Mutex<Vec<(u64, ID3D12Resource)>> = Mutex::new(Vec::new());

/// Read backs given a buffer let go of before, and given one made, since the
/// start ([`Host::read_back_pooled`]).
pub(crate) static READ_BACK_COUNTS: [std::sync::atomic::AtomicU64; 2] = [const { std::sync::atomic::AtomicU64::new(0) }; 2];

impl Host {
    /// The queue everything of ours runs on, for a call that must go to it
    /// in order with the lists (`crate::tiles`: a texture's levels are
    /// given memory ahead of the list that uploads them).
    pub(crate) fn queue(&self) -> &ID3D12CommandQueue {
        &self.queue
    }

    /// [`Host::read_back_buffer`] of at least `size` bytes for a list's read
    /// back, given back for another when the list lets go of it
    /// ([`ReadBack`]; `VICTORY_READ_BACK_POOL`, on; `0`: made each time and
    /// released, as before).
    ///
    /// Made each time, the driver made the buffer resident there and then,
    /// waiting for the card's paging on the translating thread at the close
    /// of every list whose shaders wrote a texture copied back
    /// ([`crate::texback`]) and for every read back of the exposure metering:
    /// most of the translating threads' waits inside D3D12, 2.3 % of their
    /// wall time over the profile of play-20261127-152416, each at the end
    /// of a list the submitting thread may stand at. Made each time on the
    /// streaming path of 11:55 (`crate::soft::streaming_1155`), as then.
    pub(crate) fn read_back_pooled(&self, size: u64) -> Option<ReadBack> {
        if crate::soft::streaming_1155() {
            return self.read_back_buffer(size).map(|b| ReadBack { buffer: Some(b), class: 0 });
        }
        let class = size.max(1).next_power_of_two().max(ReadBack::LEAST);
        if class <= ReadBack::MOST {
            let mut kept = READ_BACKS.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(at) = kept.iter().position(|k| k.0 == class) {
                let (_, buffer) = kept.swap_remove(at);
                READ_BACK_COUNTS[0].fetch_add(1, Ordering::Relaxed);
                return Some(ReadBack { buffer: Some(buffer), class });
            }
        }
        READ_BACK_COUNTS[1].fetch_add(1, Ordering::Relaxed);
        let _made = crate::list::thin::timed(crate::list::thin::Cost::ReadBack);
        let buffer = self.read_back_buffer(class)?;
        Some(ReadBack { buffer: Some(buffer), class: if class <= ReadBack::MOST { class } else { 0 } })
    }

    /// A buffer in the upload heap, mapped for writing.
    /// A buffer of `size` bytes the card writes and we read (a read back),
    /// in the state copies into it need.
    #[track_caller]
    pub(crate) fn read_back_buffer(&self, size: u64) -> Option<ID3D12Resource> {
        let caller = std::panic::Location::caller();
        let heap = D3D12_HEAP_PROPERTIES {
            Type: D3D12_HEAP_TYPE_READBACK,
            ..Default::default()
        };
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
            Width: size.max(1),
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
            ..Default::default()
        };
        let mut buffer: Option<ID3D12Resource> = None;
        // SAFETY: plain creation of a read-back buffer.
        let made = unsafe {
            self.device.CreateCommittedResource(
                &heap,
                D3D12_HEAP_FLAG_NONE,
                &desc,
                D3D12_RESOURCE_STATE_COPY_DEST,
                None,
                &mut buffer,
            )
        };
        if made.is_ok()
            && let Some(b) = &buffer
        {
            crate::ledger::note(b, crate::ledger::slot_at("read-back buffers", caller, false), crate::ledger::buffer_bytes(size), || {
                format!("a read-back buffer of {} MB", size >> 20)
            });
        }
        match made {
            Ok(()) => buffer,
            Err(e) => {
                tracing::warn!(error = %e, size, "no read-back buffer");
                None
            }
        }
    }

    #[track_caller]
    pub(crate) fn upload_buffer(&self, size: u64) -> Option<(ID3D12Resource, *mut u8)> {
        self.upload_buffer_for(size, false, std::panic::Location::caller())
    }

    /// [`Host::upload_buffer`] that only lists recorded after it is made name:
    /// created resident (`D3D12_HEAP_FLAG_NONE`) without a synchronous
    /// `MakeResident` call, matching [`Host::later_shared_buffer`].
    #[track_caller]
    pub(crate) fn later_upload_buffer(&self, size: u64) -> Option<(ID3D12Resource, *mut u8)> {
        self.upload_buffer_for(size, true, std::panic::Location::caller())
    }

    fn upload_buffer_for(
        &self,
        size: u64,
        later: bool,
        caller: &'static std::panic::Location<'static>,
    ) -> Option<(ID3D12Resource, *mut u8)> {
        MADE[0].fetch_add(1, Ordering::Relaxed);
        MADE[1].fetch_add(size, Ordering::Relaxed);
        let heap = D3D12_HEAP_PROPERTIES {
            Type: D3D12_HEAP_TYPE_UPLOAD,
            ..Default::default()
        };
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
            Width: size.max(1),
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
            ..Default::default()
        };
        let mut buffer: Option<ID3D12Resource> = None;
        let mut data = std::ptr::null_mut();
        // SAFETY: plain creation and mapping of an upload buffer.
        let made = unsafe {
            self.device
                .CreateCommittedResource(
                    &heap,
                    if later { not_zeroed_flag(&self.device) } else { not_resident() },
                    &desc,
                    D3D12_RESOURCE_STATE_GENERIC_READ,
                    None,
                    &mut buffer,
                )
                .and_then(|()| {
                    let b = buffer.as_ref().ok_or_else(windows::core::Error::empty)?;
                    if !later {
                        resident_at(&self.device, b, caller)?;
                    }
                    b.Map(0, None, Some(&mut data))
                })
        };
        #[cfg(feature = "diagnostics")]
        if made.is_ok()
            && let Some(b) = &buffer
        {
            crate::book::made(b, || "an upload buffer".into());
        }
        if made.is_ok()
            && let Some(b) = &buffer
        {
            crate::ledger::note(b, crate::ledger::slot_at("upload buffers", caller, false), crate::ledger::buffer_bytes(size), || {
                format!("an upload buffer of {} MB", size >> 20)
            });
        }
        match made {
            Ok(()) => Some((buffer?, data.cast())),
            Err(e) => {
                crate::residency::allocation_error(&e);
                tracing::warn!(error = %e, size, "no upload buffer");
                None
            }
        }
    }
}

#[cfg(test)]
mod read_sparse_tests {
    use super::read_sparse;
    use windows_sys::Win32::System::Memory::{
        MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc, VirtualFree,
    };

    #[test]
    fn read_sparse_handles_uncommitted_and_committed_regions() {
        const PAGE: usize = 64 << 10;
        // SAFETY: reserve 3 contiguous 64 KiB pages, commit only the middle one.
        let base = unsafe { VirtualAlloc(std::ptr::null(), 3 * PAGE, MEM_RESERVE, PAGE_READWRITE) } as *mut u8;
        assert!(!base.is_null());
        let mid = unsafe { VirtualAlloc(base.add(PAGE).cast(), PAGE, MEM_COMMIT, PAGE_READWRITE) } as *mut u8;
        assert_eq!(mid, unsafe { base.add(PAGE) });
        unsafe { std::ptr::write_bytes(mid, 0x5A, PAGE) };

        let mut dst = vec![0xFFu8; 3 * PAGE];
        read_sparse(base.cast_const(), dst.as_mut_ptr(), dst.len(), false);

        assert!(dst[..PAGE].iter().all(|&b| b == 0), "leading hole must zero-fill");
        assert!(dst[PAGE..2 * PAGE].iter().all(|&b| b == 0x5A), "committed page must copy");
        assert!(dst[2 * PAGE..].iter().all(|&b| b == 0), "trailing hole must zero-fill");

        // SAFETY: releases our test reservation.
        unsafe { VirtualFree(base.cast(), 0, MEM_RELEASE) };
    }

    #[test]
    fn read_sparse_across_unallocated_gap_preserves_trailing_live_allocation() {
        const PAGE: usize = 64 << 10;
        // SAFETY: reserve 4 contiguous 64 KiB pages (untracked in `watch::REGIONS`, so
        // `query_region_addr` returns `None`) and commit only the trailing page so
        // `read_sparse` must advance past the gap rather than zeroing the entire tail.
        let base = unsafe { VirtualAlloc(std::ptr::null(), 4 * PAGE, MEM_RESERVE, PAGE_READWRITE) } as *mut u8;
        assert!(!base.is_null());
        let tail = unsafe { VirtualAlloc(base.add(3 * PAGE).cast(), PAGE, MEM_COMMIT, PAGE_READWRITE) } as *mut u8;
        assert_eq!(tail, unsafe { base.add(3 * PAGE) });
        unsafe { std::ptr::write_bytes(tail, 0xA7, PAGE) };

        let mut dst = vec![0xFFu8; 4 * PAGE];
        read_sparse(base.cast_const(), dst.as_mut_ptr(), dst.len(), false);
        assert!(dst[..3 * PAGE].iter().all(|&b| b == 0), "leading reserved gap zeroed");
        assert!(dst[3 * PAGE..].iter().all(|&b| b == 0xA7), "trailing committed tail copied");

        // SAFETY: releases test reservation.
        unsafe { VirtualFree(base.cast(), 0, MEM_RELEASE) };
    }
}

#[cfg(test)]
mod batch_e51_tests {
    use super::{Batch, DueSpan};
    use std::sync::Arc;

    struct SpanTex(usize, usize);

    impl DueSpan for SpanTex {
        fn due_title_span(&self) -> (usize, usize) {
            (self.0, self.1)
        }
    }

    #[test]
    fn title_written_range_invalidates_only_overlapping_texture_spans() {
        let mut batch = Batch::default();
        let a = Arc::new(SpanTex(0x10_0000, 0x11_0000));
        let b = Arc::new(SpanTex(0x20_0000, 0x21_0000));
        assert!(batch.texture_due(&a));
        assert!(batch.texture_due(&b));
        assert!(!batch.texture_due(&a));
        assert!(!batch.texture_due(&b));

        // Writing inside `a`'s span dirties only `a`, keeping disjoint `b` cached.
        batch.title_written_range(0x10_1000, 64);
        assert!(batch.texture_due(&a));
        assert!(!batch.texture_due(&b));
    }

    #[test]
    fn batch_fill_splits_and_copies_ranges_above_chunk_threshold() {
        const BYTES: usize = 600 * 1024;
        let src: Vec<u32> = (0..(BYTES / 4) as u32).map(|i| i.wrapping_mul(0x9E37_79B1) ^ 0x5A5A_A5A5).collect();
        let mut dst = vec![0u32; src.len()];

        let mut batch = Batch::default();
        batch.fills.push((dst.as_mut_ptr() as usize, src.as_ptr() as usize, BYTES));
        batch.fill();

        assert!(batch.fills.is_empty());
        assert_eq!(dst, src);
    }
}
