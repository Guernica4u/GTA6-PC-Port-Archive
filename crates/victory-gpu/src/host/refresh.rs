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

/// Since the last frame-rate line, [`Batch::title_written_range`]: the title
/// writes a submission's steps made, the runs each looked at, the pending
/// refreshes it enqueued (done before the write), the `ahead` entries it
/// invalidated, and the writes that fell back to scanning everything (the
/// submission's ranges were too large to index, or the write covered more
/// pages than the index is worth for). `VICTORY_REFRESH_RANGE_INDEX=0` keeps
/// every write on the scans, and the counts show that.
static RANGE_INDEX_STATS: [std::sync::atomic::AtomicU64; 5] = [const { std::sync::atomic::AtomicU64::new(0) }; 5];

/// The frame line's title-write range index line, and the reset of its counts;
/// printed only when a submission whose header was flushed since the last
/// frame line had a title write.
fn range_index_line() {
    let [writes, examined, enqueued, invalidated, fell_back] = [0, 1, 2, 3, 4].map(|i| RANGE_INDEX_STATS[i].swap(0, Ordering::Relaxed));
    if writes == 0 {
        return;
    }
    tracing::info!(
        target: victory_core::logging::STATS_TARGET,
        "title-write range index since the last frame line: {writes} writes; {examined} spans examined for them; {enqueued} runs enqueued (refreshed before the write); {invalidated} ahead entries invalidated; {fell_back} writes fell back to the scans (VICTORY_REFRESH_RANGE_INDEX={})",
        if range_index_on() { "on" } else { "off" },
    );
}

pub(super) fn refresh_diag_stats() -> ([u64; 2], [u64; 3]) {
    let stats = (
        [SPARSE_STATS[0].swap(0, Ordering::Relaxed), SPARSE_STATS[1].swap(0, Ordering::Relaxed)],
        [
            REFRESH_SPAN_STATS[0].swap(0, Ordering::Relaxed),
            REFRESH_SPAN_STATS[1].swap(0, Ordering::Relaxed),
            REFRESH_SPAN_STATS[2].swap(0, Ordering::Relaxed),
        ],
    );
    range_index_line();
    stats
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
#[derive(Default)]
pub(super) struct Batch {
    pub(super) refreshes: Vec<(std::sync::Arc<crate::shadow::Shadow>, usize, usize)>,
    /// Where each copy (by address) is in `refreshes`: the list that makes
    /// the heap's buffers ready adds some 4,100 copies, and searching them
    /// for every refresh of a submission was tens of millions of
    /// comparisons a frame.
    pub(super) index: ByCopy<usize>,
    /// Staging buffers (by address) refreshed since the last title write,
    /// or due to be.
    pub(super) textures: std::collections::HashSet<usize>,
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
    /// The submission's runs by the 64 KiB pages they cover, for
    /// [`Batch::title_written_range`] (`VICTORY_REFRESH_RANGE_INDEX`).
    pages: PageIndex,
    /// `pages` is not in step with `refreshes`/`ahead` and is made again from
    /// them before its next use (a flush that emptied the pending refreshes
    /// leaves `ahead` only).
    pages_stale: bool,
    /// The switch `pages` was last made for: a diagnostics A/B may change it
    /// while the title runs, and the index is then made again (or left).
    pages_wanted: bool,
    /// Pages and runs one title write looks up, kept from write to write: a
    /// submission may write title memory thousands of times.
    index_lookup: Vec<usize>,
    index_runs: Vec<IndexedRun>,
    /// [`RANGE_INDEX_STATS`] of this submission: title writes, runs examined,
    /// refreshes enqueued, `ahead` entries invalidated, writes fallen back to
    /// the scans. Added to the frame line's counts by [`Batch::flush`].
    index_stats: [u64; 5],
    /// For the tests: run one arm or the other of
    /// `VICTORY_REFRESH_RANGE_INDEX` whatever the process's environment says
    /// (edition 2024's `env::set_var` is `unsafe` and a test's write would race
    /// every other test's read).
    #[cfg(test)]
    pages_forced: Option<bool>,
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
    if longest_first_on() && refreshes.len() > 2 {
        refreshes.sort_by_key(|r| std::cmp::Reverse(r.2.saturating_sub(r.1)));
    }
}

/// Whether [`Batch::title_written_range`] finds the runs a title write affects
/// through the submission's page index ([`PageIndex`]) instead of walking
/// every pending refresh and every `ahead` entry
/// (`VICTORY_REFRESH_RANGE_INDEX`; on by default, `'0'` keeps the old scans,
/// unchanged, for an A/B).
fn range_index_on() -> bool {
    crate::toggled!("VICTORY_REFRESH_RANGE_INDEX")
}

/// [`range_index_on`] of a setting as [`crate::switch`] reads one: on unless
/// it is `0` (what `crate::toggled!` does for the switch, which the tests check
/// without touching the process's environment).
#[cfg(test)]
fn range_index_enabled(setting: Option<&std::ffi::OsStr>) -> bool {
    setting.is_none_or(|value| value != "0")
}

/// The page the index cuts title memory into: the same 64 KiB page the writes'
/// physical aliases are looked at by.
const INDEX_PAGE: usize = 64 << 10;

/// Rows one submission's index may hold: 64 KiB pages of its runs' ranges, one
/// per run covering the page. A submission whose ranges cover more (some 4 GiB
/// here) is not indexed and keeps the old scans: an entry for every page of it
/// would cost more to keep than the scans it removes, which is what the
/// proposal's deciding test asks to compare.
const INDEX_MOST_ROWS: usize = 1 << 16;

/// Pages one title write may look up in the index before the scans are the
/// cheaper way to find its runs.
const INDEX_MOST_LOOKUP: usize = 4096;

/// Calls `f` with each 64 KiB page `[from, to)` covers.
fn for_index_pages(from: usize, to: usize, mut f: impl FnMut(usize)) {
    if to <= from {
        return;
    }
    let last = (to - 1) & !(INDEX_PAGE - 1);
    let mut page = from & !(INDEX_PAGE - 1);
    loop {
        f(page);
        if page >= last {
            return;
        }
        page = page.saturating_add(INDEX_PAGE);
    }
}

/// Whether `[from, to)` overlaps the title memory `[dst, end)` a step writes,
/// or one of the 64 KiB pages `aliases` names (the physical aliases of the
/// pages of `[dst, end)` the runtime shows elsewhere too).
fn write_overlaps(from: usize, to: usize, dst: usize, end: usize, aliases: &[usize]) -> bool {
    if from < end && dst < to {
        return true;
    }
    aliases.iter().any(|&other| from < other.saturating_add(INDEX_PAGE) && other < to)
}

/// One run of a submission's refreshes the page index knows, by its shadow's
/// address: `Batch::refreshes` holds its range (and its place in `Batch::index`)
/// when `ahead` is false, `Batch::ahead` when it is true.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct IndexedRun {
    key: usize,
    ahead: bool,
}

/// A submission's runs by the 64 KiB pages they cover, for
/// [`Batch::title_written_range`] to find the runs a title write affects
/// without walking every pending refresh and every `ahead` entry.
///
/// An entry stays valid while the run it names is still in `Batch::refreshes`
/// or `Batch::ahead` at the range it was put in, so every place that adds,
/// extends or drops such a run keeps this in step: `Batch::add` (and its
/// extension of a run already pending), `Batch::flush_one` (a shader write's
/// flush), `Batch::note_ahead` (the front's `ahead` entries) and
/// `Batch::title_written_range` itself. A flush that empties the pending
/// refreshes marks the pages stale ([`Batch::pages_stale`]) instead of walking
/// them; they are made again from what is left (`ahead`) before the next use.
///
/// A write served by the scans (the switch off, or a fallback) leaves its
/// pages naming runs that are gone; that is safe, because a lookup reads the
/// run again from `refreshes`/`ahead` and checks the range then, so a stale
/// page can only cost a lookup, never enqueue the wrong run.
#[derive(Default)]
struct PageIndex {
    pages: ByCopy<Vec<IndexedRun>>,
    /// Page entries in `pages`, one per page a run covers.
    rows: usize,
    /// The submission's ranges did not fit ([`INDEX_MOST_ROWS`]): it is not
    /// indexed any more and the old scans are used.
    overflowed: bool,
}

impl PageIndex {
    fn reset(&mut self) {
        self.pages.clear();
        self.rows = 0;
        self.overflowed = false;
    }

    /// Notes `[from, to)` of `key` (`ahead` as [`IndexedRun`]). Drops the whole
    /// index, once, when it would hold more rows than [`INDEX_MOST_ROWS`].
    fn insert(&mut self, key: usize, from: usize, to: usize, ahead: bool) {
        if self.overflowed || to <= from {
            return;
        }
        let run = IndexedRun { key, ahead };
        let mut rows = 0usize;
        for_index_pages(from, to, |page| {
            self.pages.entry(page).or_default().push(run);
            rows += 1;
        });
        self.rows += rows;
        if self.rows > INDEX_MOST_ROWS {
            self.reset();
            self.overflowed = true;
        }
    }

    /// Forgets `[from, to)` of `key` (`ahead` as in [`PageIndex::insert`]): a
    /// no-op for a run the index does not hold (it was never added, or it
    /// overflowed). Empty page rows are kept: a write may put another run
    /// there, and a lookup over an empty row is a load.
    fn remove(&mut self, key: usize, from: usize, to: usize, ahead: bool) {
        if self.overflowed || to <= from {
            return;
        }
        let run = IndexedRun { key, ahead };
        for_index_pages(from, to, |page| {
            let Some(row) = self.pages.get_mut(&page) else { return };
            let Some(at) = row.iter().position(|&r| r == run) else { return };
            row.swap_remove(at);
            self.rows = self.rows.saturating_sub(1);
        });
    }

    /// The runs the page `page` names, if any.
    fn on(&self, page: usize) -> &[IndexedRun] {
        self.pages.get(&page).map(Vec::as_slice).unwrap_or_default()
    }
}

impl Batch {
    pub(super) fn add(&mut self, shadow: &std::sync::Arc<crate::shadow::Shadow>, address: usize, len: usize) {
        let end = address + len;
        let key = std::sync::Arc::as_ptr(shadow) as usize;
        if self.ahead.get(&key).is_some_and(|&(from, to)| from <= address && end <= to) {
            return;
        }
        // Maintained only while the index answers the writes
        // (`VICTORY_REFRESH_RANGE_INDEX`, and not past `INDEX_MOST_ROWS`).
        let indexed = self.pages_ready();
        match self.index.get(&key) {
            Some(&at) => {
                let (from, to) = (self.refreshes[at].1.min(address), self.refreshes[at].2.max(end));
                if indexed {
                    self.pages.remove(key, self.refreshes[at].1, self.refreshes[at].2, false);
                    self.pages.insert(key, from, to, false);
                }
                let r = &mut self.refreshes[at];
                (r.1, r.2) = (from, to);
            }
            None => {
                self.index.insert(key, self.refreshes.len());
                self.refreshes.push((shadow.clone(), address, end));
                if indexed {
                    self.pages.insert(key, address, end, false);
                }
            }
        }
    }

    /// Before shaders are given a range of `shadow`'s copy: its pending
    /// refresh is done, the others stay pending.
    pub(super) fn flush_one(&mut self, shadow: &std::sync::Arc<crate::shadow::Shadow>) {
        let key = std::sync::Arc::as_ptr(shadow) as usize;
        let indexed = self.pages_ready();
        // From here on it is refreshed around what the shaders write. (What
        // is in front of all the steps was, up to here.)
        if !self.front
            && let Some((from, to)) = self.ahead.remove(&key)
            && indexed
        {
            self.pages.remove(key, from, to, true);
        }
        let Some(at) = self.index.remove(&key) else {
            return;
        };
        let (shadow, from, to) = self.refreshes.swap_remove(at);
        if indexed {
            self.pages.remove(key, from, to, false);
        }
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
        let started = std::time::Instant::now();
        let _one = crate::timeline::span("a copy's refresh");
        let copied = shadow.update(from, to - from);
        let us = started.elapsed().as_micros() as u64;
        #[cfg(feature = "diagnostics")]
        crate::copystat::range(from, to - from, us, 0);
        PREPARING[0].fetch_add(us, Ordering::Relaxed);
        PREPARING[1].fetch_add(copied as u64, Ordering::Relaxed);
    }

    /// Whether `staging` is still to be refreshed in this submission (and
    /// notes it refreshed).
    pub(super) fn texture_due<T>(&mut self, staging: &std::sync::Arc<T>) -> bool {
        self.textures.insert(std::sync::Arc::as_ptr(staging) as *const () as usize)
    }

    /// Whether the page index is to be used ([`range_index_on`], or the arm a
    /// test forces).
    fn switch_on(&self) -> bool {
        #[cfg(test)]
        if let Some(on) = self.pages_forced {
            return on;
        }
        range_index_on()
    }

    /// Whether the page index may answer a title write, made current first: it
    /// follows the switch ([`Batch::switch_on`]; a diagnostics A/B may change
    /// it while the title runs) and is made again from `refreshes` and `ahead`
    /// when a flush left it stale. `false` means the old scans are to be used.
    fn pages_ready(&mut self) -> bool {
        let on = self.switch_on();
        if on != self.pages_wanted {
            self.pages_wanted = on;
            self.pages.reset();
            self.pages_stale = true;
        }
        if !on || self.pages.overflowed {
            return false;
        }
        if self.pages_stale {
            self.pages_stale = false;
            for at in 0..self.refreshes.len() {
                let key = std::sync::Arc::as_ptr(&self.refreshes[at].0) as usize;
                let (from, to) = (self.refreshes[at].1, self.refreshes[at].2);
                self.pages.insert(key, from, to, false);
                if self.pages.overflowed {
                    return false;
                }
            }
            for (&key, &(from, to)) in self.ahead.iter() {
                self.pages.insert(key, from, to, true);
                if self.pages.overflowed {
                    return false;
                }
            }
        }
        !self.pages.overflowed
    }

    /// Notes that `[from, to)` of `shadow` is brought up to date in front: an
    /// `ahead` entry (and its pages in the index, when it answers). The index
    /// is made current before the entry is put in it, so a rebuilt page of
    /// this entry is not left behind by the rebuild and then named again here.
    fn note_ahead(&mut self, shadow: &std::sync::Arc<crate::shadow::Shadow>, from: usize, to: usize) {
        let key = std::sync::Arc::as_ptr(shadow) as usize;
        let indexed = self.pages_ready();
        if indexed && let Some(&(was_from, was_to)) = self.ahead.get(&key) {
            self.pages.remove(key, was_from, was_to, true);
        }
        self.ahead.insert(key, (from, to));
        if indexed {
            self.pages.insert(key, from, to, true);
        }
    }

    /// Before a step that writes title memory in `[dst, dst + len)` (`Step::Copy`,
    /// `Step::Placed`): flushes only pending refreshes overlapping `[dst, dst + len)`
    /// (or any physical alias of those 64 KiB pages) and invalidates only
    /// overlapping entries of `self.ahead`, instead of wiping the whole
    /// submission's `ahead` table and forcing thousands of unrelated no-op
    /// refreshes.
    ///
    /// `VICTORY_REFRESH_RANGE_INDEX` (on by default) finds those runs in the
    /// submission's page index, touching only the runs on the written pages and
    /// their aliases; `'0'` walks all of them, as before.
    pub(super) fn title_written_range(&mut self, dst: usize, len: usize) {
        self.textures.clear();
        self.title_wrote_since_turn = true;
        if len == 0 {
            return;
        }
        let end = dst.saturating_add(len);
        // Gather physical aliases (if any) of 64 KiB pages touched by [dst, end).
        let mut alias_pages = Vec::new();
        let mut alias_others = Vec::new();
        crate::inplace::shown_elsewhere_into(dst, end, |_| true, &mut alias_pages, &mut alias_others);
        self.index_stats[0] = self.index_stats[0].saturating_add(1);
        let index = self.switch_on();
        self.title_written_range_with(dst, end, &alias_others, index);
    }

    /// [`Batch::title_written_range`]'s body, with the arm chosen (`index`:
    /// find the runs in the page index; else scan them all), so that both are
    /// tested without touching the process's environment.
    fn title_written_range_with(&mut self, dst: usize, end: usize, alias_others: &[usize], index: bool) -> bool {
        if index && self.title_written_indexed(dst, end, alias_others) {
            return true;
        }
        if index {
            self.index_stats[4] = self.index_stats[4].saturating_add(1);
        }
        self.title_written_scanned(dst, end, alias_others);
        false
    }

    /// [`Batch::title_written_range`] through the scans: every pending refresh
    /// and every `ahead` entry is looked at (`VICTORY_REFRESH_RANGE_INDEX=0`,
    /// and the fallback when the index cannot answer).
    fn title_written_scanned(&mut self, dst: usize, end: usize, alias_others: &[usize]) {
        let overlaps_any = |from: usize, to: usize| write_overlaps(from, to, dst, end, alias_others);
        let before = (self.refreshes.len(), self.ahead.len());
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
        // Invalidate only `ahead` entries that overlap the written range or its aliases.
        self.ahead.retain(|_, &mut (from, to)| !overlaps_any(from, to));
        self.index_stats[1] = self.index_stats[1].saturating_add((before.0 + before.1) as u64);
        self.index_stats[2] = self.index_stats[2].saturating_add((before.0 - self.refreshes.len()) as u64);
        self.index_stats[3] = self.index_stats[3].saturating_add((before.1 - self.ahead.len()) as u64);
    }

    /// [`Batch::title_written_range`] through the page index: only the runs the
    /// written pages (and the pages of their physical aliases) name are
    /// looked at. `false` when the index cannot answer (the switch is off, a
    /// submission's ranges overflowed it, or the write covers so many pages
    /// that the scans are cheaper): the caller then scans.
    fn title_written_indexed(&mut self, dst: usize, end: usize, alias_others: &[usize]) -> bool {
        if !self.pages_ready() {
            return false;
        }
        self.index_lookup.clear();
        for_index_pages(dst, end, |page| self.index_lookup.push(page));
        for &other in alias_others {
            if self.index_lookup.len() > INDEX_MOST_LOOKUP {
                break;
            }
            for_index_pages(other, other.saturating_add(INDEX_PAGE), |page| self.index_lookup.push(page));
        }
        if self.index_lookup.len() > INDEX_MOST_LOOKUP {
            return false;
        }
        self.index_runs.clear();
        for &page in &self.index_lookup {
            self.index_runs.extend_from_slice(self.pages.on(page));
        }
        // A run covering several written pages is named once for each.
        self.index_runs.sort_unstable_by_key(|run| (run.key, run.ahead));
        self.index_runs.dedup_by_key(|run| (run.key, run.ahead));
        let mut hit = Vec::new();
        let mut examined = 0u64;
        let mut invalidated = 0u64;
        // (The runs are `Copy`: the loop does not hold the index's borrow.)
        let runs = std::mem::take(&mut self.index_runs);
        for run in &runs {
            examined += 1;
            if run.ahead {
                if let Some(&(from, to)) = self.ahead.get(&run.key)
                    && write_overlaps(from, to, dst, end, alias_others)
                {
                    self.ahead.remove(&run.key);
                    self.pages.remove(run.key, from, to, true);
                    invalidated += 1;
                }
                continue;
            }
            let Some(&at) = self.index.get(&run.key) else { continue };
            let (from, to) = (self.refreshes[at].1, self.refreshes[at].2);
            if !write_overlaps(from, to, dst, end, alias_others) {
                continue;
            }
            let entry = self.refreshes.swap_remove(at);
            self.index.remove(&run.key);
            if let Some(moved) = self.refreshes.get(at) {
                self.index.insert(std::sync::Arc::as_ptr(&moved.0) as usize, at);
            }
            self.pages.remove(run.key, from, to, false);
            hit.push(entry);
        }
        self.index_runs = runs;
        self.index_stats[1] = self.index_stats[1].saturating_add(examined);
        self.index_stats[2] = self.index_stats[2].saturating_add(hit.len() as u64);
        self.index_stats[3] = self.index_stats[3].saturating_add(invalidated);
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
        true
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
            let spans = join_fronts(&fronts, parts);
            #[cfg(feature = "diagnostics")]
            planned();
            self.refresh_spans(spans, due, planning);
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
                let front = d.front.to_front(&d.copies, textures);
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
            let spans = join_fronts(&fronts, parts);
            #[cfg(feature = "diagnostics")]
            planned();
            self.refresh_spans(spans, due, planning);
            return;
        }
        let mut copies: ByCopy<std::sync::Arc<crate::shadow::Shadow>> = ByCopy::default();
        let mut touches = Vec::new();
        for (n, list) in runs.iter().enumerate() {
            if parts.contains(&n) {
                touches.push(Touch::Part);
            }
            let mut last = 0;
            for step in &list.deferred().copies {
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
        self.refresh_spans(spans, due, planning);
    }

    /// The rest of [`Batch::refresh_front`]: `spans` brought up to date in
    /// front, and the textures `due`.
    pub(super) fn refresh_spans(
        &mut self,
        spans: Vec<(std::sync::Arc<crate::shadow::Shadow>, usize, usize)>,
        due: Vec<std::sync::Arc<crate::texture::Staging>>,
        planning: crate::timeline::Span,
    ) {
        planning.end();
        self.front = true;
        for (shadow, from, to) in &spans {
            self.note_ahead(shadow, *from, *to);
        }
        // Lock-free fast-filter BEFORE ask_ahead, sorting, or waking worker
        // threads: drops ~80%+ of no-op refreshes in ~0.1 ms, and marks spans
        // where `nothing_new_quick` already returned `Some(false)` so worker
        // threads skip redundant second `nothing_new()` calls.
        #[cfg(feature = "diagnostics")]
        let all_before_fast = spans.len();
        let mut work: Vec<(std::sync::Arc<crate::shadow::Shadow>, usize, usize, bool)> = Vec::with_capacity(spans.len());
        for (shadow, from, to) in spans {
            match shadow.nothing_new_fast_state(from, to - from) {
                Some(true) => {}
                Some(false) => work.push((shadow, from, to, false)),
                None => work.push((shadow, from, to, true)),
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
        let started = std::time::Instant::now();
        let before = [0, 2].map(|i| PREPARING[i].load(Ordering::Relaxed));
        // Coalesce soft-page alias guarding before `!many` filtering, `ask_ahead`,
        // sorting, or waking refresh workers, then re-cull spans whose soft
        // pages were just settled with no new writes.
        let _soft_preguarded = if !work.is_empty() {
            let sr: Vec<(usize, usize)> = work.iter().filter(|r| crate::soft::any(r.1, r.2)).map(|r| (r.1, r.2)).collect();
            if !sr.is_empty() {
                let guard = crate::soft::guard_views_ranges_scoped(&sr);
                #[cfg(feature = "diagnostics")]
                let before_recull = work.len();
                work.retain(|(shadow, from, to, _)| !shadow.nothing_new_fast(*from, *to - *from));
                #[cfg(feature = "diagnostics")]
                FLUSHES[2].fetch_add((before_recull - work.len()) as u64, Ordering::Relaxed);
                if work.is_empty() && due.is_empty() {
                    let took = started.elapsed().as_micros() as u64;
                    PREPARING[0].fetch_add(took, Ordering::Relaxed);
                    #[cfg(feature = "diagnostics")]
                    SPLIT[6].fetch_add(started.elapsed().as_nanos() as u64, Ordering::Relaxed);
                    return;
                }
                Some(guard)
            } else {
                None
            }
        } else {
            None
        };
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
                let took = started.elapsed().as_micros() as u64;
                PREPARING[0].fetch_add(took, Ordering::Relaxed);
                #[cfg(feature = "diagnostics")]
                SPLIT[6].fetch_add(started.elapsed().as_nanos() as u64, Ordering::Relaxed);
                return;
            }
        }
        let ahead = work.len() > 1 && !crate::watch::once_kept();
        if ahead {
            let ranges: Vec<(usize, usize)> = work.iter().filter(|r| r.0.asked_ahead()).map(|r| (r.1, r.2)).collect();
            crate::watch::ask_ahead(&ranges);
        }
        let _soft_preguarded = if work.len() > 1 {
            let sr: Vec<(usize, usize)> = work.iter().filter(|r| crate::soft::any(r.1, r.2)).map(|r| (r.1, r.2)).collect();
            (!sr.is_empty()).then(|| crate::soft::guard_views_ranges_scoped(&sr))
        } else {
            None
        };
        #[cfg(feature = "diagnostics")]
        FLUSHES[3].fetch_add(work.len() as u64, Ordering::Relaxed);
        if longest_first_on() && work.len() > 2 {
            work.sort_by_key(|r| std::cmp::Reverse(r.2.saturating_sub(r.1)));
        }
        // Dominant multi-megabyte spans (sorted `longest_first`) would otherwise
        // run on one worker inside `refresh_each` (`IN_WIDE=true` blocks
        // `Shadow::take_all` fan-out), straggling while other workers sit idle.
        // Fan out up to 2 dominant spans before `refresh_each` when either there
        // are fewer work items than threads or a single `>= 4 MiB` span exceeds
        // an equal share of the flush's bytes.
        let threads = crate::shadow::wide_threads_count() + 1;
        let total_bytes: usize = work.iter().map(|(_, from, to, _)| to.saturating_sub(*from)).sum();
        let share = (total_bytes / threads.max(1)).max(4 << 20);
        let underfilled = work.len() + due.len() < threads;
        let min_fanout = if underfilled { 2 << 20 } else { share };
        let big = work
            .iter()
            .take(2)
            .take_while(|(_, from, to, _)| to.saturating_sub(*from) >= min_fanout)
            .count();
        let max_span_ns = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
        for (shadow, from, to, check_per_page) in work.drain(..big) {
            let t0 = std::time::Instant::now();
            if many && check_per_page && shadow.nothing_new(from, to - from) {
                #[cfg(feature = "diagnostics")]
                FLUSHES[2].fetch_add(1, Ordering::Relaxed);
                continue;
            }
            Self::update(&shadow, from, to);
            max_span_ns.fetch_max(t0.elapsed().as_nanos() as u64, Ordering::Relaxed);
        }
        if !work.is_empty() || !due.is_empty() {
            let max_span_seen = max_span_ns.clone();
            refresh_each(work.len() + due.len(), move |i| {
                let t0 = std::time::Instant::now();
                // The textures first: they are the longer pieces.
                if let Some(i) = i.checked_sub(due.len()) {
                    let (shadow, from, to, check_per_page) = &work[i];
                    if many && *check_per_page && shadow.nothing_new(*from, *to - *from) {
                        #[cfg(feature = "diagnostics")]
                        FLUSHES[2].fetch_add(1, Ordering::Relaxed);
                        return;
                    }
                    Self::update(shadow, *from, *to);
                } else {
                    due[i].refresh();
                }
                max_span_seen.fetch_max(t0.elapsed().as_nanos() as u64, Ordering::Relaxed);
            });
        }
        REFRESH_SPAN_STATS[0].fetch_add(started.elapsed().as_nanos() as u64, Ordering::Relaxed);
        REFRESH_SPAN_STATS[1].fetch_add(max_span_ns.load(Ordering::Relaxed), Ordering::Relaxed);
        REFRESH_SPAN_STATS[2].fetch_add(1, Ordering::Relaxed);
        if ahead {
            crate::watch::ask_ahead_done();
        }
        // The time counted is the time it took, not the threads' sum.
        let took = started.elapsed().as_micros() as u64;
        let summed = [0, 2].map(|i| PREPARING[i].load(Ordering::Relaxed)).iter().zip(before).map(|(now, was)| now.saturating_sub(was)).collect::<Vec<_>>();
        PREPARING[2].fetch_sub(summed[1], Ordering::Relaxed);
        PREPARING[0].fetch_sub(summed[0], Ordering::Relaxed);
        PREPARING[0].fetch_add(took, Ordering::Relaxed);
        #[cfg(feature = "diagnostics")]
        SPLIT[6].fetch_add(started.elapsed().as_nanos() as u64, Ordering::Relaxed);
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
            self.note_ahead(shadow, *from, *to);
        }
        #[cfg(feature = "diagnostics")]
        SPLIT[16].fetch_add(planning.elapsed().as_nanos() as u64, Ordering::Relaxed);
        #[cfg(feature = "diagnostics")]
        let began = std::time::Instant::now();
        let started = std::time::Instant::now();
        let before = PREPARING[0].load(Ordering::Relaxed);
        due.retain(|(shadow, from, to)| !shadow.nothing_new_fast(*from, *to - *from));
        let _soft_preguarded = if !due.is_empty() {
            let sr: Vec<(usize, usize)> = due.iter().filter(|r| crate::soft::any(r.1, r.2)).map(|r| (r.1, r.2)).collect();
            if !sr.is_empty() {
                let guard = crate::soft::guard_views_ranges_scoped(&sr);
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
            const BIG_FANOUT: usize = 4 << 20;
            let big = due
                .iter()
                .take(2)
                .take_while(|(_, from, to)| to.saturating_sub(*from) >= BIG_FANOUT)
                .count();
            for (shadow, from, to) in due.drain(..big) {
                if !shadow.nothing_new(from, to - from) {
                    Self::update(&shadow, from, to);
                }
            }
            if !due.is_empty() {
                refresh_each(due.len(), move |i| {
                    let (shadow, from, to) = &due[i];
                    if !shadow.nothing_new(*from, *to - *from) {
                        Self::update(shadow, *from, *to);
                    }
                });
            }
        }
        // The time counted is the time it took, not the threads' sum.
        let summed = PREPARING[0].load(Ordering::Relaxed).saturating_sub(before);
        PREPARING[0].fetch_sub(summed.saturating_sub(started.elapsed().as_micros() as u64), Ordering::Relaxed);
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
        let started = std::time::Instant::now();
        if self.fills.len() < FEW {
            for (dst, src, len) in self.fills.drain(..) {
                copy_mapped(dst as *mut u8, src as *const u8, len, false);
            }
        } else {
            let fills = std::mem::take(&mut self.fills);
            crate::shadow::wide_each(fills.len().div_ceil(PART), move |i| {
                for &(dst, src, len) in fills.iter().skip(i * PART).take(PART) {
                    copy_mapped(dst as *mut u8, src as *const u8, len, false);
                }
            });
        }
        let took = started.elapsed();
        PREPARING[0].fetch_add(took.as_micros() as u64, Ordering::Relaxed);
        #[cfg(feature = "diagnostics")]
        SPLIT[7].fetch_add(took.as_nanos() as u64, Ordering::Relaxed);
    }

    /// The textures due are brought up to date.
    pub(super) fn refresh_textures(&mut self) {
        if self.due.len() < 2 || !wide_textures() {
            self.due.drain(..).for_each(|staging| staging.refresh());
            return;
        }
        let _textures = crate::timeline::span("textures brought up to date");
        // The time counted is the time it took, not the threads' sum.
        let started = std::time::Instant::now();
        let before = PREPARING[2].load(Ordering::Relaxed);
        let due = std::mem::take(&mut self.due);
        crate::shadow::wide_each(due.len(), move |i| due[i].refresh());
        let summed = PREPARING[2].load(Ordering::Relaxed).saturating_sub(before);
        PREPARING[2].fetch_sub(summed.saturating_sub(started.elapsed().as_micros() as u64), Ordering::Relaxed);
    }

    pub(super) fn flush(&mut self) {
        // The frame line's counts of what the title writes found
        // (`VICTORY_REFRESH_RANGE_INDEX`): this is the submission's end.
        if self.index_stats.iter().any(|&n| n != 0) {
            for (i, &n) in self.index_stats.iter().enumerate() {
                RANGE_INDEX_STATS[i].fetch_add(n, Ordering::Relaxed);
            }
            self.index_stats = [0; 5];
        }
        self.refresh_textures();
        self.index.clear();
        // The pending refreshes go with `flush_all`; the `ahead` entries stay,
        // so the pages are made again from them before the index next answers.
        self.pages.reset();
        self.pages_stale = !self.ahead.is_empty();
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
        let _soft_preguarded = if light {
            let started = std::time::Instant::now();
            #[cfg(feature = "diagnostics")]
            let all = self.refreshes.len();
            self.refreshes.retain(|(shadow, from, to)| !shadow.nothing_new_fast(*from, *to - *from));
            PREPARING[0].fetch_add(started.elapsed().as_micros() as u64, Ordering::Relaxed);
            #[cfg(feature = "diagnostics")]
            FLUSHES[2].fetch_add((all - self.refreshes.len()) as u64, Ordering::Relaxed);
            if self.refreshes.is_empty() {
                return;
            }
            let sr: Vec<(usize, usize)> = self
                .refreshes
                .iter()
                .filter(|r| crate::soft::any(r.1, r.2))
                .map(|r| (r.1, r.2))
                .collect();
            if !sr.is_empty() {
                let recull_started = std::time::Instant::now();
                let guard = crate::soft::guard_views_ranges_scoped(&sr);
                #[cfg(feature = "diagnostics")]
                let before_recull = self.refreshes.len();
                self.refreshes
                    .retain(|(shadow, from, to)| !shadow.nothing_new_fast(*from, *to - *from));
                PREPARING[0].fetch_add(recull_started.elapsed().as_micros() as u64, Ordering::Relaxed);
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
        let beside = light && crate::watch::port_guard_plan() && wide_refresh() && self.refreshes.len() >= 4;
        if light && self.refreshes.len() <= FEW && !beside {
            let started = std::time::Instant::now();
            #[cfg(feature = "diagnostics")]
            let all = self.refreshes.len();
            self.refreshes.retain(|(shadow, from, to)| !shadow.nothing_new(*from, *to - *from));
            PREPARING[0].fetch_add(started.elapsed().as_micros() as u64, Ordering::Relaxed);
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
            let started = std::time::Instant::now();
            let ranges: Vec<(usize, usize)> = self
                .refreshes
                .iter()
                .filter(|r| r.0.asked_ahead())
                .map(|r| (r.1, r.2))
                .collect();
            crate::watch::ask_ahead(&ranges);
            PREPARING[0].fetch_add(started.elapsed().as_micros() as u64, Ordering::Relaxed);
        }
        if wide_refresh() && self.refreshes.len() >= 4 {
            // Each copy on its own, several at a time: a copy's refresh
            // writes that copy and reads title memory, nothing of another's.
            // The time counted is the time it took, not the threads' sum.
            let started = std::time::Instant::now();
            let before = PREPARING[0].load(Ordering::Relaxed);
            #[cfg(feature = "diagnostics")]
            FLUSHES[3].fetch_add(self.refreshes.len() as u64, Ordering::Relaxed);
            if light {
                // A number to a free thread, not a job to each copy.
                let mut refreshes = std::mem::take(&mut self.refreshes);
                longest_first(&mut refreshes);
                // Leading multi-megabyte refreshes (the big heaps, sorted
                // longest_first) would otherwise run on a single thread inside
                // `refresh_each` (`IN_WIDE=true` blocks `Shadow::take_all`
                // fan-out), straggling for 3-4 ms while the other threads sit
                // idle. Run up to 2 huge ones first with `IN_WIDE=false` so
                // `take_all` spreads their 128 KiB runs across all threads.
                const BIG_FANOUT: usize = 4 << 20;
                let total = refreshes.len();
                let big = refreshes
                    .iter()
                    .take(2)
                    .take_while(|(_, from, to)| to.saturating_sub(*from) >= BIG_FANOUT)
                    .count();
                for (shadow, from, to) in refreshes.drain(..big) {
                    if (total > FEW || beside) && shadow.nothing_new(from, to - from) {
                        #[cfg(feature = "diagnostics")]
                        FLUSHES[2].fetch_add(1, Ordering::Relaxed);
                        continue;
                    }
                    Self::update(&shadow, from, to);
                }
                if !refreshes.is_empty() {
                    refresh_each(refreshes.len(), move |i| {
                        let (shadow, from, to) = &refreshes[i];
                        if (total > FEW || beside) && shadow.nothing_new(*from, *to - *from) {
                            #[cfg(feature = "diagnostics")]
                            FLUSHES[2].fetch_add(1, Ordering::Relaxed);
                            return;
                        }
                        Self::update(shadow, *from, *to);
                    });
                }
            } else {
                let jobs: Vec<Box<dyn FnOnce() + Send>> = self
                    .refreshes
                    .drain(..)
                    .map(|(shadow, from, to)| Box::new(move || Self::update(&shadow, from, to)) as Box<dyn FnOnce() + Send>)
                    .collect();
                crate::shadow::wide_run(jobs);
            }
            let summed = PREPARING[0].load(Ordering::Relaxed).saturating_sub(before);
            PREPARING[0].fetch_sub(summed.saturating_sub(started.elapsed().as_micros() as u64), Ordering::Relaxed);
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
    // (A title destination that is away only while the runtime changes a
    // mapping beside it is written when that is done.)
    let whole = read(src, dst, len) || title_dst && crate::watch::again_after_change(since, || read(src, dst, len));
    #[cfg(feature = "diagnostics")]
    crate::copystat::add(crate::copystat::C::MoveUs, moved.elapsed().as_micros() as u64);
    if whole {
        return true;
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
        read_sparse(src, dst, len);
    } else {
        read_pieces(src, dst, len);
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
pub(super) fn read_sparse(src: *const u8, dst: *mut u8, len: usize) {
    use windows_sys::Win32::System::Memory::{
        MEM_COMMIT, MEMORY_BASIC_INFORMATION, PAGE_NOACCESS, VirtualQuery,
    };
    let mut offset = 0;
    while offset < len {
        let at = src.wrapping_add(offset);
        let to = dst.wrapping_add(offset);
        let remaining = len - offset;
        let at_usize = at as usize;
        // Fast O(log V) VAD lookup (~1 us) avoids `VirtualQuery`'s full PTE walk
        // (1-2 ms per call in the title's 24 GiB graphics pools) for placeholders,
        // wholly-uncommitted or wholly-committed private VADs, and mapped views.
        if let Some(region) = crate::watch::query_region_addr(at_usize) {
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
                                    read_pieces(piece as *const u8, into, k);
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
                    if !read(at, to, n) {
                        read_pieces(at, to, n);
                    }
                    offset += n;
                    continue;
                }
            }
        }
        // SAFETY: the query inspects an address and fills a local structure.
        let mut info: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
        let size = unsafe { VirtualQuery(at.cast(), &mut info, size_of_val(&info)) };
        let n = (info.BaseAddress as usize).saturating_add(info.RegionSize)
            .saturating_sub(at as usize).min(remaining);
        if size != size_of_val(&info) || n == 0 {
            read_pieces(at, to, remaining);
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
                        read_pieces(piece as *const u8, into, k);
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
            read_pieces(at, to, n);
        }
        offset += n;
    }
}

pub(super) fn read_pieces(src: *const u8, dst: *mut u8, len: usize) {
    // Something is unmapped: page by page (64 KiB, then 4 KiB in a piece
    // that fails), zeros for what cannot be read.
    for_pieces(src as usize, len, 64 << 10, |at, n| {
        let to = dst.wrapping_add(at - src as usize);
        if !read(at as *const u8, to, n) {
            for_pieces(at, n, 4 << 10, |at, n| {
                let to = dst.wrapping_add(at - src as usize);
                if !read(at as *const u8, to, n) {
                    #[cfg(feature = "diagnostics")]
                    crate::copystat::add(crate::copystat::C::Unmapped, n as u64);
                    zero(to, n);
                }
            });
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
        let caller = std::panic::Location::caller();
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
                    not_resident(),
                    &desc,
                    D3D12_RESOURCE_STATE_GENERIC_READ,
                    None,
                    &mut buffer,
                )
                .and_then(|()| {
                    let b = buffer.as_ref().ok_or_else(windows::core::Error::empty)?;
                    resident(&self.device, b)?;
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
        read_sparse(base.cast_const(), dst.as_mut_ptr(), dst.len());

        assert!(dst[..PAGE].iter().all(|&b| b == 0), "leading hole must zero-fill");
        assert!(dst[PAGE..2 * PAGE].iter().all(|&b| b == 0x5A), "committed page must copy");
        assert!(dst[2 * PAGE..].iter().all(|&b| b == 0), "trailing hole must zero-fill");

        // SAFETY: releases our test reservation.
        unsafe { VirtualFree(base.cast(), 0, MEM_RELEASE) };
    }
}

#[cfg(test)]
mod page_index_tests {
    use super::{Batch, INDEX_MOST_ROWS, INDEX_PAGE, IndexedRun, PageIndex, for_index_pages, range_index_enabled};
    use crate::shadow::Shadow;
    use std::sync::Arc;
    use windows_sys::Win32::System::Memory::{
        CreateFileMappingW, FILE_MAP_WRITE, MEM_COMMIT, MEM_RESERVE, MapViewOfFile, PAGE_READWRITE, VirtualAlloc,
    };

    const MEM_WRITE_WATCH: u32 = 0x20_0000;

    /// Title memory for the tests (never given back: copies of it stay in the
    /// guards), write-watched as the title's own copies of it are.
    fn title(len: usize) -> usize {
        // SAFETY: a plain allocation.
        let at = unsafe { VirtualAlloc(std::ptr::null(), len, MEM_RESERVE | MEM_COMMIT | MEM_WRITE_WATCH, PAGE_READWRITE) }
            as usize;
        assert_ne!(at, 0);
        at
    }

    /// A copy of title memory `[start, start + len)`, with a host side of its
    /// own to refresh into.
    fn copy(start: usize, len: usize) -> Arc<Shadow> {
        // SAFETY: a plain allocation the test may read and write.
        let data = unsafe { VirtualAlloc(std::ptr::null(), len, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE) } as *mut u8;
        assert!(!data.is_null());
        Shadow::unbacked(start as u64, data, len as u64, false)
    }

    fn key(shadow: &Arc<Shadow>) -> usize {
        Arc::as_ptr(shadow) as usize
    }

    /// A batch whose own runs use `index`, whatever the process's environment
    /// says (`VICTORY_REFRESH_RANGE_INDEX` is read once, and a test may not
    /// change it).
    fn batch(index: bool) -> Batch {
        let mut batch = Batch::default();
        batch.pages_forced = Some(index);
        batch
    }

    #[test]
    fn the_switch_is_on_unless_it_is_zero() {
        use std::ffi::OsStr;
        assert!(range_index_enabled(None));
        for on in ["1", "", "off", "true", "00"] {
            assert!(range_index_enabled(Some(OsStr::new(on))), "{on:?}");
        }
        assert!(!range_index_enabled(Some(OsStr::new("0"))));
    }

    #[test]
    fn the_pages_of_a_range_are_the_64_kib_pages_it_covers() {
        let mut pages = Vec::new();
        for_index_pages(0x1_0000, 0x2_0001, |page| pages.push(page));
        assert_eq!(pages, [0x1_0000, 0x2_0000]);
        pages.clear();
        for_index_pages(0x1_2345, 0x1_2346, |page| pages.push(page));
        assert_eq!(pages, [0x1_0000], "a range inside a page covers it from its 64 KiB line");
        pages.clear();
        for_index_pages(0x1_2345, 0x2_0000, |page| pages.push(page));
        assert_eq!(pages, [0x1_0000], "up to, but not including, the next page's start");
        pages.clear();
        for_index_pages(0x2_0000, 0x2_0001, |page| pages.push(page));
        assert_eq!(pages, [0x2_0000]);
        for_index_pages(0x1_0000, 0x1_0000, |_| panic!("an empty range covers no page"));
    }

    #[test]
    fn the_index_names_a_run_on_every_page_it_covers() {
        let pending = IndexedRun { key: 7, ahead: false };
        let ahead = IndexedRun { key: 7, ahead: true };
        let mut pages = PageIndex::default();
        pages.insert(7, 0x1_0000, 0x1_0000 + 2 * INDEX_PAGE, true);
        assert_eq!(pages.on(0x1_0000), &[ahead][..]);
        assert_eq!(pages.on(0x2_0000), &[ahead][..]);
        assert!(pages.on(0x3_0000).is_empty());
        // One copy's pending refresh and its `ahead` entry are told apart.
        pages.insert(7, 0x1_0000, 0x1_0000 + INDEX_PAGE, false);
        assert_eq!(pages.on(0x1_0000), &[ahead, pending][..]);
        pages.remove(7, 0x1_0000, 0x1_0000 + 2 * INDEX_PAGE, true);
        assert_eq!(pages.on(0x1_0000), &[pending][..]);
        assert!(pages.on(0x2_0000).is_empty(), "the `ahead` entry's other page forgot it");
        // (A run the index does not hold is a no-op.)
        pages.remove(7, 0x1_0000, 0x1_0000 + INDEX_PAGE, true);
        assert_eq!(pages.on(0x1_0000), &[pending][..]);
    }

    #[test]
    fn an_index_past_its_row_cap_is_dropped() {
        let mut pages = PageIndex::default();
        let mut from = 0usize;
        for _ in 0..=INDEX_MOST_ROWS {
            pages.insert(1, from, from + INDEX_PAGE, false);
            if pages.overflowed {
                break;
            }
            from += INDEX_PAGE;
        }
        assert!(pages.overflowed, "the cap is reached");
        assert!(pages.pages.is_empty(), "a dropped index holds nothing");
        assert_eq!(pages.rows, 0);
        pages.insert(1, 0, INDEX_PAGE, false);
        assert!(pages.pages.is_empty(), "and takes nothing after being dropped");
    }

    /// A title write enqueues (flushes before it) the pending refreshes it
    /// overlaps, and only those -- through the page index and through the
    /// scans alike.
    #[test]
    fn a_title_write_enqueues_only_the_pending_runs_it_overlaps() {
        let _one = crate::watch::one_test_at_a_time();
        let region = title(16 * INDEX_PAGE);
        let a = copy(region, INDEX_PAGE);
        // A second range of the same copy extends its run onto the written page.
        let late = region + 4 * INDEX_PAGE + 0x80;
        let far: Vec<Arc<Shadow>> = (0..5).map(|i| copy(region + (8 + i) * INDEX_PAGE, INDEX_PAGE)).collect();
        let mut examined = [0u64; 2];
        for (arm, index) in [false, true].into_iter().enumerate() {
            let mut batch = batch(index);
            batch.add(&a, region, 0x100);
            batch.add(&a, late, 0x10);
            for (i, shadow) in far.iter().enumerate() {
                batch.add(shadow, region + (8 + i) * INDEX_PAGE, 0x100);
            }
            assert_eq!(batch.refreshes.len(), 6, "six pending runs");
            batch.title_written_range_with(region + 4 * INDEX_PAGE, region + 4 * INDEX_PAGE + 0x10, &[], index);
            assert_eq!(batch.refreshes.len(), 5, "only the run the write overlaps is flushed (index {index})");
            assert!(batch.index.get(&key(&a)).is_none(), "the flushed run is forgotten (index {index})");
            assert_eq!(batch.index_stats[2], 1, "one run enqueued (index {index})");
            examined[arm] = batch.index_stats[1];
        }
        assert!(examined[1] < examined[0], "the index examined {} runs, the scans {}", examined[1], examined[0]);
    }

    /// A title write invalidates the `ahead` entries it overlaps, and only
    /// those -- through the page index and through the scans alike.
    #[test]
    fn a_title_write_invalidates_only_the_ahead_entries_it_overlaps() {
        let region = title(16 * INDEX_PAGE);
        let a = copy(region, 2 * INDEX_PAGE);
        let b = copy(region + 8 * INDEX_PAGE, 2 * INDEX_PAGE);
        let mut examined = [0u64; 2];
        for (arm, index) in [false, true].into_iter().enumerate() {
            let mut batch = batch(index);
            batch.note_ahead(&a, region, region + 2 * INDEX_PAGE);
            batch.note_ahead(&b, region + 8 * INDEX_PAGE, region + 10 * INDEX_PAGE);
            batch.title_written_range_with(region + INDEX_PAGE + 0x100, region + INDEX_PAGE + 0x110, &[], index);
            assert!(!batch.ahead.contains_key(&key(&a)), "the run on the written page goes (index {index})");
            assert!(batch.ahead.contains_key(&key(&b)), "the run on another page stays (index {index})");
            assert_eq!(batch.index_stats[3], 1, "one `ahead` entry invalidated (index {index})");
            assert!(
                batch.pages.on(region + INDEX_PAGE).iter().all(|run| run.key != key(&a)),
                "the index forgot its pages (index {index})"
            );
            examined[arm] = batch.index_stats[1];
        }
        assert!(examined[1] < examined[0], "the index examined {} runs, the scans {}", examined[1], examined[0]);
    }

    /// A title write into a page the runtime also shows at another address
    /// reaches the run of a copy of that other address: the 64 KiB page's
    /// physical aliases are intersected with the index like the scan's ranges
    /// are (`crate::inplace::shown_elsewhere_into`).
    #[test]
    fn a_title_write_reaches_a_run_through_the_pages_physical_alias() {
        let _one = crate::watch::one_test_at_a_time();
        let len = 4 * INDEX_PAGE;
        // One section of physical pages, mapped twice: two addresses show the
        // same bytes (the runtime's streamed pages are mapped beside like this).
        // SAFETY: a plain page-file section and two views of it.
        let section =
            unsafe { CreateFileMappingW(-1isize as _, std::ptr::null(), PAGE_READWRITE, 0, len as u32, std::ptr::null()) };
        assert!(!section.is_null(), "no section");
        let map = || {
            // SAFETY: the section just made, readable and writable.
            unsafe { MapViewOfFile(section, FILE_MAP_WRITE, 0, 0, len).Value as usize }
        };
        let (a, b) = (map(), map());
        assert!(a != 0 && b != 0 && a != b, "two views of one section");
        crate::title_memory_section(section as usize, len as u64, true);
        for &at in &[a, b] {
            crate::title_memory_remapped(at, len);
            crate::title_memory_view(at, len, section as usize, 0);
        }
        let (at_a, at_b) = (a + INDEX_PAGE + 0x40, b + INDEX_PAGE + 0x40);
        // The title writes the page through one view.
        // SAFETY: the test's own view.
        unsafe { std::ptr::write_bytes(at_a as *mut u8, 0x5A, 0x20) };
        // The write's 64 KiB page is shown at the other address too, which no
        // range of the write's own reaches.
        let mut alias_pages = Vec::new();
        let mut alias_others = Vec::new();
        crate::inplace::shown_elsewhere_into(at_a, at_a + 0x20, |_| true, &mut alias_pages, &mut alias_others);
        assert_eq!(alias_others, [b + INDEX_PAGE], "the written page's other address");
        let shadow = copy(at_b, 0x100);
        for index in [false, true] {
            let mut batch = batch(index);
            batch.add(&shadow, at_b, 0x20);
            assert_eq!(batch.refreshes.len(), 1);
            batch.title_written_range_with(at_a, at_a + 0x20, &alias_others, index);
            assert!(batch.refreshes.is_empty(), "the run at the aliased view is enqueued (index {index})");
            assert_eq!(batch.index_stats[2], 1, "one run enqueued (index {index})");
        }
        crate::inplace::views_gone(a, len);
        crate::inplace::views_gone(b, len);
    }

    /// Before shaders write a copy its pending refresh is still flushed, its
    /// `ahead` entry stays only in front, and the index keeps both in step.
    #[test]
    fn a_shader_write_flushes_its_pending_run_and_keeps_the_index_in_step() {
        let _one = crate::watch::one_test_at_a_time();
        let region = title(4 * INDEX_PAGE);
        let a = copy(region, INDEX_PAGE);
        for index in [false, true] {
            for front in [false, true] {
                let mut batch = batch(index);
                batch.front = front;
                batch.note_ahead(&a, region, region + INDEX_PAGE);
                // (Not covered by the `ahead` entry: the page after it.)
                batch.add(&a, region + INDEX_PAGE, 0x100);
                assert_eq!(batch.refreshes.len(), 1, "one pending run");
                batch.flush_one(&a);
                assert!(batch.refreshes.is_empty(), "the pending run is done before the write (index {index}, front {front})");
                assert_eq!(
                    batch.ahead.contains_key(&key(&a)),
                    front,
                    "an `ahead` entry stays in front and goes before the steps otherwise (index {index})"
                );
                assert!(batch.pages.on(region + INDEX_PAGE).is_empty(), "the index forgot the flushed run");
                if index {
                    assert_eq!(
                        batch.pages.on(region).is_empty(),
                        !front,
                        "and the `ahead` entry's pages with it when the steps begin (front {front})"
                    );
                }
            }
        }
    }

    /// A pending run extended after it was indexed is found at its new range.
    #[test]
    fn a_run_extended_after_it_was_indexed_is_found_at_its_new_range() {
        let _one = crate::watch::one_test_at_a_time();
        let region = title(8 * INDEX_PAGE);
        let a = copy(region, INDEX_PAGE);
        for index in [false, true] {
            let mut batch = batch(index);
            batch.add(&a, region, 0x100);
            batch.add(&a, region + 6 * INDEX_PAGE, 0x100);
            assert_eq!(batch.refreshes.len(), 1, "one run, extended");
            batch.title_written_range_with(region + 6 * INDEX_PAGE + 0x80, region + 6 * INDEX_PAGE + 0x90, &[], index);
            assert!(batch.refreshes.is_empty(), "the extended run overlaps the write (index {index})");
            assert_eq!(batch.index_stats[2], 1, "one run enqueued (index {index})");
        }
    }

    /// A submission whose ranges did not fit the index (or a write too large
    /// to look up) is served by the old scans, and says so.
    #[test]
    fn an_index_that_cannot_answer_falls_back_to_the_scans() {
        let region = title(4 * INDEX_PAGE);
        let a = copy(region, INDEX_PAGE);
        let mut batch = batch(true);
        batch.note_ahead(&a, region, region + INDEX_PAGE);
        // (As if the submission's ranges had overflowed the index.)
        batch.pages.overflowed = true;
        batch.title_written_range_with(region + 0x40, region + 0x50, &[], true);
        assert!(batch.ahead.is_empty(), "the scans invalidated the run");
        assert_eq!(batch.index_stats[4], 1, "the write fell back to the scans");
        assert_eq!(batch.index_stats[1], 1, "and the scan looked at the one run");
    }
}
