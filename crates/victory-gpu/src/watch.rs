//! Which title memory the title wrote since a host copy took it (decision
//! 0007, "Copies of title memory"). The runtime reserves title GPU memory
//! with write watching (`victory-hle` xmem), so the kernel keeps a dirty bit
//! per 4 KiB page; asking for a range's written pages also clears them. Host
//! copies of the same memory can overlap (nested buffers, textures in
//! buffers), so what one asks is kept here for the others: a journal of
//! each page's last write, numbered by the asking.
//!
//! Physical-page views (xmem's sections) cannot be write-watched. There a
//! copy leaves each 64 KiB block it took read-only, and our vectored handler
//! takes the first write to it: it notes the block as written and gives the
//! write access back. The runtime tells us when it maps or unmaps views
//! ([`title_memory_remapped`]), which resets their protection. Blocks found
//! wholly uncommitted are skipped while they remain so; one query can
//! confirm a whole region, including ordinary reservations between views.
//!
//! The title shows one physical page at several addresses, and writes it
//! through one while the card reads it at another. So a block is clean, and
//! known by its bit, only while every view of its page is read-only
//! ([`cover`]): a write through any of them faults, opens them all and takes
//! clean and bit from all of them ([`open`]). A view mapped anew of a page
//! that is guarded elsewhere has the others looked at again
//! ([`views_mapped`]). What we write ourselves is told at one address and
//! counts at all ([`writing`], [`landed_beside`], [`wrote`]). Not so for a
//! page shown in more than [`MANY_VIEWS`] places (what the title shows where
//! it has nothing). `VICTORY_VIEW_GUARD=0`: each address for itself, as
//! before.

use std::collections::BTreeMap;
#[cfg(test)]
use std::collections::BTreeSet;
use std::ops::{Bound, RangeBounds};
use std::sync::{Condvar, Mutex, RwLock};

/// The unit tracked and copied: 64 KiB, the console's page (the kernel's
/// 4 KiB pages fold into it). Finer units made the checks of the world's
/// big buffers cost more than the copies they saved.
pub(crate) const PAGE: usize = 64 << 10;
/// The kernel's page, the unit of its answers.
const KERNEL_PAGE: usize = 4096;

/// The parts of a page.
const PARTS: usize = PAGE / KERNEL_PAGE;
/// All of them.
const WHOLE: u16 = u16::MAX;

/// Whether the parts of a page that the kernel names are kept, and a refresh
/// copies those (`VICTORY_PAGE_PARTS=0`: the 64 KiB page, as before).
///
/// The kernel says which 4 KiB pages were written, and a copy took the 64 KiB
/// around each: 29 MB a frame written so were most of 114 MB copied, and as
/// much sent up and hashed again on the card (session play-1125-0203, run
/// cpu-2). What is checked is as before, a page.
const fn parts_on() -> bool {
    true
}

impl Shard {
    const fn new() -> Shard {
        Shard { written: BTreeMap::new(), parts: std::collections::HashMap::with_hasher(std::hash::BuildHasherDefault::new()) }
    }

    /// Page `page` was found written by asking `now`: the parts in `parts`
    /// (a bit each). The asking that found it written before (0: none).
    ///
    /// A page's notes only go up: with the journal held alone `now` is the
    /// newest number there is, as it always was; noted under the shared lock
    /// (renderer port #7) another asking with a higher number may have
    /// noted it first.
    fn note(&mut self, page: usize, parts: u16, now: u64) -> u64 {
        // The bound first: whoever reads the note finds it raised already.
        newest_raise(page, now);
        let before = self.written.get(&page).copied().unwrap_or(0);
        self.written.insert(page, before.max(now));
        if parts == WHOLE || !parts_on() {
            if now >= before {
                self.parts.remove(&page);
            } else if let Some(all) = self.parts.get_mut(&page) {
                all.iter_mut().for_each(|at| *at = (*at).max(now));
            }
            return before;
        }
        let all = self.parts.entry(page).or_insert([before; PARTS]);
        for (k, at) in all.iter_mut().enumerate() {
            if parts >> k & 1 != 0 {
                *at = (*at).max(now);
            }
        }
        before
    }

    /// The parts of `page` written by an asking after `taken`.
    fn parts_since(&self, page: usize, taken: u64) -> u16 {
        match self.parts.get(&page) {
            Some(all) => all.iter().enumerate().filter(|(_, at)| **at > taken).fold(0, |m, (k, _)| m | 1 << k),
            None => WHOLE,
        }
    }
}

/// The pages of a bucket of [`NEWEST`]: 64 KiB (single page, eliminating false
/// neighbor collisions on `nothing_new_soft` `matter = 4`).
const NEWEST_SHIFT: u32 = 0;
/// Buckets of [`NEWEST`]: 4 MiB of table, 32 GiB of addresses before two
/// places share one (which only makes the bound looser).
const NEWEST_BUCKETS: usize = 1 << 19;
/// Ranges of more buckets than this are not looked at quickly.
const NEWEST_MOST: usize = 1024;

/// Coarse chunks of [`NEWEST`]: 1 slot per 64 fine buckets (`8192` slots total).
const NEWEST_CHUNKS: usize = NEWEST_BUCKETS >> 6;

/// Per bucket of 256 KiB of addresses (direct-mapped, so several places of
/// memory share one): a number at or above the newest note of any page in
/// it. Raised before a note goes in, never lowered (a forgotten page leaves
/// it high, which is only looser). Lets [`nothing_new`] say "nothing new"
/// for a range taken whole without walking its pages and their notes:
/// some 6,000-9,000 refreshes a frame copy nothing, and the walk was most
/// of their cost (`Shadow::nothing_new`, ~3 ms of CPU a frame).
static NEWEST: [std::sync::atomic::AtomicU64; NEWEST_BUCKETS] = [const { std::sync::atomic::AtomicU64::new(0) }; NEWEST_BUCKETS];

/// Coarse high-water summary over 64-page chunks of [`NEWEST`], updated before
/// [`NEWEST`] so clean chunks skip per-page atomic loads in 1 load.
static NEWEST_CHUNK: [std::sync::atomic::AtomicU64; NEWEST_CHUNKS] =
    [const { std::sync::atomic::AtomicU64::new(0) }; NEWEST_CHUNKS];

fn newest_bucket(page: usize) -> usize {
    (page >> NEWEST_SHIFT) & (NEWEST_BUCKETS - 1)
}

fn newest_raise(page: usize, now: u64) {
    let b = newest_bucket(page);
    NEWEST_CHUNK[b >> 6].fetch_max(now, std::sync::atomic::Ordering::AcqRel);
    NEWEST[b].fetch_max(now, std::sync::atomic::Ordering::AcqRel);
}

/// A number at or above the newest note of pages `[first, last)`; `None`
/// if the range has too many buckets to look at.
#[cfg(test)]
fn newest_in(first: usize, last: usize) -> Option<u64> {
    if first >= last {
        return Some(0);
    }
    let (a, b) = (first >> NEWEST_SHIFT, (last - 1) >> NEWEST_SHIFT);
    if b - a >= NEWEST_MOST {
        return None;
    }
    let (ca, cb) = (a >> 6, b >> 6);
    let mut max = 0u64;
    for c in ca..=cb {
        let c_max = NEWEST_CHUNK[c & (NEWEST_CHUNKS - 1)].load(std::sync::atomic::Ordering::Acquire);
        if c_max <= max {
            continue;
        }
        let lo = a.max(c << 6);
        let hi = b.min((c << 6) | 63);
        if lo == (c << 6) && hi == ((c << 6) | 63) {
            max = max.max(c_max);
            continue;
        }
        for k in lo..=hi {
            max = max.max(NEWEST[k & (NEWEST_BUCKETS - 1)].load(std::sync::atomic::Ordering::Acquire));
        }
    }
    Some(max)
}

/// Returns `Some(true)` if every bucket covering `[first, last)` is `<= bound`,
/// `Some(false)` if any covered bucket exceeds `bound`, or `None` if the span
/// exceeds [`NEWEST_MOST`] buckets.
fn newest_within(first: usize, last: usize, bound: u64) -> Option<bool> {
    if first >= last {
        return Some(true);
    }
    let (a, b) = (first >> NEWEST_SHIFT, (last - 1) >> NEWEST_SHIFT);
    if b - a >= NEWEST_MOST {
        return None;
    }
    let (ca, cb) = (a >> 6, b >> 6);
    for c in ca..=cb {
        let c_max = NEWEST_CHUNK[c & (NEWEST_CHUNKS - 1)].load(std::sync::atomic::Ordering::Acquire);
        if c_max <= bound {
            continue;
        }
        let lo = a.max(c << 6);
        let hi = b.min((c << 6) | 63);
        if lo == (c << 6) && hi == ((c << 6) | 63) {
            return Some(false);
        }
        for k in lo..=hi {
            if NEWEST[k & (NEWEST_BUCKETS - 1)].load(std::sync::atomic::Ordering::Acquire) > bound {
                return Some(false);
            }
        }
    }
    Some(true)
}

/// Whether [`nothing_new`] looks at [`NEWEST`] first (`VICTORY_QUICK_CLEAN=0`:
/// it walks every range's pages, as before). The same answers: only a
/// "nothing new" the walk would give too is given without it. With
/// `VICTORY_AB` naming it, on and off while the title runs.
fn quick_clean() -> bool {
    crate::toggled!("VICTORY_QUICK_CLEAN")
}

/// Counters of the frame lines alone, a set for each of some threads: the
/// refreshing threads count some 10,000 times a frame, and one set for all of
/// them had every count wait for the line of memory the others wrote.
struct Counts<const N: usize>([CountsOf<N>; 16]);

/// A thread's set, in lines of the processor's memory of its own.
#[repr(align(64))]
struct CountsOf<const N: usize>([std::sync::atomic::AtomicU64; N]);

impl<const N: usize> Counts<N> {
    const fn new() -> Counts<N> {
        Counts([const { CountsOf([const { std::sync::atomic::AtomicU64::new(0) }; N]) }; 16])
    }

    fn add(&self, what: usize, n: u64) {
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        thread_local!(static MINE: usize = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed) % 16);
        let mine = MINE.try_with(|mine| *mine).unwrap_or(0);
        self.0[mine].0[what].fetch_add(n, std::sync::atomic::Ordering::Relaxed);
    }

    /// Each, all sets together, from now on 0.
    fn take(&self) -> [u64; N] {
        std::array::from_fn(|i| self.0.iter().map(|set| set.0[i].swap(0, std::sync::atomic::Ordering::Relaxed)).sum())
    }
}

/// Since the last frame line: refreshes [`nothing_new`] answered from
/// [`NEWEST`], and those it walked.
#[cfg(any(test, feature = "diagnostics"))]
static QUICK: Counts<2> = Counts::new();

/// [`QUICK`], taken: (answered quickly, walked).
pub(crate) fn quick_counts() -> (u64, u64) {
    #[cfg(any(test, feature = "diagnostics"))]
    {
        let [quick, walked] = QUICK.take();
        (quick, walked)
    }
    #[cfg(not(any(test, feature = "diagnostics")))]
    {
        (0, 0)
    }
}

/// The quick half of [`nothing_new`], before the copy's notes are looked
/// at: `Some(true)` if nothing of `[start, end)` was written after asking
/// `ranged` (a range holding it was taken whole then; 0: none), as far as
/// the submission's asking or the blocks' bits know; `Some(false)` if
/// something would have to be asked; `None` if the pages must be walked.
pub(crate) fn nothing_new_quick(start: usize, end: usize, ranged: u64) -> Option<bool> {
    let (first, last) = (start / PAGE, end.div_ceil(PAGE));
    // Shown by the runtime's table: its changes are known to [`writes`]
    // alone (`crate::soft`), not to the bits and the journal; unless all of
    // the range is known to have none ([`soft_known`]).
    if crate::soft::involved(start, end) {
        if !soft_known() {
            return Some(false);
        }
        if ranged == 0 {
            return if soft_blocks_settled(first, last) { None } else { Some(false) };
        }
        return nothing_new_soft(first, last, ranged);
    }
    let known = published(start, end);
    if !known && !local_ahead_holds(first, last) && !journal().ahead.holds(first, last) {
        return Some(false);
    }
    if ranged == 0 || !quick_clean() {
        return None;
    }
    match newest_within(first, last, ranged) {
        Some(true) => {
            #[cfg(any(test, feature = "diagnostics"))]
            QUICK.add(0, 1);
            Some(true)
        }
        _ => None,
    }
}

/// Lock-free check whether `[start, end)` is known by its guard or soft-table
/// bits and high-water stamps to be unchanged since `asking` (captured via
/// [`next_asking`] before reading the title bytes). Returns `false`
/// conservatively when the range is empty, GPU-only, not published/settled, or
/// has a write/remap stamp newer than `asking`. Never acquires the journal lock
/// or mutates diagnostic counters.
pub(crate) fn unchanged_by_bits(start: usize, end: usize, asking: u64) -> bool {
    if start >= end || asking == 0 || !quick_clean() || gpu_only(start, end) {
        return false;
    }
    let (first, last) = (start / PAGE, end.div_ceil(PAGE));
    if crate::soft::involved(start, end) {
        return soft_known()
            && soft_blocks_settled(first, last)
            && newest_within(first, last, asking).unwrap_or(false)
            && crate::soft::newest_within(first, last, asking) == Some(true);
    }
    published(start, end) && newest_within(first, last, asking).unwrap_or(false)
}

/// Whether a range that the runtime's table shows in part or whole is said
/// to have nothing new from its bits (`VICTORY_SOFT_KNOWN=0`: asked, as
/// before; A/B-able by that name).
///
/// A range with a table page was asked about in full at every refresh
/// ([`writes`]: the guards, the kernel's marks, the journal and the
/// stamps), ~3,300 times a frame, though 99.4% of what they looked at had
/// nothing new (the "checked / unchanged" of the copies' line): 33 ms a frame
/// of the refreshing threads' time (run play-20261128-124847). Now first:
/// every table page of it is noted quiet and none waits
/// (`crate::soft::settled_word`), so that asking would do nothing to them; the
/// other blocks are known by their bits, as for a range without them; and
/// neither the newest note of a page nor the newest stamp is after the
/// asking that took the range whole. An asking then would find nothing.
fn soft_known() -> bool {
    #[cfg(test)]
    if SOFT_QUIET_OFF_IN_TEST.get() {
        return false;
    }
    crate::toggled!("VICTORY_SOFT_KNOWN")
}

/// Since the last frame line: ranges the table shows in part answered by
/// their bits ([`soft_known`]), and those that were not, by what was the
/// matter first: too long a range, a table page not settled (a view of it not
/// known guarded, or it waits), another block not known by its bit, a note
/// after the asking that took the range, a stamp after it.
#[cfg(any(test, feature = "diagnostics"))]
static SOFT_KNOWN: Counts<6> = Counts::new();

/// Whether every soft-table page in `[first, last)` is settled (quiet and not
/// waiting) and every non-table block in `[first, last)` is published clean.
fn soft_blocks_settled(first: usize, last: usize) -> bool {
    if last - first > STAMP_MOST || !light() {
        return false;
    }
    for word in first / 64..last.div_ceil(64) {
        let of = in_word(word * 64, first, last);
        let settled = crate::soft::settled_word(word);
        if of & crate::soft::table_word(word) & !settled != 0 {
            return false;
        }
        let known = PUBLISHED.word(word);
        if of & !(settled | known & !BESIDE.word(word)) != 0 {
            return false;
        }
    }
    true
}

/// Whether every soft-table page currently in `[first, last)` is settled
/// (`QUIET` and not `WAITING`), regardless of whether non-soft pages in the
/// span are `PUBLISHED`.
pub(crate) fn soft_only_settled(first: usize, last: usize) -> bool {
    if last <= first {
        return true;
    }
    if last - first > STAMP_MOST || !light() {
        return false;
    }
    for word in first / 64..last.div_ceil(64) {
        let of = in_word(word * 64, first, last);
        let (table, settled) = crate::soft::table_and_settled_word(word);
        if of & table & !settled != 0 {
            return false;
        }
    }
    true
}

/// [`nothing_new_quick`] for a range the table shows in part or whole, pages
/// `[first, last)`: `Some(true)` if bits + coarse high-water marks prove
/// nothing changed after `ranged`; `None` if all blocks are settled/published
/// but a coarse high-water bucket exceeded `ranged` (so per-page check in
/// [`nothing_new`] can still prove clean without asking); `Some(false)` if an
/// asking is needed.
fn nothing_new_soft(first: usize, last: usize, ranged: u64) -> Option<bool> {
    // The blocks first, then what was noted or stamped of them (what opens a
    // view clears its bit before it can be written, and stamps after; a
    // block known clean by its bit changes only through a fault that clears
    // it before).
    let mut matter = if last - first > STAMP_MOST || !light() { 1 } else { 0 };
    if matter == 0 {
        for word in first / 64..last.div_ceil(64) {
            let of = in_word(word * 64, first, last);
            let (table, settled) = crate::soft::table_and_settled_word(word);
            if of & table & !settled != 0 {
                matter = 2;
                break;
            }
            // (As `published` asks: the one bit, then what was put in beside
            // the guard.)
            let known = PUBLISHED.word(word);
            if of & !(settled | known & !BESIDE.word(word)) != 0 {
                matter = 3;
                break;
            }
        }
    }
    if matter == 0 && !newest_within(first, last, ranged).unwrap_or(false) {
        matter = 4;
    }
    if matter == 0 && crate::soft::newest_within(first, last, ranged) != Some(true) {
        matter = 5;
    }
    #[cfg(any(test, feature = "diagnostics"))]
    SOFT_KNOWN.add(matter, 1);
    match matter {
        0 => {
            #[cfg(any(test, feature = "diagnostics"))]
            QUICK.add(0, 1);
            Some(true)
        }
        4 | 5 => None,
        _ => Some(false),
    }
}

/// The pages of a range [`nothing_new_soft`] looks at, at most.
const STAMP_MOST: usize = 1 << 12;

/// The pages of a part of the journal ([`Notes`]): pieces of
/// `1 << SHARD_SHIFT` pages (64 MiB), every [`SHARDS`]th piece in one part.
const SHARD_SHIFT: u32 = 10;
/// The parts: a bit each in a `u64` ([`shards_of`]).
const SHARDS: usize = 64;

fn shard_of(page: usize) -> usize {
    (page >> SHARD_SHIFT) % SHARDS
}

/// The parts that hold pages `[first, last)`, a bit each.
fn shards_of(first: usize, last: usize) -> u64 {
    if first >= last {
        return 0;
    }
    let (a, b) = (first >> SHARD_SHIFT, (last - 1) >> SHARD_SHIFT);
    if b - a + 1 >= SHARDS {
        return u64::MAX;
    }
    (a..=b).fold(0, |m, piece| m | 1 << (piece % SHARDS))
}

/// The parts that hold `pages`, a bit each.
fn shards_of_pages(pages: impl IntoIterator<Item = usize>) -> u64 {
    pages.into_iter().fold(0, |m, page| m | 1 << shard_of(page))
}

/// The pages' notes, in parts of their own, each under a lock of its own
/// (renderer port #7). Only reached through [`JOURNAL`]: held alone, its
/// holder changes them with no part's lock; held shared, a reader reads a
/// part at a time, and who notes or needs a number that counts holds the
/// parts it touches ([`Notes::hold`]).
struct Notes([RwLock<Shard>; SHARDS]);

/// A part of [`Notes`].
struct Shard {
    /// Page number → the asking that last found it written.
    written: BTreeMap<usize, u64>,
    /// The same for each of a page's sixteen parts ([`KERNEL_PAGE`]), where
    /// the parts are known ([`parts_on`]); a page that is not here was
    /// written whole, as far as anyone knows.
    parts: std::collections::HashMap<usize, [u64; PARTS], std::hash::BuildHasherDefault<PageHash>>,
}

impl Notes {
    const fn new() -> Notes {
        Notes([const { RwLock::new(Shard::new()) }; SHARDS])
    }

    /// The part of `page`, with the journal held alone.
    fn shard_mut(&mut self, page: usize) -> &mut Shard {
        self.0[shard_of(page)].get_mut().unwrap_or_else(|e| e.into_inner())
    }

    /// A part to read, the journal held shared or alone.
    fn read(&self, shard: usize) -> std::sync::RwLockReadGuard<'_, Shard> {
        if let Ok(s) = self.0[shard].try_read() {
            return s;
        }
        let began = port7_track().then(std::time::Instant::now);
        let s = self.0[shard].read().unwrap_or_else(|e| e.into_inner());
        port7_waited(P7_PART_WAITS, began);
        s
    }

    /// See [`Shard::note`]; the journal held alone.
    fn note(&mut self, page: usize, parts: u16, now: u64) -> u64 {
        self.shard_mut(page).note(page, parts, now)
    }

    /// The notes of pages `[first, last)` in page order, `each` of them
    /// until it says no: whether it never did. A part at a time.
    fn each(&self, first: usize, last: usize, mut each: impl FnMut(usize, u64) -> bool) -> bool {
        // (The pieces walked where they are: this is asked 10,000 times a
        // frame, nearly always of one piece, and the list of them was made
        // each time.)
        match piece_range(first, last) {
            Some(range) => range.into_iter().all(|piece| {
                let (from, to) = piece_of(first, last, piece);
                let s = self.read(shard_of(from));
                s.written.range(from..to).all(|(&p, &w)| each(p, w))
            }),
            None => {
                let mut all: Vec<(usize, u64)> = Vec::new();
                for shard in 0..SHARDS {
                    all.extend(self.read(shard).written.range(first..last).map(|(&p, &w)| (p, w)));
                }
                all.sort_unstable();
                all.into_iter().all(|(p, w)| each(p, w))
            }
        }
    }

    /// The notes of pages `[first, last)` in page order. A part at a time.
    fn range(&self, first: usize, last: usize) -> Vec<(usize, u64)> {
        let mut out = Vec::new();
        self.each(first, last, |p, w| {
            put_note(&mut out, (p, w), first, last);
            true
        });
        out
    }

    /// The parts `shards` (a bit each), held until dropped: for writing
    /// (`write`) or reading. Taken in order: whoever waits for a part holds
    /// only lower ones, so no two holders wait for each other.
    fn hold(&self, shards: u64, write: bool) -> Held<'_> {
        let count = shards.count_ones() as usize;
        let mut kind = if write {
            HeldKind::Write(HeldGuards::with_capacity(count))
        } else {
            HeldKind::Read(HeldGuards::with_capacity(count))
        };
        let mut m = shards;
        while m != 0 {
            let shard = m.trailing_zeros() as usize;
            m &= m - 1;
            let lock = &self.0[shard];
            match &mut kind {
                HeldKind::Write(guards) => {
                    let guard = match lock.try_write() {
                        Ok(g) => g,
                        Err(_) => {
                            let began = port7_track().then(std::time::Instant::now);
                            let g = lock.write().unwrap_or_else(|e| e.into_inner());
                            port7_waited(P7_PART_WAITS, began);
                            g
                        }
                    };
                    guards.push(guard);
                }
                HeldKind::Read(guards) => guards.push(self.read(shard)),
            }
        }
        Held { shards, kind }
    }
}

/// The pieces of pages `[first, last)` in page order, each in one part;
/// `None` for a range of more pieces than is worth walking (then each part
/// is looked at once).
#[cfg(test)]
fn pieces(first: usize, last: usize) -> Option<Vec<(usize, usize)>> {
    piece_range(first, last).map(|range| range.map(|piece| piece_of(first, last, piece)).collect())
}

/// The numbers of the pieces [`pieces`] gives, without the list.
fn piece_range(first: usize, last: usize) -> Option<std::ops::Range<usize>> {
    if first >= last {
        return Some(0..0);
    }
    let (a, b) = (first >> SHARD_SHIFT, (last - 1) >> SHARD_SHIFT);
    if b - a >= 4 * SHARDS {
        return None;
    }
    Some(a..b + 1)
}

/// Of pages `[first, last)`, those in piece `piece`.
fn piece_of(first: usize, last: usize, piece: usize) -> (usize, usize) {
    (first.max(piece << SHARD_SHIFT), last.min((piece + 1) << SHARD_SHIFT))
}

const INLINE_GUARDS: usize = 4;

enum HeldGuards<G> {
    Inline { len: usize, guards: [Option<G>; INLINE_GUARDS] },
    Heap(Vec<G>),
}

impl<G> HeldGuards<G> {
    fn with_capacity(n: usize) -> Self {
        if n <= INLINE_GUARDS {
            Self::Inline { len: 0, guards: [const { None }; INLINE_GUARDS] }
        } else {
            Self::Heap(Vec::with_capacity(n))
        }
    }

    fn push(&mut self, guard: G) {
        match self {
            Self::Inline { len, guards } if *len < INLINE_GUARDS => {
                guards[*len] = Some(guard);
                *len += 1;
            }
            Self::Inline { len, guards } => {
                let mut vec = Vec::with_capacity(*len + 1);
                for slot in guards.iter_mut().take(*len) {
                    if let Some(g) = slot.take() {
                        vec.push(g);
                    }
                }
                vec.push(guard);
                *self = Self::Heap(vec);
            }
            Self::Heap(vec) => vec.push(guard),
        }
    }

    fn get(&self, index: usize) -> &G {
        match self {
            Self::Inline { guards, .. } => guards[index].as_ref().expect("held guard present"),
            Self::Heap(vec) => &vec[index],
        }
    }

    fn get_mut(&mut self, index: usize) -> &mut G {
        match self {
            Self::Inline { guards, .. } => guards[index].as_mut().expect("held guard present"),
            Self::Heap(vec) => &mut vec[index],
        }
    }
}

impl<G: std::ops::Deref<Target = Shard>> HeldGuards<G> {
    fn collect_written(&self, first: usize, last: usize, all: &mut Vec<(usize, u64)>) {
        match self {
            Self::Inline { len, guards } => {
                for g in guards[..*len].iter().flatten() {
                    all.extend(g.written.range(first..last).map(|(&p, &w)| (p, w)));
                }
            }
            Self::Heap(vec) => {
                for g in vec {
                    all.extend(g.written.range(first..last).map(|(&p, &w)| (p, w)));
                }
            }
        }
    }
}

enum HeldKind<'a> {
    Read(HeldGuards<std::sync::RwLockReadGuard<'a, Shard>>),
    Write(HeldGuards<std::sync::RwLockWriteGuard<'a, Shard>>),
}

/// Parts of [`Notes`] held ([`Notes::hold`]).
struct Held<'a> {
    shards: u64,
    kind: HeldKind<'a>,
}

/// Adds a note of pages `[first, last)` to `out`: with the first, room for as
/// many as there can be, or a first piece of a long range's. (Grown from
/// nothing they were a tenth of what the submitting thread spent in the
/// heap. Most ranges have none, and take no memory.)
pub(crate) fn put_note(out: &mut Vec<(usize, u64)>, note: (usize, u64), first: usize, last: usize) {
    if out.capacity() == 0 {
        out.reserve(last.saturating_sub(first).clamp(1, 128));
    }
    out.push(note);
}

impl Held<'_> {
    /// The place among those held of the part of `page`.
    fn place(&self, page: usize) -> usize {
        let shard = shard_of(page);
        assert!(self.shards >> shard & 1 != 0, "page {page:#x}: its part is not held");
        (self.shards & ((1u64 << shard) - 1)).count_ones() as usize
    }

    fn shard(&self, page: usize) -> &Shard {
        let at = self.place(page);
        match &self.kind {
            HeldKind::Read(guards) => guards.get(at),
            HeldKind::Write(guards) => guards.get(at),
        }
    }

    /// See [`Shard::note`]; held for writing.
    fn note(&mut self, page: usize, parts: u16, now: u64) -> u64 {
        let at = self.place(page);
        match &mut self.kind {
            HeldKind::Write(guards) => guards.get_mut(at).note(page, parts, now),
            HeldKind::Read(_) => unreachable!("Notes::note requires write hold"),
        }
    }

    /// The notes of pages `[first, last)` in page order; their parts held.
    fn range(&self, first: usize, last: usize) -> Vec<(usize, u64)> {
        match piece_range(first, last) {
            Some(range) => {
                let mut all = Vec::new();
                for (from, to) in range.map(|piece| piece_of(first, last, piece)) {
                    for (&p, &w) in self.shard(from).written.range(from..to) {
                        put_note(&mut all, (p, w), first, last);
                    }
                }
                all
            }
            None => {
                let mut all = Vec::new();
                match &self.kind {
                    HeldKind::Read(guards) => guards.collect_written(first, last, &mut all),
                    HeldKind::Write(guards) => guards.collect_written(first, last, &mut all),
                }
                all.sort_unstable();
                all
            }
        }
    }
}

/// Of the pages of a copy that were written after it took them (page number,
/// the asking it took the page at): the parts to take again, a bit for each
/// 4 KiB, in the same order.
pub(crate) fn parts_written(pages: &[(usize, u64)]) -> Vec<u16> {
    if pages.is_empty() {
        return Vec::new();
    }
    let j = journal();
    let mut out = Vec::with_capacity(pages.len());
    let mut i = 0;
    while i < pages.len() {
        let shard = shard_of(pages[i].0);
        let mut end = i + 1;
        while end < pages.len() && shard_of(pages[end].0) == shard {
            end += 1;
        }
        // Check soft-table stamps first; only acquire the shard read lock if
        // at least one page in this shard run needs `parts_since`.
        let mut guard: Option<std::sync::RwLockReadGuard<'_, Shard>> = None;
        for &(page, taken) in &pages[i..end] {
            if crate::soft::stamp_of(page).is_some_and(|w| w > taken) {
                out.push(WHOLE);
            } else {
                let s = guard.get_or_insert_with(|| j.notes.read(shard));
                out.push(s.parts_since(page, taken));
            }
        }
        i = end;
    }
    out
}

/// Numbers the askings; 0 is "never". Counted up with the journal held
/// (shared will do: what notes an answer holds it alone).
static ASKED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

pub(crate) fn next_asking() -> u64 {
    ASKED.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1
}

/// A title-memory range whose changed pages another subsystem needs to read.
pub(crate) struct Tracked {
    start: usize,
    end: usize,
    seen: Mutex<BTreeMap<usize, u64>>,
}

/// Tracks a runtime GPU-memory range, including physical-page views when
/// `views` is true. Other process memory is not tracked.
pub(crate) fn track(start: usize, len: usize, views: bool) -> Option<Tracked> {
    let end = start.checked_add(len)?;
    if len == 0 || writes(start, end, views).is_none() {
        return None;
    }
    Some(Tracked {
        start,
        end,
        seen: Mutex::default(),
    })
}

struct Journal {
    /// Per page, the asking that last found it written, and its parts'
    /// ([`Shard`]).
    notes: Notes,
    /// Page ranges asked ahead for a submission's refreshes ([`ask_ahead`])
    /// and the asking that did: `writes` answers for a range inside one
    /// from the journal, without another kernel call.
    ahead: Ahead,
    ahead_asked: u64,
    /// The ahead asking stands for a whole submission ([`ask_once`]): no
    /// other ahead asking is made, and `ahead` stays, until
    /// [`ask_once_end`].
    kept: bool,
}

/// Read by many threads at once (a submission's refreshes run on several),
/// written only to note an answer: the kernel is asked, and view memory
/// guarded, with the range held in [`ASKING`] and not under this lock. Under
/// one lock for all of it those threads ran one at a time: 22 of 96 looks at
/// the submitting thread, and one in six of those at the six threads beside
/// it, found it waiting for that lock (run pooloff1).
static JOURNAL: RwLock<Journal> = RwLock::new(Journal {
    notes: Notes::new(),
    ahead: Ahead::new(),
    ahead_asked: 0,
    kept: false,
});

/// The page ranges of [`Journal::ahead`], by their starts, and for each the
/// furthest end of it and those before it: whether one holds a range is
/// found in a few steps. Each refresh asked it two or three times, through
/// all of the ranges (10,000 refreshes a frame, a few hundred ranges).
struct Ahead {
    ranges: Vec<(usize, usize)>,
    most: Vec<usize>,
}

impl Ahead {
    const fn new() -> Ahead {
        Ahead { ranges: Vec::new(), most: Vec::new() }
    }

    fn set(&mut self, mut ranges: Vec<(usize, usize)>) {
        ranges.sort_unstable();
        self.most.clear();
        let mut most = 0;
        self.most.extend(ranges.iter().map(|r| {
            most = most.max(r.1);
            most
        }));
        self.ranges = ranges;
    }

    fn clear(&mut self) {
        self.ranges.clear();
        self.most.clear();
    }

    #[cfg(test)]
    fn take(&mut self) -> Vec<(usize, usize)> {
        self.most.clear();
        std::mem::take(&mut self.ranges)
    }

    /// Whether one of the ranges holds pages `[first, last)`.
    fn holds(&self, first: usize, last: usize) -> bool {
        // Those that start at `first` or before; of them the furthest end.
        let n = self.ranges.partition_point(|r| r.0 <= first);
        n > 0 && self.most[n - 1] >= last
    }
}

fn journal() -> std::sync::RwLockReadGuard<'static, Journal> {
    if let Ok(j) = JOURNAL.try_read() {
        return j;
    }
    let began = port7_track().then(std::time::Instant::now);
    let j = waited(1, || JOURNAL.read().unwrap_or_else(|e| e.into_inner()));
    port7_waited(P7_READ_WAITS, began);
    j
}

fn journal_mut() -> std::sync::RwLockWriteGuard<'static, Journal> {
    port7_count(P7_ALONE, 1);
    if let Ok(j) = JOURNAL.try_write() {
        return j;
    }
    let began = port7_track().then(std::time::Instant::now);
    let j = waited(2, || JOURNAL.write().unwrap_or_else(|e| e.into_inner()));
    port7_waited(P7_ALONE_WAITS, began);
    j
}

/// Renderer port #7 (`VICTORY_PORT_JOURNAL=1`, off by default; read here,
/// and A/B-able in one run with `VICTORY_AB=<s>,VICTORY_PORT_JOURNAL`): the
/// journal's lock no longer makes the threads that read it wait for those
/// that note in it, nor those for each other, unless the standing asking
/// changes. (The switch also covers `crate::port_journal`'s heaps' records.)
///
/// What it was (runs guard-4, merge-4; ports 1, 2, 5, 6 on): every note in
/// the journal ([`JOURNAL`]) took it alone: the answers of askings found
/// written (`writes`, a submission's one asking, what shaders put in beside a
/// guard), and also what has nothing to change: each title buffer copy told
/// ([`wrote`]) with no asking standing, every flush's [`ask_ahead_done`] and
/// [`ask_once_end`]. 200 such takings a frame waited, 3-3.6 ms; the readers
/// (a refresh's every look, ~10,000 a frame on seven threads) waited 480
/// times, 5.4-5.9 ms; ~2.8 ms of it was the submitting thread's.
///
/// What it is with the switch: the pages' notes are in [`SHARDS`] parts of
/// their own ([`Notes`]), each with a lock of its own. What changes the
/// standing asking (its ranges, its number, whether it stands) still takes
/// the journal alone, and so does what our steps write while it stands
/// ([`wrote`], which moves its number). Noting an answer takes the journal
/// shared and the parts of its pages for writing ([`Notes::hold`]): an
/// asking about a range (`writes`), what shaders put in beside a guard
/// ([`landed_beside`]), and the pages a submission's asking found (noted
/// before its ranges and number are set, alone and briefly). What has
/// nothing to change looks first under the shared lock.
///
/// Why nothing is lost: an answer `(number, pages)` must hold every note of
/// a lower number of those pages. A number is taken only holding the parts
/// of the pages it notes or answers for (who takes a fresh number to answer
/// with holds the parts of its range for reading, switch or not), so a note
/// of a lower number is in, or its number is higher. The standing asking's
/// number is set with the journal held alone, after every shared holder that
/// took a lower one let go. A page's note only goes up ([`Shard::note`]).
/// Parts are taken in order, the journal's lock before them and never while
/// holding them, and no holder of a part waits for anything else: no two
/// wait for each other. Tests: `port7_tests`.
///
/// Measured (Series S, ports 1, 2, 5, 6 on; reports/PORT-PATCH-7.md): the
/// journal's waits 8-9 ms a frame of all threads -> ~0.8 ms (for parts), the
/// lane's 1.0 -> 0.0 ms; with the heaps' records (`crate::port_journal`)
/// the lane works 42.9 -> 40.4 ms and the frame is 1.3-2.9 ms faster in the
/// same run (A/B p7-1, p7-2), 46.1 -> 45.1-45.2 ms across runs.
pub(crate) fn port_journal() -> bool {
    #[cfg(feature = "diagnostics")]
    if let Some(on) = crate::ab::pick("VICTORY_PORT_JOURNAL") {
        return on;
    }
    #[cfg(test)]
    if PORT_JOURNAL_IN_TEST.get() {
        return true;
    }
    // Read here: the switch of renderer port #7.
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("VICTORY_PORT_JOURNAL").is_ok_and(|v| v.trim() == "1"))
}

#[cfg(test)]
thread_local! {
    /// [`port_journal`], for what this thread does.
    pub(crate) static PORT_JOURNAL_IN_TEST: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

thread_local! {
    /// Whether this thread is the submitting lane ("victory-submit").
    static ON_LANE: bool = std::thread::current().name() == Some("victory-submit");
}

/// Renderer port #7's counts since the last line: takings of the journal
/// alone; of them, those that waited and nanoseconds; waits for it shared
/// and nanoseconds; the lane's waits for it (both kinds) and nanoseconds;
/// takings alone found needless and left out; notings done shared; waits for
/// a part and nanoseconds.
static PORT7: [std::sync::atomic::AtomicU64; 12] = [const { std::sync::atomic::AtomicU64::new(0) }; 12];
const P7_ALONE: usize = 0;
/// (A count and its nanoseconds next to it, as the others below.)
const P7_ALONE_WAITS: usize = 1;
const P7_READ_WAITS: usize = 3;
const P7_LANE_WAITS: usize = 5;
const P7_SKIPPED: usize = 7;
const P7_SHARED_NOTES: usize = 8;
const P7_PART_WAITS: usize = 9;

fn port7_count(what: usize, n: u64) {
    PORT7[what].fetch_add(n, std::sync::atomic::Ordering::Relaxed);
}

#[inline]
fn port7_track() -> bool {
    victory_core::logging::stats_enabled() || crate::port_journal::on()
}

/// A wait of kind `what` (a count, its nanoseconds next) that began then.
fn port7_waited(what: usize, began: Option<std::time::Instant>) {
    let Some(began) = began else {
        return;
    };
    let ns = began.elapsed().as_nanos() as u64;
    port7_count(what, 1);
    port7_count(what + 1, ns);
    if what != P7_PART_WAITS && ON_LANE.with(|l| *l) {
        port7_count(P7_LANE_WAITS, 1);
        port7_count(P7_LANE_WAITS + 1, ns);
    }
}

/// Renderer port #7's journal counts, taken ([`crate::port_journal::line`]).
pub(crate) struct Port7Counts([u64; 12]);

pub(crate) fn port_journal_counts() -> Port7Counts {
    Port7Counts(std::array::from_fn(|i| PORT7[i].swap(0, std::sync::atomic::Ordering::Relaxed)))
}

impl Port7Counts {
    /// For the line, per frame.
    pub(crate) fn per_frame(&self, frames: f64) -> String {
        let n = |i: usize| self.0[i] as f64 / frames;
        let ms = |i: usize| self.0[i] as f64 / 1e6 / frames;
        format!(
            "the lane waited for its lock {:.1} times, {:.2} ms; all threads waited to take it alone {:.1} times ({:.2} ms) of {:.1} \
             takings alone, shared {:.1} times ({:.2} ms); {:.1} takings alone found needless, {:.1} notings done shared, {:.1} waits \
             for a part ({:.2} ms)",
            n(P7_LANE_WAITS),
            ms(P7_LANE_WAITS + 1),
            n(P7_ALONE_WAITS),
            ms(P7_ALONE_WAITS + 1),
            n(P7_ALONE),
            n(P7_READ_WAITS),
            ms(P7_READ_WAITS + 1),
            n(P7_SKIPPED),
            n(P7_SHARED_NOTES),
            n(P7_PART_WAITS),
            ms(P7_PART_WAITS + 1),
        )
    }
}

/// Since the last line: waits and nanoseconds of waiting, of all threads, for
/// the ranges held ([`ASKING`]), the journal to read it, the journal to note
/// in it, and the guards (faults of the title's among them).
#[cfg(feature = "diagnostics")]
static WAITS: [[std::sync::atomic::AtomicU64; 2]; 4] = [const { [const { std::sync::atomic::AtomicU64::new(0) }; 2] }; 4];

#[cfg(feature = "diagnostics")]
fn waited<T>(what: usize, f: impl FnOnce() -> T) -> T {
    use std::sync::atomic::Ordering::Relaxed;
    let began = std::time::Instant::now();
    let got = f();
    WAITS[what][0].fetch_add(1, Relaxed);
    WAITS[what][1].fetch_add(began.elapsed().as_nanos() as u64, Relaxed);
    got
}

#[cfg(not(feature = "diagnostics"))]
fn waited<T>(_: usize, f: impl FnOnce() -> T) -> T {
    f()
}

/// [`WAITS`], taken, for the log: per frame.
#[cfg(feature = "diagnostics")]
pub(crate) fn lock_waits(frames: f64) -> String {
    let of = |what: usize| {
        let [n, ns] = [0, 1].map(|i| WAITS[what][i].swap(0, std::sync::atomic::Ordering::Relaxed));
        format!("{:.0} {:.2} ms", n as f64 / frames, ns as f64 / 1e6 / frames)
    };
    format!("ranges held {}, journal read {}, journal noted in {}, guards {}", of(0), of(1), of(2), of(3))
}

/// The page ranges some thread is asking about: asking forgets what it
/// answers, so until the answer is in the journal no other thread may ask
/// about any of the same pages (it would be told they were not written).
/// Taken before the journal's lock, never under it.
struct AskingState {
    held: Vec<(usize, usize)>,
    waiters: usize,
}

static ASKING: (Mutex<AskingState>, Condvar) = (
    Mutex::new(AskingState {
        held: Vec::new(),
        waiters: 0,
    }),
    Condvar::new(),
);

/// Pages held in [`ASKING`] until dropped: either a single contiguous range
/// (`One`, zero allocation) or a sorted disjoint set (`Many`) for coalesced
/// submission-wide askings so disjoint ranges (e.g. descriptor heap sync) do
/// not stall `victory-submit`.
enum Asking {
    One(usize, usize),
    Many(Vec<(usize, usize)>),
}

impl Asking {
    fn hold(first: usize, last: usize) -> Asking {
        let mut state = ASKING.0.lock().unwrap_or_else(|e| e.into_inner());
        if state.held.iter().any(|&(a, b)| a < last && first < b) {
            state = waited(0, || {
                let mut state = state;
                state.waiters += 1;
                while state.held.iter().any(|&(a, b)| a < last && first < b) {
                    state = ASKING.1.wait(state).unwrap_or_else(|e| e.into_inner());
                }
                state.waiters -= 1;
                state
            });
        }
        state.held.push((first, last));
        Asking::One(first, last)
    }

    /// Atomically holds every page range in `ranges` (merged and disjoint),
    /// blocking only while an active asking overlaps one of them.
    fn hold_many(ranges: Vec<(usize, usize)>) -> Asking {
        let ranges = merge_page_ranges(ranges.into_iter().filter(|r| r.0 < r.1).collect());
        if ranges.is_empty() {
            return Asking::Many(Vec::new());
        }
        if ranges.len() == 1 {
            return Asking::hold(ranges[0].0, ranges[0].1);
        }
        let overlaps = |held: &[(usize, usize)]| {
            held.iter().any(|&(ha, hb)| {
                let i = ranges.partition_point(|&(_, rb)| rb <= ha);
                i < ranges.len() && ranges[i].0 < hb
            })
        };
        let mut state = ASKING.0.lock().unwrap_or_else(|e| e.into_inner());
        if overlaps(&state.held) {
            state = waited(0, || {
                let mut state = state;
                state.waiters += 1;
                while overlaps(&state.held) {
                    state = ASKING.1.wait(state).unwrap_or_else(|e| e.into_inner());
                }
                state.waiters -= 1;
                state
            });
        }
        state.held.extend_from_slice(&ranges);
        Asking::Many(ranges)
    }

    /// Everything: an asking for a whole submission.
    fn hold_all() -> Asking {
        Asking::hold(0, usize::MAX)
    }
}

impl Drop for Asking {
    fn drop(&mut self) {
        match self {
            Asking::One(a, b) => {
                let target = (*a, *b);
                let mut state = ASKING.0.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(i) = state.held.iter().position(|&r| r == target) {
                    state.held.swap_remove(i);
                }
                let wake = state.waiters > 0;
                drop(state);
                if wake {
                    ASKING.1.notify_all();
                }
            }
            Asking::Many(ranges) => {
                if ranges.is_empty() {
                    return;
                }
                let mut state = ASKING.0.lock().unwrap_or_else(|e| e.into_inner());
                for &target in ranges.iter() {
                    if let Some(i) = state.held.iter().position(|&r| r == target) {
                        state.held.swap_remove(i);
                    }
                }
                let wake = state.waiters > 0;
                drop(state);
                if wake {
                    ASKING.1.notify_all();
                }
            }
        }
    }
}

thread_local! {
    /// Room for the kernel's answer.
    static FOUND: std::cell::RefCell<Vec<usize>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// Whether an asking walks the pages without the kernel's reset, and resets
/// only the pages it found written after (`VICTORY_ASK_NORESET=1`; off by
/// default). What is answered is the same: a page found written is reset
/// before the caller copies it, so a write after the walk is in the copy or
/// seen by the next asking; a page not found is not reset.
fn no_reset() -> bool {
    #[cfg(feature = "diagnostics")]
    if let Some(on) = crate::ab::pick("VICTORY_ASK_NORESET") {
        return on;
    }
    // Read here: askings that reset only what they found.
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_ASK_NORESET").is_some_and(|v| v == "1"))
}

/// Resets the write watch of the 4 KiB pages at `found` (in order), a run of
/// neighbours at a time.
fn reset_found(found: &[usize]) {
    use windows_sys::Win32::System::Memory::ResetWriteWatch;
    let mut i = 0;
    while i < found.len() {
        let mut k = i + 1;
        while k < found.len() && found[k] == found[k - 1] + KERNEL_PAGE {
            k += 1;
        }
        // SAFETY: pages the kernel just reported write-watched.
        unsafe { ResetWriteWatch(found[i] as *const _, (k - i) * KERNEL_PAGE) };
        i = k;
    }
}

/// Whether a submission's askings are made on several threads at once
/// (`VICTORY_ASK_SPREAD=1`; off by default): the same askings of the same
/// ranges, all held by the asking thread meanwhile.
fn spread() -> bool {
    #[cfg(feature = "diagnostics")]
    if let Some(on) = crate::ab::pick("VICTORY_ASK_SPREAD") {
        return on;
    }
    // Read here: askings on several threads.
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_ASK_SPREAD").is_some_and(|v| v == "1"))
}

/// `each(i)` for every `i` below `n`, on the threads kept for landing if
/// [`spread`] and there are enough; what each returns, in order.
fn spread_each<T: Send>(n: usize, each: impl Fn(usize) -> T + Sync) -> Vec<T> {
    if !spread() || n < 4 {
        return (0..n).map(each).collect();
    }
    let out: Vec<Mutex<Option<T>>> = (0..n).map(|_| Mutex::new(None)).collect();
    crate::land::each_under(n, &|i| {
        let v = each(i);
        *out[i].lock().unwrap_or_else(|e| e.into_inner()) = Some(v);
    });
    out.into_iter().filter_map(|m| m.into_inner().unwrap_or_else(|e| e.into_inner())).collect()
}

/// The pages of `[first, last)` the kernel says were written since it was
/// last asked, in order, each once, with their written parts; `None` if the range is not write-watched
/// memory of one reservation. The caller holds the range ([`Asking`]).
fn kernel_written(first: usize, last: usize) -> Option<Vec<(usize, u16)>> {
    use windows_sys::Win32::System::Memory::GetWriteWatch;
    const WRITE_WATCH_FLAG_RESET: u32 = 1;
    FOUND.with(|found| {
        let mut found = found.borrow_mut();
        let mut count = (last - first) * PAGE / KERNEL_PAGE;
        if found.len() < count {
            found.resize(count, 0);
        }
        let mut granularity = 0;
        #[cfg(feature = "diagnostics")]
        let started = std::time::Instant::now();
        let keep = no_reset();
        // SAFETY: the answer buffer holds `count` entries.
        let failed = unsafe {
            GetWriteWatch(
                if keep { 0 } else { WRITE_WATCH_FLAG_RESET },
                (first * PAGE) as *const _,
                (last - first) * PAGE,
                found.as_mut_ptr().cast(),
                &mut count,
                &mut granularity,
            )
        } != 0;
        #[cfg(feature = "diagnostics")]
        {
            tally(10, u64::from(failed));
            tally(11, started.elapsed().as_nanos() as u64);
        }
        if failed {
            // (On the timeline: how many askings the kernel refuses.)
            crate::timeline::span("asking refused").end();
            return None;
        }
        if keep {
            reset_found(&found[..count]);
        }
        #[cfg(feature = "diagnostics")]
        {
            tally(12, count as u64);
            use crate::copystat::{C, add};
            add(C::Watches, 1);
            add(C::WatchUs, started.elapsed().as_micros() as u64);
            slow(started.elapsed().as_micros() as u64);
            tally(0, 1);
            tally(1, ((last - first) * (PAGE >> 10)) as u64);
        }
        let mut pages: Vec<(usize, u16)> = Vec::new();
        for &at in &found[..count] {
            let (page, part) = (at / PAGE, 1u16 << (at % PAGE / KERNEL_PAGE));
            match pages.last_mut() {
                Some((last, parts)) if *last == page => *parts |= part,
                _ => pages.push((page, part)),
            }
        }
        Some(pages)
    })
}

/// Ranges of one submission closer than this are asked about together
/// (`VICTORY_ASK_NEAR`, on: 512 KiB; `0`: 8 MiB, as before).
///
/// 8 MiB rested on a call that resets written pages costing 30 to 70
/// microseconds whatever its range. Measured apart from the game (a program of
/// its own, 9950X3D, twelve processors busy besides): a call costs 0.3 us, and
/// 0.5 us for every MiB it walks (1.1 with every processor busy), and 1.9 to
/// 3.6 us for a written page that stands alone (the processors are told to
/// forget it; a tenth of that for pages that lie together), however the
/// ranges are cut. So walking 8 MiB that nobody refreshes costs 4 to 9 us, to
/// save a call of 0.3. (On several threads at once the calls wait for each
/// other: 32 of them take one thread 86 us and seven threads 200.)
///
/// What it is worth: not measured in the game. A submission asks about 120 MB
/// on average, 2.1 GB a frame in 300 calls, 3.4 to 3.9 ms of the submitting
/// thread (play-20261128-170540). Cut by this bound, a tenth to a fifth of the
/// walking is between ranges of copies like a captured frame's, picked at
/// random: some 0.1 to 0.4 ms. The frame line says how much there is
/// ([`alone_line`], diagnostics).
///
/// What is asked is every range a submission refreshes, either way. What lies
/// between is asked by whoever refreshes it: its pages stay written in the
/// kernel's account until then.
fn ahead_gap() -> usize {
    #[cfg(test)]
    if let Some(near) = NEAR_IN_TEST.get() {
        return if near { NEAR_GAP } else { WIDE_GAP };
    }
    NEAR_GAP
}

const NEAR_GAP: usize = (512 << 10) / PAGE;
#[cfg(test)]
const WIDE_GAP: usize = (8 << 20) / PAGE;

#[cfg(test)]
thread_local! {
    /// [`ahead_gap`], for what this thread asks.
    pub(crate) static NEAR_IN_TEST: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

/// Since the last frame line: KiB submissions' askings covered that nobody
/// asked for (between ranges asked about together).
#[cfg(feature = "diagnostics")]
static BETWEEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// `ranges` (page ranges) without those that lie in another: what is left to
/// ask about one by one.
fn not_in_another(mut ranges: Vec<(usize, usize)>) -> Vec<(usize, usize)> {
    // By start, the longer first: what lies in another lies in one before it.
    ranges.sort_unstable_by_key(|r| (r.0, std::cmp::Reverse(r.1)));
    let mut furthest = 0;
    ranges.retain(|r| {
        let new = r.1 > furthest;
        furthest = furthest.max(r.1);
        new
    });
    ranges
}

/// The most one asking covers (its answer needs 8 bytes per 4 KiB page).
const AHEAD_MAX: usize = (1 << 30) / PAGE;
/// Asks the kernel about many ranges `(start, end)` at once, before the
/// [`writes`] of each: ranges close together are one asking, and `writes`
/// then answers from the journal until [`ask_ahead_done`]. The world's
/// submissions refresh thousands of host copies (6,664 askings a frame,
/// 456 ms, in run 14). Ranges that are not write-watched, or lie alone, are
/// left to `writes`.
pub(crate) fn ask_ahead(ranges: &[(usize, usize)]) {
    ask_ahead_held(ranges, false);
}

/// Whether a submission-wide [`ask_once`] asking is currently active (in which
/// case per-flush [`ask_ahead`] is a no-op).
pub(crate) fn once_kept() -> bool {
    journal().kept
}

/// Exact `[base, end)` byte bounds of title `MEM_WRITE_WATCH` reservations
/// registered directly by `XMemVirtualAlloc` via [`title_memory_watched`].
/// Kept sorted and non-overlapping so `ask_ahead*` can bound merged
/// `GetWriteWatch` runs to a single reservation with zero `VirtualQuery`
/// syscalls.
static WATCH_RESERVATIONS: RwLock<Vec<(usize, usize)>> = RwLock::new(Vec::new());
/// Fast-path flag so callers skip the `WATCH_RESERVATIONS` lock when empty.
static WATCH_RES_NONEMPTY: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// Sorted, merged 64 KiB page intervals `[first, last)` recently refused as
/// singletons by `kernel_written` (`GetWriteWatch`), bounded and invalidated
/// on all title-memory lifecycle events and self-healing under `writes_of_views`.
static REFUSED_WATCH: RwLock<Vec<(usize, usize)>> = RwLock::new(Vec::new());
/// Fast-path flag so callers skip the `REFUSED_WATCH` lock when empty.
static REFUSED_WATCH_NONEMPTY: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);
const REFUSED_WATCH_CAP: usize = 256;
const REFUSED_WATCH_MAX_PAGES: usize = 4096;

/// Whether byte range `[start, end)` overlaps any registered `MEM_WRITE_WATCH`
/// reservation.
fn overlaps_watch_reservation(start: usize, end: usize) -> bool {
    if start >= end || !WATCH_RES_NONEMPTY.load(std::sync::atomic::Ordering::Acquire) {
        return false;
    }
    let list = WATCH_RESERVATIONS.read().unwrap_or_else(|e| e.into_inner());
    let idx = list.partition_point(|&(b, _)| b < end);
    idx > 0 && list[idx - 1].1 > start
}

/// Records `[first, last)` (64 KiB pages) as refused by `GetWriteWatch` when it
/// is a bounded singleton outside registered `MEM_WRITE_WATCH` reservations.
fn note_refused_watch(first: usize, last: usize) {
    if first >= last
        || last - first > REFUSED_WATCH_MAX_PAGES
        || overlaps_watch_reservation(first.saturating_mul(PAGE), last.saturating_mul(PAGE))
    {
        return;
    }
    let mut list = REFUSED_WATCH.write().unwrap_or_else(|e| e.into_inner());
    let mut merged_first = first;
    let mut merged_last = last;
    let mut start_idx = list.partition_point(|&(a, _)| a < first);
    if start_idx > 0 && list[start_idx - 1].1 >= merged_first {
        start_idx -= 1;
    }
    let mut end_idx = start_idx;
    while end_idx < list.len() && list[end_idx].0 <= merged_last {
        merged_first = merged_first.min(list[end_idx].0);
        merged_last = merged_last.max(list[end_idx].1);
        end_idx += 1;
    }
    if end_idx > start_idx {
        list.splice(start_idx..end_idx, std::iter::once((merged_first, merged_last)));
    } else if list.len() < REFUSED_WATCH_CAP {
        list.insert(start_idx, (merged_first, merged_last));
    }
    REFUSED_WATCH_NONEMPTY.store(!list.is_empty(), std::sync::atomic::Ordering::Release);
}

/// Whether 64 KiB page range `[first, last)` is known to be inside a cached
/// refused `GetWriteWatch` interval.
fn is_refused_watch(first: usize, last: usize) -> bool {
    if first >= last || !REFUSED_WATCH_NONEMPTY.load(std::sync::atomic::Ordering::Acquire) {
        return false;
    }
    let list = REFUSED_WATCH.read().unwrap_or_else(|e| e.into_inner());
    let idx = list.partition_point(|&(a, _)| a <= first);
    idx > 0 && list[idx - 1].1 >= last
}

/// Whether 64 KiB page range `[first, last)` overlaps any cached refused
/// `GetWriteWatch` interval.
fn any_refused_watch_in(first: usize, last: usize) -> bool {
    if first >= last || !REFUSED_WATCH_NONEMPTY.load(std::sync::atomic::Ordering::Acquire) {
        return false;
    }
    let list = REFUSED_WATCH.read().unwrap_or_else(|e| e.into_inner());
    let idx = list.partition_point(|&(_, b)| b <= first);
    idx < list.len() && list[idx].0 < last
}

/// Drops any cached refused-watch interval overlapping `[at, at + len)` (or the
/// page containing `at` when `len == 0`).
fn forget_refused_watch(at: usize, len: usize) {
    if !REFUSED_WATCH_NONEMPTY.load(std::sync::atomic::Ordering::Acquire) {
        return;
    }
    let first = at / PAGE;
    let last = if len == 0 {
        first.saturating_add(1)
    } else {
        at.saturating_add(len).div_ceil(PAGE)
    };
    if first >= last {
        return;
    }
    let hit = {
        let list = REFUSED_WATCH.read().unwrap_or_else(|e| e.into_inner());
        if list.is_empty() {
            REFUSED_WATCH_NONEMPTY.store(false, std::sync::atomic::Ordering::Release);
            return;
        }
        let idx = list.partition_point(|&(a, _)| a < last);
        idx > 0 && list[idx - 1].1 > first
    };
    if !hit {
        return;
    }
    let mut list = REFUSED_WATCH.write().unwrap_or_else(|e| e.into_inner());
    list.retain(|&(a, b)| !(a < last && b > first));
    if list.is_empty() {
        REFUSED_WATCH_NONEMPTY.store(false, std::sync::atomic::Ordering::Release);
    }
}

/// Batched [`forget_refused_watch`] locking `REFUSED_WATCH` once.
fn forget_refused_watch_batch(runs: &[(usize, usize)]) {
    if runs.is_empty() || !REFUSED_WATCH_NONEMPTY.load(std::sync::atomic::Ordering::Acquire) {
        return;
    }
    let mut intervals: Vec<(usize, usize)> = runs
        .iter()
        .filter(|&&(_, len)| len > 0)
        .map(|&(at, len)| (at / PAGE, at.saturating_add(len).div_ceil(PAGE)))
        .filter(|&(first, last)| first < last)
        .collect();
    if intervals.is_empty() {
        return;
    }
    let any_hit = {
        let list = REFUSED_WATCH.read().unwrap_or_else(|e| e.into_inner());
        if list.is_empty() {
            REFUSED_WATCH_NONEMPTY.store(false, std::sync::atomic::Ordering::Release);
            return;
        }
        intervals.iter().any(|&(first, last)| {
            let idx = list.partition_point(|&(a, _)| a < last);
            idx > 0 && list[idx - 1].1 > first
        })
    };
    if !any_hit {
        return;
    }
    intervals.sort_unstable();
    let mut list = REFUSED_WATCH.write().unwrap_or_else(|e| e.into_inner());
    list.retain(|&(a, b)| !intervals.iter().any(|&(first, last)| a < last && b > first));
    if list.is_empty() {
        REFUSED_WATCH_NONEMPTY.store(false, std::sync::atomic::Ordering::Release);
    }
}

/// Records a newly created `MEM_WRITE_WATCH` reservation `[at, at + len)` so
/// `ask_ahead*` knows exact reservation boundaries without calling `VirtualQuery`.
pub fn title_memory_watched(at: usize, len: usize) {
    if len == 0 {
        return;
    }
    let end = at.saturating_add(len);
    {
        let mut list = WATCH_RESERVATIONS.write().unwrap_or_else(|e| e.into_inner());
        list.retain(|&(b, e)| !(b < end && e > at));
        let idx = list.partition_point(|&(b, _)| b < at);
        list.insert(idx, (at, end));
        WATCH_RES_NONEMPTY.store(true, std::sync::atomic::Ordering::Release);
    }
    forget_refused_watch(at, len);
}

/// Removes any registered `MEM_WRITE_WATCH` reservation overlapping
/// Batched [`forget_watch_reservations`] locking `WATCH_RESERVATIONS` once.
fn forget_watch_reservations_batch(runs: &[(usize, usize)]) {
    if runs.is_empty() || !WATCH_RES_NONEMPTY.load(std::sync::atomic::Ordering::Relaxed) {
        return;
    }
    let mut intervals: Vec<(usize, usize)> = runs
        .iter()
        .filter(|&&(_, len)| len > 0)
        .map(|&(at, len)| (at, at.saturating_add(len)))
        .collect();
    if intervals.is_empty() {
        return;
    }
    let any_hit = {
        let list = WATCH_RESERVATIONS.read().unwrap_or_else(|e| e.into_inner());
        if list.is_empty() {
            WATCH_RES_NONEMPTY.store(false, std::sync::atomic::Ordering::Relaxed);
            return;
        }
        intervals.iter().any(|&(at, end)| {
            let idx = list.partition_point(|&(b, _)| b < end);
            idx > 0 && list[idx - 1].1 > at
        })
    };
    if !any_hit {
        return;
    }
    intervals.sort_unstable();
    let mut list = WATCH_RESERVATIONS.write().unwrap_or_else(|e| e.into_inner());
    list.retain(|&(b, e)| !intervals.iter().any(|&(at, end)| b < end && e > at));
    if list.is_empty() {
        WATCH_RES_NONEMPTY.store(false, std::sync::atomic::Ordering::Release);
    }
}

/// `[at, at + len)` (or containing `at` when `len == 0`).
fn forget_watch_reservations(at: usize, len: usize) {
    if !WATCH_RES_NONEMPTY.load(std::sync::atomic::Ordering::Relaxed) {
        return;
    }
    let end = if len == 0 {
        at.saturating_add(1)
    } else {
        at.saturating_add(len)
    };
    let hit = {
        let list = WATCH_RESERVATIONS.read().unwrap_or_else(|e| e.into_inner());
        if list.is_empty() {
            WATCH_RES_NONEMPTY.store(false, std::sync::atomic::Ordering::Relaxed);
            return;
        }
        let idx = list.partition_point(|&(b, _)| b < end);
        idx > 0 && list[idx - 1].1 > at
    };
    if !hit {
        return;
    }
    let mut list = WATCH_RESERVATIONS.write().unwrap_or_else(|e| e.into_inner());
    list.retain(|&(b, e)| !(b < end && e > at));
    if list.is_empty() {
        WATCH_RES_NONEMPTY.store(false, std::sync::atomic::Ordering::Release);
    }
}

#[inline]
fn find_watch_reservation(list: &[(usize, usize)], at: usize) -> Option<(usize, usize)> {
    let idx = list.partition_point(|&(b, _)| b <= at);
    if idx > 0 {
        let (base, end) = list[idx - 1];
        if at < end {
            return Some((base / PAGE, end / PAGE));
        }
    }
    None
}

#[inline]
fn same_watch_reservation_in(
    _list: Option<&[(usize, usize)]>,
    res: Option<(usize, usize)>,
    last: usize,
    piece: (usize, usize),
) -> bool {
    match res {
        Some((rb, re)) => last <= re && piece.0 >= rb && piece.1 <= re,
        None => false,
    }
}

/// Page bounds `(first_page, last_page)` of the registered `MEM_WRITE_WATCH`
/// reservation containing `at`, if any.
#[cfg(test)]
fn registered_watch_reservation(at: usize) -> Option<(usize, usize)> {
    if !WATCH_RES_NONEMPTY.load(std::sync::atomic::Ordering::Acquire) {
        return None;
    }
    let list = WATCH_RESERVATIONS.read().unwrap_or_else(|e| e.into_inner());
    find_watch_reservation(&list, at)
}

/// Whether `piece` may join a merged `GetWriteWatch` run bounded by `res`
/// (registered reservation page bounds of the run's first piece, if any).
#[cfg(test)]
#[inline]
fn same_watch_reservation(res: Option<(usize, usize)>, has_watched: bool, last: usize, piece: (usize, usize)) -> bool {
    match res {
        Some((rb, re)) => last <= re && piece.0 >= rb && piece.1 <= re,
        None => !has_watched || registered_watch_reservation(piece.0 * PAGE).is_none(),
    }
}

/// Coalesces overlapping and same-64 KiB-page ranges so `ask_ahead` and
/// `ask_once` never process redundant overlapping spans, while preserving
/// boundaries between separate `VirtualAlloc` regions.
pub(crate) fn coalesce_ask_ranges(ranges: &[(usize, usize)]) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    coalesce_ask_ranges_into(ranges, &mut out);
    out
}

fn coalesce_ask_ranges_into(ranges: &[(usize, usize)], sorted: &mut Vec<(usize, usize)>) {
    sorted.clear();
    sorted.extend(ranges.iter().copied().filter(|&(a, b)| a < b));
    if sorted.len() <= 1 {
        return;
    }
    sorted.sort_unstable_by_key(|&(a, _)| a);
    let mut write = 0;
    for read in 1..sorted.len() {
        let (a, b) = sorted[read];
        if a < sorted[write].1 || a / PAGE == (sorted[write].1 - 1) / PAGE {
            sorted[write].1 = sorted[write].1.max(b);
        } else {
            write += 1;
            sorted[write] = (a, b);
        }
    }
    sorted.truncate(write + 1);
}

/// [`ask_ahead`]; `held`: the caller holds everything ([`Asking::hold_all`]).
fn ask_ahead_held(ranges: &[(usize, usize)], held: bool) {
    // The submission's one asking stands ([`ask_once`]): what it does not
    // hold is left to `writes`. Check BEFORE allocating/filtering/sorting!
    if journal().kept {
        return;
    }
    let merged = coalesce_ask_ranges(ranges);
    let mut pieces: Vec<(usize, usize)> = Vec::with_capacity(merged.len());
    let asked_of = merged
        .iter()
        // Not view memory known by its bits or soft-page ranges: the kernel
        // would refuse the asking (and, asked together with others, theirs).
        .filter(|r| {
            r.0 < r.1
                && !published(r.0, r.1)
                && !refused_as_view(r.0, r.1)
                && !is_refused_watch(r.0 / PAGE, r.1.div_ceil(PAGE))
                && !gpu_only(r.0, r.1)
                && !crate::soft::involved(r.0, r.1)
        })
        .map(|&(start, end)| (start / PAGE, end.div_ceil(PAGE)));
    pieces.extend(asked_of);
    if pieces.len() < 2 {
        return;
    }
    pieces.sort_unstable();
    let _all = (!held).then(Asking::hold_all);
    let (mut asked, mut written) = (Vec::new(), Vec::new());
    let mut runs = Vec::new();
    let gap = ahead_gap();
    let watched_guard = WATCH_RES_NONEMPTY
        .load(std::sync::atomic::Ordering::Acquire)
        .then(|| WATCH_RESERVATIONS.read().unwrap_or_else(|e| e.into_inner()));
    let watched = watched_guard.as_deref().map(Vec::as_slice);
    let mut i = 0;
    while i < pieces.len() {
        let first = pieces[i].0;
        let mut last = pieces[i].1;
        let res = watched.and_then(|l| find_watch_reservation(l, first * PAGE));
        let mut k = i + 1;
        #[cfg(feature = "diagnostics")]
        let mut between = 0;
        while k < pieces.len()
            && pieces[k].0 <= last + gap
            && last.max(pieces[k].1) - first <= AHEAD_MAX
            && same_watch_reservation_in(watched, res, last, pieces[k])
            && (pieces[k].0 <= last
                || (!VIEWS.any(last, pieces[k].0)
                    && !PROTECTED.any(last, pieces[k].0)
                    && !crate::soft::any(last * PAGE, pieces[k].0 * PAGE)
                    && !any_refused_watch_in(last, pieces[k].0)))
        {
            #[cfg(feature = "diagnostics")]
            {
                between += pieces[k].0.saturating_sub(last);
            }
            last = last.max(pieces[k].1);
            k += 1;
        }
        #[cfg(feature = "diagnostics")]
        if k - i > 1 {
            BETWEEN.fetch_add((between * (PAGE >> 10)) as u64, std::sync::atomic::Ordering::Relaxed);
        }
        runs.push(i..k);
        i = k;
    }
    drop(watched_guard);
    for (a, w) in spread_each(runs.len(), |r| {
        let (mut a, mut w) = (Vec::new(), Vec::new());
        ask_run(&pieces[runs[r].clone()], &mut a, &mut w);
        (a, w)
    }) {
        asked.extend(a);
        written.extend(w);
    }
    note_hot(&written);
    if port_journal() {
        // Renderer port #7: the pages noted shared, under their parts; then
        // the number and the ranges, alone (no shared holder with a lower
        // number is left by then).
        let now = note_shared(&written);
        let mut j = journal_mut();
        j.ahead_asked = now;
        j.ahead.set(asked);
        return;
    }
    let mut j = journal_mut();
    j.ahead_asked = next_asking();
    j.ahead.set(asked);
    let now = j.ahead_asked;
    for (page, parts) in written {
        j.notes.note(page, parts, now);
    }
}

/// Renderer port #7: notes `written` (pages and their parts) as found by an
/// asking with a number taken now, holding the journal shared and their
/// parts for writing; the number.
fn note_shared(written: &[(usize, u16)]) -> u64 {
    let j = journal();
    let mut held = j.notes.hold(shards_of_pages(written.iter().map(|w| w.0)), true);
    let now = next_asking();
    for &(page, parts) in written {
        held.note(page, parts, now);
    }
    port7_count(P7_SHARED_NOTES, 1);
    now
}

/// Whether the kernel would refuse to ask about `[start, end)` for its view
/// memory (renderer port #6): read-only by our hand, or known a view
/// ([`VIEWS`]). Such a range is left to [`writes`], which goes to the guards
/// at once; asked with others it failed their asking too, which was then
/// asked again by halves.
pub(crate) fn refused_as_view(start: usize, end: usize) -> bool {
    if !port_guard() || !light() {
        return false;
    }
    let (first, last) = (start / BLOCK, end.div_ceil(BLOCK));
    let refused = PROTECTED.any(first, last) || VIEWS.any(first, last);
    if refused {
        port6_count(P6_NOT_ASKED, 1);
    }
    refused
}

/// Since the last frame line: the kernel askings that took a millisecond
/// or more, their microseconds, and the longest asking's. An asking walks
/// page tables, some ten microseconds for most ranges; in run 75 the 2,644
/// askings of a frame took 219 ms in the lines where the pass over the
/// heap's views ran long, 25-50 ms in the others. These numbers say
/// whether a few askings wait for something or all of them are slow.
#[cfg(feature = "diagnostics")]
static SLOW: [std::sync::atomic::AtomicU64; 3] = [const { std::sync::atomic::AtomicU64::new(0) }; 3];

#[cfg(feature = "diagnostics")]
fn slow(us: u64) {
    use std::sync::atomic::Ordering::Relaxed;
    if us >= 1000 {
        SLOW[0].fetch_add(1, Relaxed);
        SLOW[1].fetch_add(us, Relaxed);
    }
    SLOW[2].fetch_max(us, Relaxed);
}

/// [`SLOW`], taken.
#[cfg(feature = "diagnostics")]
pub(crate) fn slow_asks() -> [u64; 3] {
    [0, 1, 2].map(|i| SLOW[i].swap(0, std::sync::atomic::Ordering::Relaxed))
}

/// Whether a thread asks, between a submission's askings, about the memory
/// they found written (`VICTORY_ASK_EARLY=<ms>` between its rounds; off
/// unless given: in run cpu-2 the submissions' own askings were none the
/// cheaper for its 650 a frame, 12 to 18 ms where 9 were).
///
/// An asking's cost is the pages it finds written and resets, some 1.4
/// microseconds each, and the title writes 7,000 a frame: the first
/// submission that refreshes its 174 MB heap stood 8 to 10 ms in one call
/// (session play-1125-0203). Asked a little at a time while the title
/// records, the same pages are in the journal when the submission comes, and
/// its own asking finds those written since.
///
/// Nothing is seen later than before: a page goes into the journal as found
/// written by an asking of its own number, as from any thread that asks, and
/// the submission still asks for itself. A page the title writes again after
/// such a round faults once more.
fn early() -> Option<std::time::Duration> {
    static EVERY: std::sync::OnceLock<Option<std::time::Duration>> = std::sync::OnceLock::new();
    *EVERY.get_or_init(|| {
        let ms = match std::env::var("VICTORY_ASK_EARLY") {
            Ok(v) => v.trim().parse::<f64>().unwrap_or(2.0),
            Err(_) => 0.0,
        };
        std::time::Duration::try_from_secs_f64(ms / 1000.0).ok().filter(|d| !d.is_zero())
    })
}

/// The pieces of memory (by [`EARLY_PIECE`] pages) that submissions' askings
/// found written lately: how many pages each, halved every round of 64.
static HOT: Mutex<BTreeMap<usize, u32>> = Mutex::new(BTreeMap::new());
/// The pieces asked in a round, at most.
const EARLY_MOST: usize = 24;
/// The pages of a piece: 2 MiB.
const EARLY_PIECE: usize = (2 << 20) / PAGE;
/// Told when a submission asked.
static HOT_MOVED: Condvar = Condvar::new();

/// Since the last frame line: pieces asked early, the microseconds of it.
static EARLY: [std::sync::atomic::AtomicU64; 2] = [const { std::sync::atomic::AtomicU64::new(0) }; 2];

/// [`EARLY`], taken.
#[cfg(feature = "diagnostics")]
pub(crate) fn early_asks() -> [u64; 2] {
    [0, 1].map(|i| EARLY[i].swap(0, std::sync::atomic::Ordering::Relaxed))
}

/// A submission's asking found `written` (pages).
fn note_hot(written: &[(usize, u16)]) {
    let Some(every) = early() else {
        return;
    };
    let mut hot = HOT.lock().unwrap_or_else(|e| e.into_inner());
    for (page, _) in written {
        let n = hot.entry(page / EARLY_PIECE).or_default();
        *n = (*n + 1).min(1 << 10);
    }
    HOT_MOVED.notify_one();
    drop(hot);
    static STARTED: std::sync::Once = std::sync::Once::new();
    STARTED.call_once(|| {
        let _ = std::thread::Builder::new().name("victory-ask-early".into()).spawn(move || ask_early(every));
    });
}

fn ask_early(every: std::time::Duration) {
    use std::sync::atomic::Ordering::Relaxed;
    // So many rounds without a submission's asking: wait for one.
    const IDLE: u32 = 100;
    let mut round = 0u32;
    let mut idle = 0;
    let mut last = 0u64;
    loop {
        std::thread::sleep(every);
        let pieces: Vec<usize> = {
            let mut hot = HOT.lock().unwrap_or_else(|e| e.into_inner());
            let now = ASKED.load(Relaxed);
            idle = if now == last { idle + 1 } else { 0 };
            while idle > IDLE {
                hot = HOT_MOVED.wait(hot).unwrap_or_else(|e| e.into_inner());
                idle = 0;
            }
            round += 1;
            if round.is_multiple_of(64) {
                hot.retain(|_, n| {
                    *n /= 2;
                    *n > 0
                });
            }
            // The most written: a piece with a few pages is as dear to ask as
            // one with many.
            let mut most: Vec<(u32, usize)> = hot.iter().filter(|h| *h.1 >= 16).map(|(&p, &n)| (n, p)).collect();
            most.sort_unstable_by(|a, b| b.cmp(a));
            most.into_iter().take(EARLY_MOST).map(|(_, p)| p).collect()
        };
        let began = std::time::Instant::now();
        let mut asked = 0;
        for piece in pieces {
            // (A submission's asking stands: what it holds is answered from
            // the journal, and costs nothing here.)
            if published(piece * EARLY_PIECE * PAGE, (piece + 1) * EARLY_PIECE * PAGE) {
                continue;
            }
            asked += 1;
            let _ = writes(piece * EARLY_PIECE * PAGE, (piece + 1) * EARLY_PIECE * PAGE, false);
        }
        EARLY[0].fetch_add(asked, Relaxed);
        EARLY[1].fetch_add(began.elapsed().as_micros() as u64, Relaxed);
        last = ASKED.load(Relaxed);
    }
}

/// The submission's refreshes are done: `writes` asks the kernel again.
pub(crate) fn ask_ahead_done() {
    // Renderer port #7: nothing to change is seen shared.
    if port_journal() {
        let j = journal();
        if j.kept || j.ahead.ranges.is_empty() {
            port7_count(P7_SKIPPED, 1);
            return;
        }
    }
    let mut j = journal_mut();
    if !j.kept {
        j.ahead.clear();
    }
}

/// Whether a submission asks the kernel once, before its first refresh,
/// about every range its lists refresh (`VICTORY_ASK_ONCE=1`; off by
/// default).
///
/// A submission's refreshes are done in groups, between the title's own
/// buffer copies (each copy flushes the refreshes recorded before it), and
/// every group asked the kernel again: 2,644 askings a frame, 70 a
/// submission. With the switch the journal answers all of them from one
/// asking made when the submission starts.
///
/// What changes: memory the title's other threads write while the
/// submission is being prepared is seen by the next submission's asking,
/// not by this one's later groups. What this submission's lists read was
/// written before they were submitted, so before the asking. Our own
/// writes into title memory while preparing are told to the journal
/// ([`wrote`]) or end the asking ([`ask_once_end`]).
pub(crate) fn once() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    // On by default since run 81 (with card buffers: 375-450 ms a frame
    // against 573-647, the picture unchanged over four minutes);
    // `VICTORY_ASK_ONCE=0` asks per range, as before.
    *ON.get_or_init(|| std::env::var_os("VICTORY_ASK_ONCE").is_none_or(|v| v != "0"))
}

/// With [`once`]: asks about `ranges` (everything a submission's lists
/// refresh) in a single pass (coalesced runs + singleton ranges together),
/// and lets that asking stand until [`ask_once_end`].
pub(crate) fn ask_once(ranges: &[(usize, usize)]) {
    if !once() {
        return;
    }
    let spent = crate::timeline::span("asking: ahead");
    ask_once_end();
    let (pieces, runs, bounds) = plan_once_runs(ranges);
    if !runs.is_empty() {
        let _held = Asking::hold_many(bounds);
        run_once_held(&pieces, &runs);
    }
    spent.end();
}

/// Plans coalesced + singleton kernel-ask runs and their exact outer page
/// bounds (`[run_first, run_last)`) before acquiring [`Asking::hold_many`].
fn plan_once_runs(
    ranges: &[(usize, usize)],
) -> (Vec<(usize, usize)>, Vec<std::ops::Range<usize>>, Vec<(usize, usize)>) {
    thread_local! {
        static PLAN_SCRATCH: std::cell::RefCell<(Vec<(usize, usize)>, Vec<(usize, usize)>)> =
            const { std::cell::RefCell::new((Vec::new(), Vec::new())) };
    }
    let mut scratch = PLAN_SCRATCH.with(|s| std::mem::take(&mut *s.borrow_mut()));
    let (filtered, merged) = (&mut scratch.0, &mut scratch.1);
    filtered.clear();
    filtered.extend(ranges.iter().copied().filter(|&(s, e)| {
        s < e
            && !published(s, e)
            && !refused_as_view(s, e)
            && !is_refused_watch(s / PAGE, e.div_ceil(PAGE))
            && !gpu_only(s, e)
            && !crate::soft::involved(s, e)
    }));
    if filtered.is_empty() {
        filtered.clear();
        merged.clear();
        PLAN_SCRATCH.with(|s| *s.borrow_mut() = scratch);
        return (Vec::new(), Vec::new(), Vec::new());
    }
    coalesce_ask_ranges_into(filtered, merged);
    let mut pieces: Vec<(usize, usize)> = Vec::with_capacity(merged.len());
    pieces.extend(
        merged
            .iter()
            .copied()
            .filter(|&(start, end)| start < end)
            .map(|(start, end)| (start / PAGE, end.div_ceil(PAGE))),
    );
    filtered.clear();
    merged.clear();
    if filtered.capacity() > 4096 {
        filtered.shrink_to(4096);
    }
    if merged.capacity() > 4096 {
        merged.shrink_to(4096);
    }
    PLAN_SCRATCH.with(|s| *s.borrow_mut() = scratch);
    if pieces.is_empty() {
        return (Vec::new(), Vec::new(), Vec::new());
    }
    let pieces = not_in_another(pieces);
    let mut runs = Vec::new();
    let mut bounds = Vec::new();
    let gap = ahead_gap();
    let watched_guard = WATCH_RES_NONEMPTY
        .load(std::sync::atomic::Ordering::Acquire)
        .then(|| WATCH_RESERVATIONS.read().unwrap_or_else(|e| e.into_inner()));
    let watched = watched_guard.as_deref().map(Vec::as_slice);
    let mut i = 0;
    while i < pieces.len() {
        let first = pieces[i].0;
        let mut last = pieces[i].1;
        let res = watched.and_then(|l| find_watch_reservation(l, first * PAGE));
        let mut k = i + 1;
        #[cfg(feature = "diagnostics")]
        let mut between = 0;
        while k < pieces.len()
            && pieces[k].0 <= last + gap
            && last.max(pieces[k].1) - first <= AHEAD_MAX
            && same_watch_reservation_in(watched, res, last, pieces[k])
            && (pieces[k].0 <= last
                || (!VIEWS.any(last, pieces[k].0)
                    && !PROTECTED.any(last, pieces[k].0)
                    && !crate::soft::any(last * PAGE, pieces[k].0 * PAGE)
                    && !any_refused_watch_in(last, pieces[k].0)))
        {
            #[cfg(feature = "diagnostics")]
            {
                between += pieces[k].0.saturating_sub(last);
            }
            last = last.max(pieces[k].1);
            k += 1;
        }
        #[cfg(feature = "diagnostics")]
        if k - i > 1 {
            BETWEEN.fetch_add((between * (PAGE >> 10)) as u64, std::sync::atomic::Ordering::Relaxed);
        }
        runs.push(i..k);
        bounds.push((first, last));
        i = k;
    }
    drop(watched_guard);
    (pieces, runs, bounds)
}

/// Collects `(ahead, written)` across coalesced + singleton askings while every
/// page in `runs` is held in [`ASKING`].
fn collect_once_held(pieces: &[(usize, usize)], runs: &[std::ops::Range<usize>]) -> (Vec<(usize, usize)>, Vec<(usize, u16)>) {
    let (mut ahead, mut written) = (Vec::new(), Vec::new());
    #[cfg(feature = "diagnostics")]
    {
        let mut alone_entries: Vec<((usize, usize), usize, u64)> = Vec::new();
        for (a, w, al) in spread_each(runs.len(), |r| {
            let (mut a, mut w, mut al) = (Vec::new(), Vec::new(), Vec::new());
            ask_run_all(&pieces[runs[r].clone()], &mut a, &mut w, &mut al);
            (a, w, al)
        }) {
            ahead.extend(a);
            written.extend(w);
            alone_entries.extend(al);
        }
        alone_batch(&alone_entries);
    }
    #[cfg(not(feature = "diagnostics"))]
    for (a, w) in spread_each(runs.len(), |r| {
        let (mut a, mut w) = (Vec::new(), Vec::new());
        ask_run_all(&pieces[runs[r].clone()], &mut a, &mut w);
        (a, w)
    }) {
        ahead.extend(a);
        written.extend(w);
    }
    (ahead, written)
}

/// Executes planned coalesced + singleton askings while every page in `runs` is
/// held in [`ASKING`].
fn run_once_held(pieces: &[(usize, usize)], runs: &[std::ops::Range<usize>]) {
    let (ahead, written) = collect_once_held(pieces, runs);
    note_hot(&written);
    if port_journal() {
        let now = note_shared(&written);
        let mut j = journal_mut();
        j.ahead_asked = now;
        j.kept = !ahead.is_empty();
        j.ahead.set(ahead);
        return;
    }
    let mut j = journal_mut();
    let now = next_asking();
    j.ahead_asked = now;
    for (page, parts) in written {
        j.notes.note(page, parts, now);
    }
    j.kept = !ahead.is_empty();
    j.ahead.set(ahead);
}

#[cfg(test)]
fn ask_rest(ranges: &[(usize, usize)], held: bool) {
    let _all = (!held).then(Asking::hold_all);
    let mut ahead = {
        let mut j = journal_mut();
        j.ahead.take()
    };
    let mut written = Vec::new();
    let mut alone_ranges: Vec<(usize, usize)> = Vec::new();
    let mut held_ahead = Ahead::new();
    held_ahead.set(std::mem::take(&mut ahead));
    for &(start, end) in ranges {
        if start >= end || published(start, end) || refused_as_view(start, end) || gpu_only(start, end) {
            continue;
        }
        let (first, last) = (start / PAGE, end.div_ceil(PAGE));
        if !held_ahead.holds(first, last) {
            alone_ranges.push((first, last));
        }
    }
    let alone_ranges = not_in_another(alone_ranges);
    let mut ahead = held_ahead.take();
    let answers = spread_each(alone_ranges.len(), |r| {
        let (first, last) = alone_ranges[r];
        kernel_written(first, last)
    });
    for (&(first, last), found) in alone_ranges.iter().zip(answers) {
        if let Some(pages) = found {
            written.extend(pages);
            ahead.push((first, last));
        }
    }
    note_hot(&written);
    if port_journal() {
        let now = note_shared(&written);
        let mut j = journal_mut();
        j.ahead_asked = now;
        j.kept = !ahead.is_empty();
        j.ahead.set(ahead);
        return;
    }
    let mut j = journal_mut();
    let now = next_asking();
    j.ahead_asked = now;
    for (page, parts) in written {
        j.notes.note(page, parts, now);
    }
    j.kept = !ahead.is_empty();
    j.ahead.set(ahead);
}

/// Like [`ask_run`], also asking singleton pieces so [`ask_once`] completes
/// in a single parallel pass and a single journal commit.
fn ask_run_all(
    pieces: &[(usize, usize)],
    asked: &mut Vec<(usize, usize)>,
    written: &mut Vec<(usize, u16)>,
    #[cfg(feature = "diagnostics")] alone_entries: &mut Vec<((usize, usize), usize, u64)>,
) {
    if pieces.is_empty() {
        return;
    }
    if pieces.len() == 1 {
        let (first, last) = pieces[0];
        #[cfg(feature = "diagnostics")]
        let asking = std::time::Instant::now();
        let found = kernel_written(first, last);
        #[cfg(feature = "diagnostics")]
        alone_entries.push((
            (first * PAGE, last * PAGE),
            found.as_ref().map_or(0, Vec::len),
            asking.elapsed().as_micros() as u64,
        ));
        if let Some(pages) = found {
            written.extend(pages);
            asked.push((first, last));
        } else {
            note_refused_watch(first, last);
        }
        return;
    }
    let first = pieces[0].0;
    let last = pieces.iter().map(|p| p.1).max().unwrap_or(first);
    if let Some(pages) = kernel_written(first, last) {
        written.extend(pages);
        asked.push((first, last));
        return;
    }
    let (a, b) = pieces.split_at(pieces.len() / 2);
    #[cfg(feature = "diagnostics")]
    {
        ask_run_all(a, asked, written, alone_entries);
        ask_run_all(b, asked, written, alone_entries);
    }
    #[cfg(not(feature = "diagnostics"))]
    {
        ask_run_all(a, asked, written);
        ask_run_all(b, asked, written);
    }
}

/// Diagnostics: the ranges a submission's asking asks about alone
/// ([`ask_rest`]), by (start, end): askings, 64 KiB pages found written,
/// microseconds.
#[cfg(feature = "diagnostics")]
static ALONE: Mutex<Option<std::collections::HashMap<(usize, usize), (u64, u64, u64)>>> = Mutex::new(None);

#[cfg(feature = "diagnostics")]
fn alone_batch(entries: &[((usize, usize), usize, u64)]) {
    if entries.is_empty() {
        return;
    }
    let mut all = ALONE.lock().unwrap_or_else(|e| e.into_inner());
    let map = all.get_or_insert_with(Default::default);
    for &(range, pages, us) in entries {
        let e = map.entry(range).or_default();
        *e = (e.0 + 1, e.1 + pages as u64, e.2 + us);
    }
}

/// Diagnostics, for the frame lines: [`ALONE`] per frame, the busiest.
#[cfg(feature = "diagnostics")]
pub(crate) fn alone_line(frames: f64) {
    let all = ALONE.lock().unwrap_or_else(|e| e.into_inner()).take().unwrap_or_default();
    if all.is_empty() {
        return;
    }
    let (n, pages, us) = all.values().fold((0, 0, 0), |s, v| (s.0 + v.0, s.1 + v.1, s.2 + v.2));
    let mut all: Vec<_> = all.into_iter().collect();
    all.sort_unstable_by_key(|(_, v)| std::cmp::Reverse(v.2));
    let top: Vec<String> = all
        .iter()
        .take(12)
        .map(|((s, e), (k, p, u))| {
            format!("{s:#x}+{:#x} {:.1}x {:.1} pages {:.2} ms", e - s, *k as f64 / frames, *p as f64 / frames, *u as f64 / 1e3 / frames)
        })
        .collect();
    let between = BETWEEN.swap(0, std::sync::atomic::Ordering::Relaxed);
    tracing::info!(
        "ranges a submission's asking asks about alone, per frame: {:.1} askings of {} ranges, {:.1} pages of 64 KiB found written, \
         {:.2} ms; {:.1} MB that nobody asked for between those asked about together (VICTORY_ASK_NEAR); the costliest: {}",
        n as f64 / frames,
        all.len(),
        pages as f64 / frames,
        us as f64 / 1e3 / frames,
        between as f64 / 1024.0 / frames,
        top.join("; ")
    );
}

/// The submission's one asking stands no longer: its refreshes are done,
/// or title memory was written in a way the journal was not told.
pub(crate) fn ask_once_end() {
    // Renderer port #7: none standing is seen shared.
    if port_journal() && !journal().kept {
        port7_count(P7_SKIPPED, 1);
        return;
    }
    let mut j = journal_mut();
    if j.kept {
        j.kept = false;
        j.ahead.clear();
    }
}

/// We wrote title memory `[at, at + len)` while a submission's one asking
/// stands (the title's buffer copies, done at submission): its pages count
/// as written after that asking, so the refreshes that follow copy them.
pub(crate) fn wrote(at: usize, len: usize) {
    if len != 0 {
        note_our_write(at, len);
        crate::recomp_mem::invalidate_synced(at as u64, len as u64);
    }
    // Renderer port #7: with no asking standing there is nothing to note,
    // which is seen shared. (Standing, its number moves: alone, as before.)
    if port_journal() && (len == 0 || !journal().kept) {
        port7_count(P7_SKIPPED, 1);
        return;
    }
    let mut j = journal_mut();
    if !j.kept || len == 0 {
        return;
    }
    let now = next_asking();
    // What is copied from now on counts as copied after these writes (fork
    // PR 410): answers older than the writes in them made every refresh
    // until the next asking copy the pages again.
    j.ahead_asked = now;
    for page in at / PAGE..at.saturating_add(len).div_ceil(PAGE) {
        j.notes.note(page, WHOLE, now);
    }
    for (_, others) in elsewhere(at, len) {
        for other in others {
            j.notes.note(other / PAGE, WHOLE, now);
        }
    }
}

// ---------------------------------------------------------------------------
// R2: submission-time asking and our-write invalidation tracking.

/// Buckets for [`DIRECT_WRITE_BUCKET`] and [`ANY_WRITE_BUCKET`]: 256 KiB per
/// bucket (`NEWEST_SHIFT`), 16 GiB of address space before two places share
/// one (sharing only makes the check more conservative).
const OUR_WRITE_BUCKETS: usize = 1 << 16;

/// Monotonic generation for our own writes to title memory (landings, title
/// copies, read-backs, kernel reads, remaps).
static OUR_WRITE_NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
/// Generation bumped when a step may write anywhere in title memory (`Step::Run`).
static OUR_WRITE_GLOBAL: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
/// Number of direct writes of ours currently in flight (`OurWriteGuard` / `KernelWrite`).
static OUR_WRITES_ACTIVE: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
/// Per 256 KiB bucket: latest generation of a direct write of ours (one that
/// sets kernel write-watch bits or changes mappings without noting the journal).
static DIRECT_WRITE_BUCKET: [std::sync::atomic::AtomicU64; OUR_WRITE_BUCKETS] =
    [const { std::sync::atomic::AtomicU64::new(0) }; OUR_WRITE_BUCKETS];
/// Per 256 KiB bucket: latest generation of any write of ours, including
/// `landed_beside` (which notes the journal, so early asks need not re-ask the
/// kernel, while early fills must re-read title memory).
static ANY_WRITE_BUCKET: [std::sync::atomic::AtomicU64; OUR_WRITE_BUCKETS] =
    [const { std::sync::atomic::AtomicU64::new(0) }; OUR_WRITE_BUCKETS];

/// Whether our own writes are noted at all: only where something is prepared
/// ahead that they may make stale. (Landings, our buffer copies and the
/// title's reads come by some ten thousand times a frame. The same answer for
/// the whole run: what a guard begins it ends.)
fn our_writes_noted() -> bool {
    cfg!(test) || crate::host::prep::wanted()
}

fn bump_write_buckets(table: &[std::sync::atomic::AtomicU64; OUR_WRITE_BUCKETS], first: usize, last: usize, epoch: u64) {
    if first >= last {
        return;
    }
    let (a, b) = (first >> NEWEST_SHIFT, (last - 1) >> NEWEST_SHIFT);
    if b - a >= OUR_WRITE_BUCKETS {
        OUR_WRITE_GLOBAL.fetch_max(epoch, std::sync::atomic::Ordering::AcqRel);
        return;
    }
    for bucket in a..=b {
        table[bucket & (OUR_WRITE_BUCKETS - 1)].fetch_max(epoch, std::sync::atomic::Ordering::AcqRel);
    }
}

fn buckets_clean(
    table: &[std::sync::atomic::AtomicU64; OUR_WRITE_BUCKETS],
    first: usize,
    last: usize,
    gen_before: u64,
) -> bool {
    if first >= last {
        return true;
    }
    if OUR_WRITE_GLOBAL.load(std::sync::atomic::Ordering::Acquire) > gen_before {
        return false;
    }
    if OUR_WRITES_ACTIVE.load(std::sync::atomic::Ordering::SeqCst) > 0 {
        return false;
    }
    let (a, b) = (first >> NEWEST_SHIFT, (last - 1) >> NEWEST_SHIFT);
    if b - a >= NEWEST_MOST {
        return false;
    }
    (a..=b).all(|bucket| table[bucket & (OUR_WRITE_BUCKETS - 1)].load(std::sync::atomic::Ordering::Acquire) <= gen_before)
}

/// Snapshot of our-write generation before an early asking or early copy begins.
pub(crate) fn our_write_gen() -> u64 {
    OUR_WRITE_NEXT.load(std::sync::atomic::Ordering::Acquire)
}

/// RAII guard held around a direct write of ours into title memory `[at, at + len)`.
/// While held, `OUR_WRITES_ACTIVE > 0`; on drop (after the bytes are in title
/// memory), bumps both `DIRECT_WRITE_BUCKET` and `ANY_WRITE_BUCKET` for the
/// range and any aliases so any earlier early-ask/fill/texture covering it is
/// re-checked at the submission's turn.
pub(crate) struct OurWriteGuard {
    at: usize,
    len: usize,
}

impl Drop for OurWriteGuard {
    fn drop(&mut self) {
        if self.len == 0 || !our_writes_noted() {
            return;
        }
        note_our_write(self.at, self.len);
        OUR_WRITES_ACTIVE.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
    }
}

/// Begins a direct write of ours into title memory `[at, at + len)`.
pub(crate) fn our_write_guard(at: usize, len: usize) -> OurWriteGuard {
    if len != 0 && our_writes_noted() {
        OUR_WRITES_ACTIVE.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }
    OurWriteGuard { at, len }
}

/// Notes that our own code directly wrote or remapped `[at, at + len)`.
pub(crate) fn note_our_write(at: usize, len: usize) {
    crate::finals::written(at, len);
    if len == 0 || !our_writes_noted() {
        return;
    }
    let epoch = OUR_WRITE_NEXT.fetch_add(1, std::sync::atomic::Ordering::AcqRel) + 1;
    let (first, last) = (at / PAGE, at.saturating_add(len).div_ceil(PAGE));
    bump_write_buckets(&DIRECT_WRITE_BUCKET, first, last, epoch);
    bump_write_buckets(&ANY_WRITE_BUCKET, first, last, epoch);
    for (_, others) in elsewhere(at, len) {
        for other in others {
            let p = other / PAGE;
            bump_write_buckets(&DIRECT_WRITE_BUCKET, p, p + 1, epoch);
            bump_write_buckets(&ANY_WRITE_BUCKET, p, p + 1, epoch);
        }
    }
}

/// Coalesced [`note_our_write`] over multiple `spans` and pre-collected peer
/// `alias_pages` under a single epoch increment.
fn note_our_write_batch(spans: &[(usize, usize)], alias_pages: &[usize]) {
    crate::finals::written_batch(spans);
    if spans.is_empty() || !our_writes_noted() {
        return;
    }
    let epoch = OUR_WRITE_NEXT.fetch_add(1, std::sync::atomic::Ordering::AcqRel) + 1;
    for &(at, len) in spans {
        if len == 0 {
            continue;
        }
        let (first, last) = (at / PAGE, at.saturating_add(len).div_ceil(PAGE));
        bump_write_buckets(&DIRECT_WRITE_BUCKET, first, last, epoch);
        bump_write_buckets(&ANY_WRITE_BUCKET, first, last, epoch);
    }
    for &other in alias_pages {
        let p = other / PAGE;
        bump_write_buckets(&DIRECT_WRITE_BUCKET, p, p + 1, epoch);
        bump_write_buckets(&ANY_WRITE_BUCKET, p, p + 1, epoch);
    }
}

/// Notes that `landed_beside` wrote `spans` (and their aliases) via another
/// view: `JOURNAL.notes` already has those pages, so only `ANY_WRITE_BUCKET`
/// is bumped (invalidating early fills without forcing a kernel
/// `GetWriteWatch` re-ask).
fn note_beside_write(spans: &[(usize, usize)], aliases: &[(usize, Vec<usize>)]) {
    for &(at, len) in spans {
        crate::finals::written(at, len);
    }
    if spans.is_empty() || !our_writes_noted() {
        return;
    }
    let epoch = OUR_WRITE_NEXT.fetch_add(1, std::sync::atomic::Ordering::AcqRel) + 1;
    for &(at, len) in spans {
        if len == 0 {
            continue;
        }
        let (first, last) = (at / PAGE, at.saturating_add(len).div_ceil(PAGE));
        bump_write_buckets(&ANY_WRITE_BUCKET, first, last, epoch);
    }
    for (_, others) in aliases {
        for &other in others {
            let p = other / PAGE;
            bump_write_buckets(&ANY_WRITE_BUCKET, p, p + 1, epoch);
        }
    }
}

/// The card wrote title memory `[at, at + len)`, which it has in place, with
/// nothing for the write watch to know: fills made ahead from it are made
/// again.
pub(crate) fn note_other_bytes(at: usize, len: usize) {
    if len != 0 && our_writes_noted() {
        note_beside_write(&[(at, len)], &elsewhere(at, len));
    }
}

/// The runtime's table shows other pages at `[at, at + len)`, or none: fills
/// made ahead from there are made again. (No lock is taken: the runtime holds
/// its table's.)
pub(crate) fn note_other_pages(at: usize, len: usize) {
    if len != 0 {
        note_beside_write(&[(at, len)], &[]);
    }
}

/// Batched [`note_other_pages`] updating write-buckets across all `runs` under a single epoch.
pub(crate) fn note_other_pages_batch(runs: &[(usize, usize)]) {
    if !runs.is_empty() {
        note_beside_write(runs, &[]);
    }
}

/// Notes a write of ours whose destination range is unknown (e.g. `Step::Run`):
/// invalidates every earlier early ask and fill.
pub(crate) fn note_global_our_write() {
    if !our_writes_noted() {
        return;
    }
    let epoch = OUR_WRITE_NEXT.fetch_add(1, std::sync::atomic::Ordering::AcqRel) + 1;
    OUR_WRITE_GLOBAL.fetch_max(epoch, std::sync::atomic::Ordering::AcqRel);
}

/// Whether no direct write of ours (landing, title copy, remap, kernel read)
/// touched 64 KiB pages `[first, last)` after `gen_before`, nor is any direct
/// write currently in flight.
pub(crate) fn our_direct_writes_clean(first: usize, last: usize, gen_before: u64) -> bool {
    buckets_clean(&DIRECT_WRITE_BUCKET, first, last, gen_before)
}

/// Whether no write of ours (including `landed_beside`) touched byte range
/// `[start, end)` after `gen_before`, nor is any direct write in flight.
pub(crate) fn our_any_writes_clean(start: usize, end: usize, gen_before: u64) -> bool {
    if start >= end {
        return true;
    }
    buckets_clean(&ANY_WRITE_BUCKET, start / PAGE, end.div_ceil(PAGE), gen_before)
}

thread_local! {
    /// Per-thread ahead-asked page ranges for R2 early-copy workers: checked
    /// alongside `JOURNAL.ahead` so early copies answer from `JOURNAL.notes`
    /// without touching the lane's `JOURNAL.ahead` / `JOURNAL.kept`.
    static LOCAL_AHEAD: std::cell::RefCell<Option<Ahead>> = const { std::cell::RefCell::new(None) };
}

fn local_ahead_holds(first: usize, last: usize) -> bool {
    LOCAL_AHEAD.with(|cell| cell.borrow().as_ref().is_some_and(|ahead| ahead.holds(first, last)))
}

/// Runs `f` with `covered` (sorted, merged 64 KiB page ranges from an
/// [`EarlyAsk`]) installed in this thread's `LOCAL_AHEAD`.
pub(crate) fn with_local_ahead<R>(covered: &[(usize, usize)], f: impl FnOnce() -> R) -> R {
    struct Reset(Option<Ahead>);
    impl Drop for Reset {
        fn drop(&mut self) {
            LOCAL_AHEAD.with(|cell| *cell.borrow_mut() = self.0.take());
        }
    }
    let mut ahead = Ahead::new();
    ahead.set(covered.to_vec());
    let prev = LOCAL_AHEAD.with(|cell| cell.borrow_mut().replace(ahead));
    let _reset = Reset(prev);
    f()
}

/// Whether sorted, merged 64 KiB page ranges `covered` cover byte span `[from, to)`.
pub(crate) fn ahead_covers(covered: &[(usize, usize)], from: usize, to: usize) -> bool {
    if from >= to {
        return true;
    }
    let first = from / PAGE;
    let last = to.div_ceil(PAGE);
    let i = covered.partition_point(|r| r.0 <= first);
    i > 0 && covered[i - 1].1 >= last
}

/// Result of asking the kernel write watch at submission time (R2).
pub(crate) struct EarlyAsk {
    /// Journal asking number under which dirty pages were noted.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) asked_at: u64,
    /// Snapshot of [`our_write_gen`] captured before any `GetWriteWatch` call.
    pub(crate) our_write_gen: u64,
    /// Sorted, merged 64 KiB page ranges `(first, last)` asked from the kernel.
    pub(crate) covered: Vec<(usize, usize)>,
    /// Number of kernel-asked ranges covered.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) asked_ranges: u64,
    /// Number of 64 KiB pages found written during the early ask.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) written_pages: u64,
}

impl EarlyAsk {
    /// Whether `covered` holds 64 KiB page range `[first, last)`.
    pub(crate) fn holds(&self, first: usize, last: usize) -> bool {
        let i = self.covered.partition_point(|r| r.0 <= first);
        i > 0 && self.covered[i - 1].1 >= last
    }
}

/// Merges overlapping or adjacent `(first, last)` page ranges in sorted order, in-place.
pub(crate) fn merge_page_ranges(mut ranges: Vec<(usize, usize)>) -> Vec<(usize, usize)> {
    ranges.retain(|r| r.0 < r.1);
    ranges.sort_unstable();
    let mut write = 0usize;
    for i in 0..ranges.len() {
        let (first, last) = ranges[i];
        if write > 0 && first <= ranges[write - 1].1 {
            ranges[write - 1].1 = ranges[write - 1].1.max(last);
        } else {
            ranges[write] = (first, last);
            write += 1;
        }
    }
    ranges.truncate(write);
    ranges
}

/// Whether `[start, end)` is skipped by kernel write-watch askings (empty,
/// already published by guards, known view memory, GPU-only, or soft-table
/// pages which have no kernel write-watch).
pub(crate) fn skipped_by_kernel(start: usize, end: usize) -> bool {
    start >= end
        || published(start, end)
        || refused_as_view(start, end)
        || is_refused_watch(start / PAGE, end.div_ceil(PAGE))
        || gpu_only(start, end)
        || crate::soft::involved(start, end)
}

/// Asks the kernel write watch about `ranges` (byte spans `(start, end)`)
/// ahead of a submission's turn on the lane (R2). Never acquires
/// `Asking::hold_all()` and never touches `JOURNAL.ahead` / `JOURNAL.kept`.
/// Notes every dirty page into `JOURNAL.notes` under a fresh monotonic asking
/// number so no write is ever lost for any earlier or later submission.
/// Checks `stop` between kernel runs so it yields promptly if the lane reaches
/// this submission.
///
/// Each run's answer is noted while its pages are still held ([`ASKING`]): the
/// asking forgets what it answers, and who asks about one of them before the
/// answer is in (the lane for a submission ahead of this one, a worker for
/// another) would be told that nothing was written, and copy nothing.
pub(crate) fn ask_early_ranges(ranges: &[(usize, usize)], stop: &std::sync::atomic::AtomicBool) -> EarlyAsk {
    let gen_before = our_write_gen();
    let mut pieces: Vec<(usize, usize)> = Vec::with_capacity(ranges.len());
    for &(start, end) in ranges {
        if start < end
            && !published(start, end)
            && !refused_as_view(start, end)
            && !is_refused_watch(start / PAGE, end.div_ceil(PAGE))
            && !gpu_only(start, end)
            && !crate::soft::involved(start, end)
        {
            pieces.push((start / PAGE, end.div_ceil(PAGE)));
        }
    }
    if pieces.is_empty() {
        return EarlyAsk {
            asked_at: 0,
            our_write_gen: gen_before,
            covered: Vec::new(),
            asked_ranges: 0,
            written_pages: 0,
        };
    }
    let pieces = not_in_another(pieces);
    let gap = ahead_gap();
    let watched_guard = WATCH_RES_NONEMPTY
        .load(std::sync::atomic::Ordering::Acquire)
        .then(|| WATCH_RESERVATIONS.read().unwrap_or_else(|e| e.into_inner()));
    let watched = watched_guard.as_deref().map(Vec::as_slice);
    let mut runs: Vec<std::ops::Range<usize>> = Vec::new();
    let mut i = 0;
    while i < pieces.len() {
        let first = pieces[i].0;
        let mut last = pieces[i].1;
        let res = watched.and_then(|l| find_watch_reservation(l, first * PAGE));
        let mut k = i + 1;
        while k < pieces.len()
            && pieces[k].0 <= last + gap
            && last.max(pieces[k].1) - first <= AHEAD_MAX
            && same_watch_reservation_in(watched, res, last, pieces[k])
            && (pieces[k].0 <= last
                || (!VIEWS.any(last, pieces[k].0)
                    && !PROTECTED.any(last, pieces[k].0)
                    && !crate::soft::any(last * PAGE, pieces[k].0 * PAGE)
                    && !any_refused_watch_in(last, pieces[k].0)))
        {
            last = last.max(pieces[k].1);
            k += 1;
        }
        runs.push(i..k);
        i = k;
    }
    drop(watched_guard);
    let mut asked: Vec<(usize, usize)> = Vec::new();
    let (mut asked_at, mut written_pages) = (0, 0);
    for run in runs {
        if stop.load(std::sync::atomic::Ordering::Relaxed) {
            break;
        }
        let mut written: Vec<(usize, u16)> = Vec::new();
        let slice = &pieces[run];
        let run_first = slice[0].0;
        let run_last = slice.iter().map(|p| p.1).max().unwrap_or(run_first);
        let _hold = Asking::hold(run_first, run_last);
        if slice.len() >= 2 {
            let before = asked.len();
            ask_run(slice, &mut asked, &mut written);
            // Any individual piece not covered by `ask_run` (e.g., a split left
            // a single piece alone) is asked here too so it joins `covered`.
            let mut covered_now = Ahead::new();
            covered_now.set(asked[before..].to_vec());
            let mut singles: Vec<(usize, usize)> = slice
                .iter()
                .copied()
                .filter(|&(f, l)| !covered_now.holds(f, l))
                .collect();
            singles = not_in_another(singles);
            for (f, l) in singles {
                if let Some(pages) = kernel_written(f, l) {
                    written.extend(pages);
                    asked.push((f, l));
                } else {
                    note_refused_watch(f, l);
                }
            }
        } else {
            let (f, l) = slice[0];
            if let Some(pages) = kernel_written(f, l) {
                written.extend(pages);
                asked.push((f, l));
            } else {
                note_refused_watch(f, l);
            }
        }
        note_hot(&written);
        written_pages += written.len() as u64;
        // (With nothing to note the journal's lock is not taken alone.)
        if port_journal() || written.is_empty() {
            asked_at = note_shared(&written);
        } else {
            let mut j = journal_mut();
            asked_at = next_asking();
            for (page, parts) in written {
                j.notes.note(page, parts, asked_at);
            }
        }
    }
    let covered = merge_page_ranges(asked);
    let asked_ranges = covered.len() as u64;
    EarlyAsk { asked_at, our_write_gen: gen_before, covered, asked_ranges, written_pages }
}

/// Counts from [`install_early_and_ask`].
#[derive(Default, Clone, Copy)]
pub(crate) struct EarlyInstallStats {
    pub(crate) reused_ranges: u64,
    pub(crate) missing_ranges: u64,
    pub(crate) check_diffs: u64,
    pub(crate) check_pages: u64,
}

/// On the lane, installs `valid_covered` (64 KiB page ranges already asked at
/// submit and verified free of intervening our-writes and wait-floor advances)
/// and asks the kernel only for `missing_ranges` (byte spans).
///
/// With `check == true`, re-asks every range in `valid_covered` from the
/// kernel at the turn, counts and logs any pages found written between submit
/// and the turn, and notes them into the journal so check mode is lossless.
pub(crate) fn install_early_and_ask(
    valid_covered: &[(usize, usize)],
    missing_ranges: &[(usize, usize)],
    check: bool,
) -> EarlyInstallStats {
    if !once() {
        return EarlyInstallStats::default();
    }
    let mut stats = EarlyInstallStats {
        reused_ranges: valid_covered.len() as u64,
        missing_ranges: missing_ranges.len() as u64,
        ..Default::default()
    };
    ask_once_end();
    let mut all_covered: Vec<(usize, usize)> = valid_covered.to_vec();
    let mut extra_written: Vec<(usize, u16)> = Vec::new();
    // Hold only the exact page ranges we will ask about (`valid_covered` when
    // verifying + planned missing runs), avoiding false stalls behind disjoint
    // askings such as descriptor-heap fallback sync.
    let checks = check && !valid_covered.is_empty();
    let (pieces, runs, mut hold_bounds) = if !missing_ranges.is_empty() {
        plan_once_runs(missing_ranges)
    } else {
        (Vec::new(), Vec::new(), Vec::new())
    };
    if checks {
        hold_bounds.extend_from_slice(valid_covered);
    }
    let _held = (!hold_bounds.is_empty()).then(|| Asking::hold_many(hold_bounds));
    if checks {
        for &(first, last) in valid_covered {
            if let Some(pages) = kernel_written(first, last)
                && !pages.is_empty()
            {
                stats.check_diffs += 1;
                stats.check_pages += pages.len() as u64;
                static LOGGED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
                if LOGGED.fetch_add(1, std::sync::atomic::Ordering::Relaxed) < 32 {
                    tracing::warn!(
                        range = format_args!("{:#x}..{:#x}", first * PAGE, last * PAGE),
                        pages = pages.len(),
                        first_page = format_args!("{:#x}", pages[0].0 * PAGE),
                        "R2 check mode: pages written between submit-time ask and turn"
                    );
                }
                extra_written.extend(pages);
            }
        }
    }
    let (newly, mut written) = if !runs.is_empty() {
        collect_once_held(&pieces, &runs)
    } else {
        (Vec::new(), Vec::new())
    };
    if !newly.is_empty() {
        all_covered.extend(newly);
    }
    let all_covered = merge_page_ranges(all_covered);
    if !written.is_empty() {
        note_hot(&written);
    }
    if !extra_written.is_empty() {
        written.extend(extra_written);
    }
    if port_journal() {
        let now = if !written.is_empty() { note_shared(&written) } else { next_asking() };
        let mut j = journal_mut();
        j.ahead_asked = now;
        j.kept = !all_covered.is_empty();
        j.ahead.set(all_covered);
        return stats;
    }
    let mut j = journal_mut();
    let now = next_asking();
    for (page, parts) in written {
        j.notes.note(page, parts, now);
    }
    j.ahead_asked = now;
    j.kept = !all_covered.is_empty();
    j.ahead.set(all_covered);
    stats
}

/// The blocks of `[at, at + len)` whose pages the title shows at other
/// addresses too, and there.
fn elsewhere(at: usize, len: usize) -> Vec<(usize, Vec<usize>)> {
    if !view_guard() || len == 0 {
        return Vec::new();
    }
    crate::inplace::shown_elsewhere(at / BLOCK * BLOCK, at.saturating_add(len))
}

/// One kernel asking for `pieces` (page ranges in order); by halves if it
/// fails, as a run across two reservations or into memory that is not
/// write-watched does. A piece alone is left to [`writes`]. Adds what was
/// asked to `asked` and the pages found written to `written`.
fn ask_run(pieces: &[(usize, usize)], asked: &mut Vec<(usize, usize)>, written: &mut Vec<(usize, u16)>) {
    if pieces.len() < 2 {
        return;
    }
    let first = pieces[0].0;
    let last = pieces.iter().map(|p| p.1).max().unwrap_or(first);
    if let Some(pages) = kernel_written(first, last) {
        written.extend(pages);
        asked.push((first, last));
        return;
    }
    let (a, b) = pieces.split_at(pieces.len() / 2);
    ask_run(a, asked, written);
    ask_run(b, asked, written);
}

/// What [`writes`] would say of `[start, end)` from the journal alone, if
/// the range lies in one asked ahead ([`ask_ahead`], [`ask_once`]): the
/// pages written since tracking began and the asking that last found each
/// written, with the number of the asking that stands (as [`writes`] gives
/// it). `None` if the kernel would have to be asked.
pub(crate) fn asked(start: usize, end: usize) -> Option<(u64, Vec<(usize, u64)>)> {
    // (The runtime's table's changes are not in the journal: `writes`.)
    if crate::soft::involved(start, end) {
        return None;
    }
    let (first, last) = (start / PAGE, end.div_ceil(PAGE));
    let j = journal();
    j.ahead.holds(first, last).then(|| (j.ahead_asked, j.notes.range(first, last)))
}

/// The pages of `[start, end)` (whole pages) as last written, for pages
/// written since tracking began: `(page number, asking)` in page order, and
/// this asking's number, which is higher than any in the list but those the
/// kernel just reported. `None` if the memory is not write-watched (nor,
/// with `guarded`, view memory, which is then guarded).
pub(crate) fn writes(start: usize, end: usize, guarded: bool) -> Option<(u64, Vec<(usize, u64)>)> {
    // Only the GPU uses it: never written by the title, whatever shows it
    // (also through the runtime's table: as without it).
    if gpu_only(start, end) {
        return Some((next_asking(), Vec::new()));
    }
    // Shown by the runtime's table (`crate::soft`) in part or whole: no view
    // to ask about there; its changes are the runtime's notices, put into
    // what the guards say of the rest.
    if crate::soft::involved(start, end) {
        // Alone: nothing else to ask.
        if let Some(known) = crate::soft::writes(start, end) {
            return Some(known);
        }
        crate::soft::before_merge(start, end);
        return writes_of_views(start, end, guarded, true).map(|answer| crate::soft::merge(start, end, answer));
    }
    writes_of_views(start, end, guarded, false)
}

fn published_or_soft(first: usize, last: usize) -> bool {
    if !light() {
        return false;
    }
    if first >= last {
        return true;
    }
    for word in first / 64..last.div_ceil(64) {
        let of = in_word(word * 64, first, last);
        let known = (PUBLISHED.word(word) & !BESIDE.word(word)) | crate::soft::table_word(word);
        if of & !known != 0 {
            return false;
        }
    }
    true
}

/// [`writes`] as the guards and the kernel answer it.
fn writes_of_views(start: usize, end: usize, guarded: bool, skip_soft: bool) -> Option<(u64, Vec<(usize, u64)>)> {
    // Only the GPU uses it: watched, and never written by the title. (No
    // guard is set, nor the kernel asked.)
    if gpu_only(start, end) {
        return Some((next_asking(), Vec::new()));
    }
    let (first, last) = (start / PAGE, end.div_ceil(PAGE));
    // Asked ahead with the submission's other ranges: the journal has it.
    // (The standing number changes only with the journal held alone, so its
    // notes are all in: a part at a time will do.)
    let ahead = |j: &Journal| j.ahead.holds(first, last).then(|| (j.ahead_asked, j.notes.range(first, last)));
    // A fresh number and the notes of the range, its parts held meanwhile
    // (renderer port #7, switch or not: who notes shared takes its number
    // holding the parts it notes in).
    let fresh = || {
        let j = journal();
        let held = j.notes.hold(shards_of(first, last), false);
        (next_asking(), held.range(first, last))
    };
    if let Some(known) = ahead(&journal()) {
        return Some(known);
    }
    if local_ahead_holds(first, last) {
        return Some(fresh());
    }
    // Read-only since an asking noted it: the bits first, then the journal.
    if guarded && if skip_soft { published_or_soft(first, last) } else { published(start, end) } {
        #[cfg(feature = "diagnostics")]
        {
            tally(2, 1);
            crate::faultbook::note(crate::faultbook::What::Known, first, last, 0);
        }
        return Some(fresh());
    }
    // Renderer port #6: view memory, which the kernel would refuse, and the
    // caller does not ask the guards (textures, which then guard by a way of
    // their own): no kernel call, ~300 a frame (run guard-2).
    if !guarded && refused_as_view(start, end) {
        return None;
    }
    // Asked, and the answer noted, with the range held: nothing else asks
    // about any of it in between.
    let _range = Asking::hold(first, last);
    if let Some(known) = ahead(&journal()) {
        return Some(known);
    }
    if local_ahead_holds(first, last) {
        return Some(fresh());
    }
    let mut guards_asked = false;
    // (View memory read-only by our hand: the kernel would refuse. With
    // renderer port #6 also view memory known as such, [`VIEWS`].)
    let protected = guarded && light() && PROTECTED.any(first, last);
    let viewed = guarded && !protected && known_views(first, last);
    if viewed {
        port6_count(P6_NOT_ASKED, 1);
    }
    let refused_watch = guarded && !protected && !viewed && is_refused_watch(first, last);
    let refused = protected || viewed || refused_watch || skip_soft;
    let pages = match if refused { None } else { kernel_written(first, last) } {
        Some(pages) => pages,
        None => {
            guards_asked = true;
            if !guarded {
                return None;
            }
            #[cfg(feature = "diagnostics")]
            let guarding = std::time::Instant::now();
            let mut written = guard_inner(first * PAGE, last * PAGE, skip_soft)
                .map(|pages| pages.into_iter().map(|p| (p, WHOLE)).collect::<Vec<_>>());
            if written.is_none() && (viewed || refused_watch) {
                // Not a view after all (or memory is now write-watched again):
                // forgotten and the kernel asked as before.
                if viewed {
                    (first..last).for_each(|block| VIEWS.clear(block));
                }
                if refused_watch {
                    forget_refused_watch(first * PAGE, (last - first) * PAGE);
                }
                if let Some(pages) = kernel_written(first, last) {
                    guards_asked = false;
                    written = Some(pages);
                }
            }
            #[cfg(feature = "diagnostics")]
            {
                use crate::copystat::{C, add};
                let us = guarding.elapsed().as_micros() as u64;
                add(C::GuardUs, us);
                if written.is_some() {
                    add(C::Watches, 1);
                    add(C::WatchUs, us);
                    slow(us);
                }
            }
            written?
        }
    };
    if pages.is_empty() {
        // Nothing written: if the guards answered and any blocks of `[first, last)`
        // are clean or known placeholder holes without `PUBLISHED` bits yet, publish
        // them now so subsequent refreshes hit `published()` in O(1).
        if guards_asked && light() && !if skip_soft { published_or_soft(first, last) } else { published(first * PAGE, last * PAGE) } {
            publish_range(first, last);
        }
        // Nothing to note: the others may go on reading.
        return Some(fresh());
    }
    let answer = if port_journal() {
        // Renderer port #7: shared, the range's parts held for writing (the
        // range is held too: no other asking notes any of it meanwhile).
        let j = journal();
        let mut held = j.notes.hold(shards_of(first, last) | shards_of_pages(pages.iter().map(|p| p.0)), true);
        let now = next_asking();
        for &(page, parts) in &pages {
            held.note(page, parts, now);
        }
        port7_count(P7_SHARED_NOTES, 1);
        (now, held.range(first, last))
    } else {
        let mut j = journal_mut();
        let now = next_asking();
        for &(page, parts) in &pages {
            j.notes.note(page, parts, now);
        }
        (now, j.notes.range(first, last))
    };
    // Noted: what the guards made clean (or already knew clean/held) in
    // `[first, last)` is known by its bits from now on, so mixed ranges with
    // one dirty/resting block still publish all clean/held sibling blocks and
    // avoid repeated `nothing_new_soft` `matter = 3` misses. (The range is
    // still held: no other asking of any of it came between.)
    if guards_asked && light() && !if skip_soft { published_or_soft(first, last) } else { published(first * PAGE, last * PAGE) } {
        publish_range(first, last);
    }
    Some(answer)
}

/// Whether nothing of `[start, end)` was written that a copy with the notes
/// `copied` (the asking after which each page from page `base` on was taken)
/// and `ranged` (the asking after which a range that holds this one was
/// taken whole, or 0) does not hold, as [`writes`] would answer with nothing
/// asked: the submission's asking covers the range, or its blocks are known
/// by their bits. `false` if something would have to be asked.
#[cfg(test)]
pub(crate) fn nothing_new(start: usize, end: usize, base: usize, copied: &[u64], ranged: u64) -> bool {
    nothing_new_as_of(start, end, base, copied, ranged).is_some()
}

/// Like [`nothing_new`], returning `Some(as_of)` when nothing in `[start, end)`
/// changed since it was copied. When `as_of > 0`, `as_of` is a provably sound
/// asking watermark (`ASKED` captured before `soft_blocks_settled` / `published`
/// verification, with every concurrent stamp/note `<= as_of` serialized ahead of
/// our `j.notes` / `STAMPS` read locks) that the caller may store into
/// `Shadow::ranged` to eliminate recurring `matter = 4 | 5` per-page walks.
pub(crate) fn nothing_new_as_of(start: usize, end: usize, base: usize, copied: &[u64], ranged: u64) -> Option<u64> {
    let (first, last) = (start / PAGE, end.div_ceil(PAGE));
    if crate::soft::involved(start, end) {
        let before = ASKED.load(std::sync::atomic::Ordering::Acquire);
        if !soft_known() || !soft_blocks_settled(first, last) {
            return None;
        }
        let taken = first.checked_sub(base).and_then(|from| copied.get(from..last - base))?;
        if ranged == 0 && taken.contains(&0) {
            return None;
        }
        #[cfg(any(test, feature = "diagnostics"))]
        QUICK.add(1, 1);
        let j = journal();
        let clean = j.notes.each(first, last, |page, write| write <= taken[page - first].max(ranged))
            && crate::soft::stamps_each(first, last, |page, write| write <= taken[page - first].max(ranged));
        return clean.then_some(before);
    }
    #[cfg(any(test, feature = "diagnostics"))]
    QUICK.add(1, 1);
    let before = ASKED.load(std::sync::atomic::Ordering::Acquire);
    // The bits first, then the journal, as in `writes`.
    let known = published(start, end);
    #[cfg(feature = "diagnostics")]
    if known {
        crate::faultbook::note(crate::faultbook::What::Known, first, last, 1);
    }
    let j = journal();
    if !known && !j.ahead.holds(first, last) && !local_ahead_holds(first, last) {
        return None;
    }
    let taken = first.checked_sub(base).and_then(|from| copied.get(from..last - base))?;
    let clean = (ranged != 0 || taken.iter().all(|&at| at != 0))
        && j.notes.each(first, last, |page, write| write <= taken[page - first].max(ranged));
    clean.then_some(if known { before } else { 0 })
}

impl Tracked {
    /// Takes changed pages of `[from, to)`, cut to the tracked range. A
    /// partial page stays changed so a later take can read its other bytes.
    pub(crate) fn take(&self, from: usize, to: usize) -> Vec<(usize, usize)> {
        let (from, to) = (from.max(self.start), to.min(self.end));
        if from >= to {
            return Vec::new();
        }
        let Some((_, pages)) = writes(from, to, true) else {
            return Vec::new();
        };
        let mut seen = self.seen.lock().unwrap_or_else(|e| e.into_inner());
        let mut new: Vec<(usize, u64)> = Vec::new();
        for (page, write) in pages {
            let last = seen.get(&page).copied();
            if last.is_some_and(|last| last >= write) || (page * PAGE).max(from) >= ((page + 1) * PAGE).min(to) {
                continue;
            }
            // Keep partial pages dirty: the caller has not taken the rest.
            if (page * PAGE).max(self.start) >= from
                && ((page + 1) * PAGE).min(self.end) <= to
            {
                seen.insert(page, write);
            }
            new.push((page, last.unwrap_or(0)));
        }
        // Of a page taken before, the parts written since, where they are
        // known (`VICTORY_TAKE_PARTS=0`: the page).
        let parts = if crate::toggled!("VICTORY_TAKE_PARTS") { parts_written(&new) } else { vec![WHOLE; new.len()] };
        let mut ranges: Vec<(usize, usize)> = Vec::new();
        for (&(page, last), &parts) in new.iter().zip(&parts) {
            let mut parts = if last == 0 { WHOLE } else { parts };
            while parts != 0 {
                let first = parts.trailing_zeros() as usize;
                let past = first + (!(parts >> first)).trailing_zeros() as usize;
                parts &= if past >= PARTS { 0 } else { u16::MAX << past };
                let (start, end) = ((page * PAGE + first * KERNEL_PAGE).max(from), (page * PAGE + past.min(PARTS) * KERNEL_PAGE).min(to));
                if start >= end {
                    continue;
                }
                match ranges.last_mut() {
                    Some((_, last)) if *last == start => *last = end,
                    _ => ranges.push((start, end)),
                }
            }
        }
        ranges
    }
}

/// Guarded blocks of view memory.
const BLOCK: usize = PAGE;

/// Whether the refreshes of host copies go the light way
/// (`VICTORY_LIGHT_REFRESH=0`: as before): view memory nothing wrote since
/// it was last asked about is known by its bits ([`PUBLISHED`]), a copy
/// nothing of whose range changed is told so before any thread is woken
/// for it (`crate::host`, `Shadow::nothing_new`), and the ends of a range,
/// pages the range holds in part, are not copied again at every refresh
/// (`Shadow::copy_stale`).
///
/// A frame asked about view memory some 1,500 times, for nearly all of it
/// to hear that nothing was written, on up to seven threads at once, each
/// asking under the guards' one lock and behind [`ASKING`]'s: 94 ms a frame
/// of all threads' time (run record-1), most of it waiting.
pub(crate) fn light() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_LIGHT_REFRESH").is_none_or(|v| v != "0"))
}

/// Renderer port #6 (`VICTORY_PORT_GUARD=1`, off by default; read here, and
/// A/B-able in one run with `VICTORY_AB=<s>,VICTORY_PORT_GUARD`): the guards'
/// one lock no longer makes the title's write faults, and the refreshes'
/// looks at view memory, wait for one another.
///
/// What it was (run best-1, Series S, ports 1, 2 and 5 on): some 350 write
/// faults a frame, each taking [`GUARDS`] alone to give one block its write
/// access back, and some 220 refreshes a frame guarding view memory block by
/// block under the same lock (every `VirtualProtect` of theirs under it):
/// 450 waits for the lock, 58-62 ms a frame of all threads' time, 20 of it the
/// refreshes' (2.5-4.5 ms of the submitting thread's), the rest the title's
/// threads, mostly queued behind one another.
///
/// What it is with the switch: [`GUARDS`] is a lock for readers and one
/// writer. The sets of blocks in it are of atomic words, so what changes a
/// block's state needs no lock of all of them: a block's own claim does
/// ([`BUSY`]). A fault, a refresh guarding its range and a block made known
/// by its bits ([`publish`]) take the lock shared and the claims of the
/// blocks they change, so they wait only for those who change the same
/// block (a `VirtualProtect` of it) and for the few things that still take
/// the lock alone (a mapping changed, a kernel read, memory freed, the holes
/// looked at, ...), which take no claims: holding the lock alone, nobody
/// holds one. Who waits for a claim holds no other claim, or only claims of
/// lower blocks (faults take theirs in order); who holds claims and wants
/// more only tries for them (a refresh: what it cannot claim it leaves as it
/// is, written, told so at the next asking), so no two wait for each other.
///
/// Also with the switch:
/// - view memory is not asked of the kernel, which refuses it
///   ([`VIEWS`]; ~300 refused askings a frame);
/// - the planning of a submission's refreshes is made beside the submitting
///   thread ([`port_guard_plan`]);
/// - only if asked for (`VICTORY_GUARD_HOT=<ms>`, [`hot_rest`]): a block the
///   title writes again soon after each time it was taken rests longer.
///   Measured worse (run guard-6: 45.6 -> 47.8 ms a frame): off.
pub(crate) fn port_guard() -> bool {
    #[cfg(feature = "diagnostics")]
    if let Some(on) = crate::ab::pick("VICTORY_PORT_GUARD") {
        return on;
    }
    #[cfg(test)]
    if PORT_GUARD_IN_TEST.get() {
        return true;
    }
    // Read here: the switch of renderer port #6.
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("VICTORY_PORT_GUARD").is_ok_and(|v| v.trim() == "1"))
}

/// With renderer port #6: whether a submission's look at which refreshes
/// copy nothing (`Shadow::nothing_new`, before the threads are woken for the
/// others) is made on the threads beside the submitting one, as it already
/// was for more than 256 refreshes (`VICTORY_PORT_GUARD_PLAN=0`: on the
/// submitting thread, as before; A/B-able by that name).
///
/// A look walks the journal's every page ever written in the range; one
/// submission a frame spent up to 6 ms in it alone, the six threads beside it
/// idle (runs lane-1, guard-3).
pub(crate) fn port_guard_plan() -> bool {
    if !port_guard() {
        return false;
    }
    #[cfg(feature = "diagnostics")]
    if let Some(on) = crate::ab::pick("VICTORY_PORT_GUARD_PLAN") {
        return on;
    }
    // Read here: renderer port #6's planning beside the submitting thread.
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_PORT_GUARD_PLAN").is_none_or(|v| v != "0"))
}

#[cfg(test)]
thread_local! {
    /// [`hot_rest`] in milliseconds, for what this thread does (0: as set).
    pub(crate) static HOT_IN_TEST: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    /// [`fault_ahead_max`] override for this test thread (`0`: use env/default; `1`: off).
    pub(crate) static FAULT_AHEAD_IN_TEST: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// [`port_guard`], for what this thread does.
    pub(crate) static PORT_GUARD_IN_TEST: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// [`soft_guard_quick`] off, for what this thread does.
    pub(crate) static SOFT_QUICK_OFF_IN_TEST: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// [`soft_guard_free`] off, for what this thread does.
    pub(crate) static SOFT_FREE_OFF_IN_TEST: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// [`soft_quiet`] off for what this thread asks.
    pub(crate) static SOFT_QUIET_OFF_IN_TEST: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// The blocks a thread holding [`GUARDS`] shared is changing the state of
/// (renderer port #6, [`port_guard`]): a bit each, set by who changes it
/// ([`Claims`]).
static BUSY: Bits = Bits::new();

/// Striped parking table for contended [`Claims::wait_for`] so threads holding
/// `GUARDS.read()` (including high-priority submit/fault threads) park instead
/// of priority-inverting in an unbounded `yield_now()` spin loop.
const CLAIM_STRIPES: usize = 64;
struct ClaimStripe {
    waiters: std::sync::atomic::AtomicUsize,
    lock: Mutex<()>,
    cv: std::sync::Condvar,
}
impl ClaimStripe {
    const fn new() -> Self {
        Self {
            waiters: std::sync::atomic::AtomicUsize::new(0),
            lock: Mutex::new(()),
            cv: std::sync::Condvar::new(),
        }
    }
}
static CLAIM_PARK: [ClaimStripe; CLAIM_STRIPES] = [const { ClaimStripe::new() }; CLAIM_STRIPES];

#[inline]
fn claim_wake(block: usize) {
    let stripe = &CLAIM_PARK[block & (CLAIM_STRIPES - 1)];
    if stripe.waiters.load(std::sync::atomic::Ordering::Acquire) != 0 {
        let _g = stripe.lock.lock().unwrap_or_else(|e| e.into_inner());
        stripe.cv.notify_all();
    }
}

/// Waits until `block`'s claim bit in [`BUSY`] is acquired, parking on its
/// [`CLAIM_PARK`] stripe after brief spinning. Returns spin iterations.
#[inline]
fn wait_for_block(block: usize) -> u64 {
    let mut spun = 0u64;
    let mut tries = 0u32;
    loop {
        if !BUSY.has(block) && BUSY.try_set(block) {
            return spun;
        }
        tries += 1;
        spun += 1;
        if tries < 64 {
            std::hint::spin_loop();
        } else {
            // Park on this block's stripe instead of busy-yielding at
            // high priority while another thread finishes `VirtualProtect`.
            let stripe = &CLAIM_PARK[block & (CLAIM_STRIPES - 1)];
            stripe.waiters.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let guard = stripe.lock.lock().unwrap_or_else(|e| e.into_inner());
            if BUSY.has(block) {
                let _ = stripe
                    .cv
                    .wait_timeout(guard, std::time::Duration::from_micros(250))
                    .unwrap_or_else(|e| e.into_inner());
            } else {
                drop(guard);
            }
            stripe.waiters.fetch_sub(1, std::sync::atomic::Ordering::Release);
        }
    }
}

/// Zero-allocation stack-backed claims of up to `N` sorted blocks, released on drop.
struct StackClaims<const N: usize> {
    blocks: [usize; N],
    len: usize,
}

impl<const N: usize> StackClaims<N> {
    /// Acquires claims for `blocks` (strictly ascending, len <= `N`) with zero heap allocation.
    fn wait_for(blocks: &[usize]) -> Self {
        debug_assert!(blocks.len() <= N);
        debug_assert!(blocks.windows(2).all(|w| w[0] < w[1]));
        let mut spun = 0u64;
        let mut stored = [0usize; N];
        for (i, &block) in blocks.iter().enumerate() {
            spun += wait_for_block(block);
            stored[i] = block;
        }
        if spun != 0 {
            port6_count(P6_CLAIM_SPINS, spun);
        }
        Self {
            blocks: stored,
            len: blocks.len(),
        }
    }
}

impl<const N: usize> Drop for StackClaims<N> {
    fn drop(&mut self) {
        for &block in &self.blocks[..self.len] {
            BUSY.clear(block);
            claim_wake(block);
        }
    }
}

/// Claims of blocks ([`BUSY`]), let go when dropped.
struct Claims(Vec<usize>);

impl Claims {
    /// The claims of `blocks` (in order, each once), waited for one after
    /// the other: who waits holds only claims of lower blocks.
    fn wait_for(blocks: &[usize]) -> Claims {
        debug_assert!(blocks.windows(2).all(|w| w[0] < w[1]));
        let mut spun = 0u64;
        for &block in blocks {
            spun += wait_for_block(block);
        }
        if spun != 0 {
            port6_count(P6_CLAIM_SPINS, spun);
        }
        Claims(blocks.to_vec())
    }

    /// The claim of `block` if it is free; nothing waited for.
    fn try_one(&mut self, block: usize) -> bool {
        let got = BUSY.try_set(block);
        if got {
            self.0.push(block);
        } else {
            port6_count(P6_CLAIMS_MISSED, 1);
        }
        got
    }

    fn none() -> Claims {
        Claims(Vec::new())
    }

    fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    fn holds(&self, block: usize) -> bool {
        self.0.contains(&block)
    }

    /// Releases `block` immediately if it was just pushed as the last claim.
    fn release_last(&mut self, block: usize) {
        if self.0.last() == Some(&block) {
            self.0.pop();
            BUSY.clear(block);
            claim_wake(block);
        }
    }

    /// Releases `block` immediately from any position if currently held.
    fn release_block(&mut self, block: usize) {
        if let Some(idx) = self.0.iter().rposition(|&b| b == block) {
            self.0.swap_remove(idx);
            BUSY.clear(block);
            claim_wake(block);
        }
    }

    /// Releases all currently held claims immediately.
    fn release_all(&mut self) {
        for block in self.0.drain(..) {
            BUSY.clear(block);
            claim_wake(block);
        }
    }
}

impl Drop for Claims {
    fn drop(&mut self) {
        for &block in &self.0 {
            BUSY.clear(block);
            claim_wake(block);
        }
    }
}

/// Renderer port #6's counts since the last line: faults opened under the
/// shared lock; nanoseconds they waited for the lock; refreshes' guards
/// done shared; blocks a refresh could not claim (left written); spins for
/// claims; blocks rested longer for being hot; kernel askings left out for
/// view memory; blocks found hot.
static PORT6: [std::sync::atomic::AtomicU64; 8] = [const { std::sync::atomic::AtomicU64::new(0) }; 8];
const P6_FAULTS: usize = 0;
const P6_FAULT_WAIT_NS: usize = 1;
const P6_GUARDS: usize = 2;
const P6_CLAIMS_MISSED: usize = 3;
const P6_CLAIM_SPINS: usize = 4;
const P6_RESTED_HOT: usize = 5;
const P6_NOT_ASKED: usize = 6;
const P6_HOT: usize = 7;

fn port6_count(what: usize, n: u64) {
    PORT6[what].fetch_add(n, std::sync::atomic::Ordering::Relaxed);
}

/// [`SOFT_KNOWN`], taken (for the frame line "copies by kind").
pub(crate) fn soft_known_counts() -> [u64; 6] {
    #[cfg(any(test, feature = "diagnostics"))]
    {
        SOFT_KNOWN.take()
    }
    #[cfg(not(any(test, feature = "diagnostics")))]
    {
        [0; 6]
    }
}

/// Renderer port #6's line of the frame lines, per frame.
pub(crate) fn port_guard_line(frames: f64) {
    tracing::info!("guards per frame: {}", guard_classes_line(frames));
    let looks = SOFT_ALIAS_LOOKS.take().map(|n| n as f64 / frames);
    let quiet = SOFT_QUIET_COUNTS.take().map(|n| n as f64 / frames);
    if looks[0] != 0.0 {
        tracing::info!(
            "the table's pages' other views guarded at askings, per frame (VICTORY_SOFT_GUARD_QUICK=1): {:.0} askings, {:.0} table pages \
             shown elsewhere looked at, {:.0} of them with every other view guarded already (no claim taken, nothing changed), \
             {:.0} of those seen so with no lock (VICTORY_SOFT_GUARD_FREE={}); {:.0} skipped by their bits, a word at a time, {:.0} noted so              (VICTORY_SOFT_QUIET={}){}",
            looks[0],
            looks[1],
            looks[2],
            looks[3],
            u8::from(soft_guard_free()),
            quiet[0],
            quiet[1],
            u8::from(soft_quiet()),
            if quiet_check() { format!("; skipped wrongly: {:.0} (VICTORY_SOFT_QUIET_CHECK=1)", quiet[2] * frames) } else { String::new() },
        );
    }
    let n: Vec<f64> = PORT6.iter().map(|c| c.swap(0, std::sync::atomic::Ordering::Relaxed) as f64 / frames).collect();
    if !port_guard() && n.iter().all(|&v| v == 0.0) {
        return;
    }
    tracing::info!(
        "renderer port 6 (VICTORY_PORT_GUARD=1) per frame: faults opened under the shared lock {:.1} ({:.2} ms waiting for it), \
         refreshes' guards done shared {:.1}, blocks left written for want of their claim {:.1}, spins for claims {:.0}; \
         blocks found hot {:.1}, rests longer for it {:.1} (VICTORY_GUARD_HOT); kernel askings left out for view memory {:.1}",
        n[P6_FAULTS],
        n[P6_FAULT_WAIT_NS] / 1e6,
        n[P6_GUARDS],
        n[P6_CLAIMS_MISSED],
        n[P6_CLAIM_SPINS],
        n[P6_HOT],
        n[P6_RESTED_HOT],
        n[P6_NOT_ASKED],
    );
}

/// The blocks known to be view memory (renderer port #6): guarded by us
/// once, or found a view by [`guard`]. The kernel refuses to ask about them
/// (its write watch is not kept for views), and with the switch such a
/// range goes to the guards at once. Forgotten when the memory is unmapped
/// or freed; a block wrongly here is only looked at by the guards, which
/// find it no view ([`is_view`]) and say the range is not watched.
static VIEWS: Bits = Bits::new();

/// Whether a block of `[first, last)` is known view memory and the kernel
/// need not be asked ([`VIEWS`]).
fn known_views(first: usize, last: usize) -> bool {
    port_guard() && light() && VIEWS.any(first, last)
}

/// Title memory only the GPU reads and writes ([`title_memory_gpu_only`]): no
/// guard, no asking of the kernel, no refresh, snapshot, compare, fetch or
/// landing for it. The host copy is all there is of it.
static GPU_ONLY: Bits = Bits::new();
/// Whether [`GPU_ONLY`] holds anything: the hot paths' way out.
static ANY_GPU_ONLY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// The ranges made GPU-only, for freeing them by their start.
static GPU_ONLY_RANGES: Mutex<Vec<(usize, usize)>> = Mutex::new(Vec::new());

/// `VICTORY_GPU_ONLY=1`: title memory the title reserves for its
/// render-target aliasing pool is left to the GPU alone (off by default:
/// measured on one title; with it off every such range is watched and copied
/// as before).
pub(crate) fn gpu_only_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_GPU_ONLY").is_some_and(|v| v == "1"))
}

/// The title reserved `[at, at + len)` for memory only its GPU reads and
/// writes (`victory_hle`'s `XMemVirtualAlloc`: Grand Theft Auto VI's
/// render-target aliasing pool, by its protection, kind and flags). With
/// [`gpu_only_on`], the layer stops watching and copying it from here on.
pub fn title_memory_gpu_only(at: usize, len: usize) {
    static SEEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let total = SEEN.fetch_add(len as u64, std::sync::atomic::Ordering::Relaxed) + len as u64;
    tracing::info!(
        at = format_args!("{at:#x}"),
        mb = len >> 20,
        total_mb = total >> 20,
        on = gpu_only_on(),
        "title memory only the GPU uses (render-target pool; VICTORY_GPU_ONLY=1 leaves it to the GPU)"
    );
    if !gpu_only_on() || len == 0 {
        return;
    }
    // Whole blocks only: a block shared with other memory stays watched.
    let (first, last) = (at.div_ceil(BLOCK), (at + len) / BLOCK);
    for block in first..last {
        GPU_ONLY.set(block);
    }
    GPU_ONLY_RANGES.lock().unwrap_or_else(|e| e.into_inner()).push((at, len));
    ANY_GPU_ONLY.store(true, std::sync::atomic::Ordering::Release);
}

#[inline]
pub(crate) fn gpu_only_active() -> bool {
    ANY_GPU_ONLY.load(std::sync::atomic::Ordering::Acquire)
}

/// Whether all of `[start, end)` is title memory only the GPU uses
/// ([`title_memory_gpu_only`]).
pub(crate) fn gpu_only(start: usize, end: usize) -> bool {
    ANY_GPU_ONLY.load(std::sync::atomic::Ordering::Acquire) && GPU_ONLY.all(start / BLOCK, end.div_ceil(BLOCK))
}

/// `[at, at + len)` was freed (`len` 0: the whole reservation at `at`): no
/// longer GPU-only.
fn gpu_only_freed(at: usize, len: usize) {
    if !ANY_GPU_ONLY.load(std::sync::atomic::Ordering::Acquire) {
        return;
    }
    let mut ranges = GPU_ONLY_RANGES.lock().unwrap_or_else(|e| e.into_inner());
    let len = if len == 0 {
        ranges.iter().find(|r| r.0 == at).map_or(0, |r| r.1)
    } else {
        len
    };
    ranges.retain(|r| !(r.0 >= at && r.0 + r.1 <= at + len));
    for block in at / BLOCK..(at + len).div_ceil(BLOCK) {
        GPU_ONLY.clear(block);
    }
}

/// Title memory the title asked to be write-combined (its protection's
/// 0x400): memory its CPU writes and seldom reads. Only counted for now
/// (`crate::land`'s line): the title's CPU does read some of it (readback
/// rings, the water maps), so nothing is left out for it.
static WRITE_COMBINED: Bits = Bits::new();
static ANY_WRITE_COMBINED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The title reserved or committed `[at, at + len)` write-combined.
pub fn title_memory_write_combined(at: usize, len: usize) {
    for block in at / BLOCK..(at + len).div_ceil(BLOCK) {
        WRITE_COMBINED.set(block);
    }
    ANY_WRITE_COMBINED.store(true, std::sync::atomic::Ordering::Release);
}

/// Whether `[start, end)` lies in write-combined title memory (by blocks).
pub(crate) fn write_combined(start: usize, end: usize) -> bool {
    ANY_WRITE_COMBINED.load(std::sync::atomic::Ordering::Acquire) && WRITE_COMBINED.all(start / BLOCK, end.div_ceil(BLOCK))
}

/// Title memory the title's streaming maps pages into
/// (`XMemMapPhysicalPagesScatter`, the queue's page-mapping copies): its
/// tiled texture pool, filled by DirectStorage. Counted for now
/// ([`guard_classes_line`]).
static STREAMED: Bits = Bits::new();

/// The title's streaming mapped pages at `[at, at + len)`.
pub fn title_memory_streamed(at: usize, len: usize) {
    for block in at / BLOCK..(at + len).div_ceil(BLOCK) {
        if !STREAMED.any(block, block + 1) {
            STREAMED.set(block);
        }
    }
}

/// Blocks made read-only by our guards since the last line, by the memory
/// they lie in: streamed, only the GPU's, write-combined, the rest.
static GUARD_CLASSES: [std::sync::atomic::AtomicU64; 4] = [const { std::sync::atomic::AtomicU64::new(0) }; 4];

/// Counts `n` blocks from `block` made read-only, by their memory.
fn guard_class(block: usize, n: usize) {
    let class = if STREAMED.any(block, block + n) {
        0
    } else if GPU_ONLY.any(block, block + n) {
        1
    } else if WRITE_COMBINED.any(block, block + n) {
        2
    } else {
        3
    };
    GUARD_CLASSES[class].fetch_add(n as u64, std::sync::atomic::Ordering::Relaxed);
}

/// For the guards' line: the blocks made read-only since the last call, by
/// memory.
pub(crate) fn guard_classes_line(frames: f64) -> String {
    let n = GUARD_CLASSES.each_ref().map(|c| c.swap(0, std::sync::atomic::Ordering::Relaxed) as f64 / frames.max(1e-9));
    format!(
        "blocks made read-only by memory: {:.0} streamed pages, {:.0} only the GPU's, {:.0} write-combined, {:.0} other",
        n[0], n[1], n[2], n[3]
    )
}

/// A bit per block of the address space, in pieces made when first needed
/// and never let go.
struct Bits([std::sync::atomic::AtomicPtr<BitsPiece>; Bits::PIECES]);

/// The bits of 4 GiB.
type BitsPiece = [std::sync::atomic::AtomicU64; Bits::WORDS];

impl Bits {
    const WORDS: usize = 1 << 10;
    /// 128 TiB, what a process has.
    const PIECES: usize = 1 << 15;

    const fn new() -> Bits {
        Bits([const { std::sync::atomic::AtomicPtr::new(std::ptr::null_mut()) }; Bits::PIECES])
    }

    fn piece_or_alloc(&self, word: usize) -> Option<&BitsPiece> {
        use std::sync::atomic::Ordering::{AcqRel, Acquire};
        let place = self.0.get(word / Bits::WORDS)?;
        if place.load(Acquire).is_null() {
            let piece: Box<BitsPiece> = Box::new([const { std::sync::atomic::AtomicU64::new(0) }; Bits::WORDS]);
            let piece = Box::into_raw(piece);
            if place.compare_exchange(std::ptr::null_mut(), piece, AcqRel, Acquire).is_err() {
                // SAFETY: made just now, and another thread's is there.
                drop(unsafe { Box::from_raw(piece) });
            }
        }
        self.piece(word)
    }

    fn set_word_mask_release(&self, word: usize, mask: u64) -> bool {
        if mask == 0 {
            return false;
        }
        let Some(piece) = self.piece_or_alloc(word) else {
            return false;
        };
        let slot = &piece[word % Bits::WORDS];
        if (slot.load(std::sync::atomic::Ordering::Acquire) & mask) != mask {
            slot.fetch_or(mask, std::sync::atomic::Ordering::Release);
            true
        } else {
            false
        }
    }

    fn clear_word_mask_release(&self, word: usize, mask: u64) -> bool {
        self.clear_word_mask_prev_release(word, mask) != 0
    }

    fn clear_word_mask_prev_release(&self, word: usize, mask: u64) -> u64 {
        if mask == 0 {
            return 0;
        }
        let Some(piece) = self.piece(word) else {
            return 0;
        };
        let slot = &piece[word % Bits::WORDS];
        if (slot.load(std::sync::atomic::Ordering::Acquire) & mask) == 0 {
            0
        } else {
            slot.fetch_and(!mask, std::sync::atomic::Ordering::Release) & mask
        }
    }

    fn piece(&self, word: usize) -> Option<&BitsPiece> {
        let piece = self.0.get(word / Bits::WORDS)?.load(std::sync::atomic::Ordering::Acquire);
        // SAFETY: null, or a piece made by `set`, which is never freed.
        unsafe { piece.as_ref() }
    }

    fn set(&self, block: usize) {
        use std::sync::atomic::Ordering::{AcqRel, Acquire, SeqCst};
        let word = block / 64;
        let Some(place) = self.0.get(word / Bits::WORDS) else {
            return;
        };
        if place.load(Acquire).is_null() {
            let piece: Box<BitsPiece> = Box::new([const { std::sync::atomic::AtomicU64::new(0) }; Bits::WORDS]);
            let piece = Box::into_raw(piece);
            if place.compare_exchange(std::ptr::null_mut(), piece, AcqRel, Acquire).is_err() {
                // SAFETY: made just now, and another thread's is there.
                drop(unsafe { Box::from_raw(piece) });
            }
        }
        if let Some(piece) = self.piece(word) {
            piece[word % Bits::WORDS].fetch_or(1 << (block % 64), SeqCst);
        }
    }

    /// Lock-free read-only check (no atomic RMW / cache-line invalidation).
    #[inline]
    fn has(&self, block: usize) -> bool {
        let word = block / 64;
        let bit = 1 << (block % 64);
        self.piece(word)
            .is_some_and(|piece| piece[word % Bits::WORDS].load(std::sync::atomic::Ordering::Relaxed) & bit != 0)
    }

    /// Sets it if it was not set: whether it was not.
    fn try_set(&self, block: usize) -> bool {
        self.set_was(block) == Some(false)
    }

    /// Sets it; whether it was set before (`None`: out of the address space).
    fn set_was(&self, block: usize) -> Option<bool> {
        use std::sync::atomic::Ordering::{AcqRel, Acquire, SeqCst};
        let word = block / 64;
        let place = self.0.get(word / Bits::WORDS)?;
        if place.load(Acquire).is_null() {
            let piece: Box<BitsPiece> = Box::new([const { std::sync::atomic::AtomicU64::new(0) }; Bits::WORDS]);
            let piece = Box::into_raw(piece);
            if place.compare_exchange(std::ptr::null_mut(), piece, AcqRel, Acquire).is_err() {
                // SAFETY: made just now, and another thread's is there.
                drop(unsafe { Box::from_raw(piece) });
            }
        }
        let bit = 1 << (block % 64);
        self.piece(word).map(|piece| piece[word % Bits::WORDS].fetch_or(bit, SeqCst) & bit != 0)
    }

    /// Whether it was set; it is not now.
    fn clear_was(&self, block: usize) -> bool {
        let word = block / 64;
        let bit = 1 << (block % 64);
        self.piece(word)
            .is_some_and(|piece| piece[word % Bits::WORDS].fetch_and(!bit, std::sync::atomic::Ordering::SeqCst) & bit != 0)
    }

    /// Those set of `[first, last)`, in order (`last` at most the address
    /// space's end).
    fn set_in(&self, first: usize, last: usize) -> impl Iterator<Item = usize> + '_ {
        let last = last.min(Bits::PIECES * Bits::WORDS * 64).max(first);
        let mut word = first / 64;
        let end = last.div_ceil(64);
        let mut bits = 0u64;
        std::iter::from_fn(move || {
            loop {
                if bits != 0 {
                    let bit = bits.trailing_zeros() as usize;
                    bits &= bits - 1;
                    return Some((word - 1) * 64 + bit);
                }
                if word >= end {
                    return None;
                }
                match self.piece(word) {
                    Some(piece) => {
                        bits = piece[word % Bits::WORDS].load(std::sync::atomic::Ordering::SeqCst) & in_word(word * 64, first, last);
                        word += 1;
                    }
                    None => word = (word / Bits::WORDS + 1) * Bits::WORDS,
                }
            }
        })
    }

    /// How many are set.
    fn count(&self) -> usize {
        self.0
            .iter()
            .filter_map(|p| {
                // SAFETY: null, or a piece made by `set`, which is never freed.
                unsafe { p.load(std::sync::atomic::Ordering::Acquire).as_ref() }
            })
            .map(|piece| piece.iter().map(|w| w.load(std::sync::atomic::Ordering::SeqCst).count_ones() as usize).sum::<usize>())
            .sum()
    }

    /// Sixty-four of them.
    fn word(&self, word: usize) -> u64 {
        self.piece(word).map_or(0, |piece| piece[word % Bits::WORDS].load(std::sync::atomic::Ordering::SeqCst))
    }

    /// Whether it was set, and is no more.
    fn take(&self, block: usize) -> bool {
        self.any(block, block + 1) && {
            let (word, bit) = (block / 64, 1 << (block % 64));
            self.piece(word)
                .is_some_and(|piece| piece[word % Bits::WORDS].fetch_and(!bit, std::sync::atomic::Ordering::SeqCst) & bit != 0)
        }
    }

    fn clear(&self, block: usize) {
        let word = block / 64;
        if let Some(piece) = self.piece(word) {
            // Ahead of the protection's change, and seen by whoever the
            // writer tells of its write.
            piece[word % Bits::WORDS].fetch_and(!(1 << (block % 64)), std::sync::atomic::Ordering::SeqCst);
        }
    }

    /// Clears every set bit in `[first, last)` a 64-block word at a time,
    /// skipping words with no matching bits set.
    fn clear_range(&self, first: usize, last: usize) {
        use std::sync::atomic::Ordering::{Relaxed, SeqCst};
        let last = last.min(Bits::PIECES * Bits::WORDS * 64);
        let mut block = first;
        while block < last {
            let word = block / 64;
            let until = ((word + 1) * 64).min(last);
            let mask = (u64::MAX >> (64 - (until - block))) << (block % 64);
            match self.piece(word) {
                Some(piece) => {
                    let slot = &piece[word % Bits::WORDS];
                    if slot.load(Relaxed) & mask != 0 {
                        slot.fetch_and(!mask, SeqCst);
                    }
                    block = until;
                }
                None => block = (word / Bits::WORDS + 1) * Bits::WORDS * 64,
            }
        }
    }

    /// Whether a bit of `[first, last)` is set.
    fn any(&self, first: usize, last: usize) -> bool {
        let mut block = first;
        while block < last {
            let word = block / 64;
            let until = ((word + 1) * 64).min(last);
            let mask = (u64::MAX >> (64 - (until - block))) << (block % 64);
            match self.piece(word) {
                Some(piece) => {
                    if piece[word % Bits::WORDS].load(std::sync::atomic::Ordering::SeqCst) & mask != 0 {
                        return true;
                    }
                    block = until;
                }
                // None of the piece's.
                None => block = (word / Bits::WORDS + 1) * Bits::WORDS * 64,
            }
        }
        false
    }

    /// Whether the bits of all of `[first, last)` are set (not so of none).
    fn all(&self, first: usize, last: usize) -> bool {
        let mut block = first;
        while block < last {
            let word = block / 64;
            let until = ((word + 1) * 64).min(last);
            let mask = (u64::MAX >> (64 - (until - block))) << (block % 64);
            let Some(piece) = self.piece(word) else {
                return false;
            };
            if piece[word % Bits::WORDS].load(std::sync::atomic::Ordering::Acquire) & mask != mask {
                return false;
            }
            block = until;
        }
        first < last
    }
}

/// The blocks that are read-only by our hand, not written since, and of
/// which the journal holds every write from before that: for those, what
/// [`writes`] answers is in the journal, and neither the kernel, nor the
/// guards' lock, nor [`ASKING`] need be asked.
///
/// Why that is so: a block's bit is set under the guards' lock while the
/// block is clean, by the asking that made it clean, after that asking noted
/// in the journal what it found ([`publish`]). It is cleared under the same
/// lock, before the block becomes writable again ([`open`]) or is forgotten
/// ([`title_memory_remapped`]). So while the bit is set nothing can have
/// written the block through this address, and who sees the bit and looks
/// at the journal after that finds every earlier write in it. A write that
/// comes while the bit is looked at is no different from one that comes just
/// after an asking: the next asking finds the block open.
///
/// So too for the blocks of placeholders that were copied as zeros
/// (`Guards::held`): nothing can be there before the runtime maps it, and
/// it tells of that ([`title_memory_remapped`]) before the title is.
static PUBLISHED: Bits = Bits::new();
/// Lock-free mirror of [`Guards::held`] updated exclusively through
/// [`Guards::insert_held`] / [`Guards::remove_held`] so buffer-copy workers can
/// skip known unmapped placeholder pages without taking [`GUARDS`].
static KNOWN_HOLES: Bits = Bits::new();

/// The blocks read-only by our hand, or about to be: set under the guards'
/// lock ahead of the protection, cleared under it when the block is open
/// again. Who finds none set has no guard to open and need not wait for the
/// lock ([`writing`]): some 700 pieces a frame are landed in memory that is
/// no view.
static PROTECTED: Bits = Bits::new();
/// Single 64 KiB `MapViewOfFile3` VADs mapped by soft-page faults or
/// discovered on `VirtualQuery` splits; broken into 1-block runs so
/// multi-block `VirtualProtect` never spans them.
static FAULT_VAD: Bits = Bits::new();

/// The blocks the title's bytes were put in beside their guards
/// ([`put_beside`]) and that no asking has told as written since. Such a
/// block is as it was else: read-only, clean, and an asking that finds its
/// bit here takes the bit and tells it as written.
///
/// The bit is set when the bytes are in, at every view of the page, and
/// [`PUBLISHED`]'s is cleared after that. So an asking either finds the bit
/// or came before the title's thread went on from its write; and who takes
/// the bit reads the bytes after.
static BESIDE: Bits = Bits::new();

/// How much was put into a block beside its guard since it was last told as
/// written (`crate::titlewrite::MOST`), by a few bits of its number.
static PUT: [std::sync::atomic::AtomicU32; 1 << 13] = [const { std::sync::atomic::AtomicU32::new(0) }; 1 << 13];

fn put_count(block: usize) -> &'static std::sync::atomic::AtomicU32 {
    &PUT[block % PUT.len()]
}

/// Whether [`put_beside`] put it there.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Beside {
    Done,
    /// The block has had its share.
    Full,
    /// Not guarded, or there is no other way to its page, or the runtime is
    /// changing a mapping.
    Cannot,
}

/// Whether a block of `[at, at + len)` is (or is about to be) read-only by
/// our hand. `len` is not 0.
#[inline]
pub(crate) fn guards_any(at: usize, len: usize) -> bool {
    PROTECTED.any(at / BLOCK, (at.saturating_add(len) - 1) / BLOCK + 1)
}

/// The title's bytes for a guarded block, put in by `put` at our own view of
/// the same page: it is given what to add to an address of the block (as by
/// `wrapping_add`). `weight`: how much of the block's share it is.
pub(crate) fn put_beside(block: usize, weight: u32, put: impl FnOnce(usize)) -> Beside {
    use std::sync::atomic::Ordering::Relaxed;
    if !light() || !view_guard() || !PROTECTED.any(block, block + 1) {
        return Beside::Cannot;
    }
    let count = put_count(block);
    if count.load(Relaxed) + weight > crate::titlewrite::MOST {
        return Beside::Full;
    }
    // No mapping of the block changes until all is told: a view of its page
    // that came after the look at them would not be.
    let Some(_reading) = title_memory_reading_now_of(block * BLOCK, BLOCK) else {
        return Beside::Cannot;
    };
    let Some((page, shown)) = crate::inplace::beside_page(block * BLOCK) else {
        return Beside::Cannot;
    };
    put(page.wrapping_sub(block * BLOCK));
    count.fetch_add(weight, Relaxed);
    for view in shown.iter().filter(|&&view| view != 0) {
        BESIDE.set(view / BLOCK);
    }
    for view in shown.iter().filter(|&&view| view != 0) {
        PUBLISHED.clear(view / BLOCK);
    }
    // The bytes are in: the runtime's table's pages of this physical page
    // (`crate::soft`) and any active final range covering this block.
    crate::finals::written(block * BLOCK, BLOCK);
    crate::soft::bytes_changed(block * BLOCK, BLOCK);
    Beside::Done
}

/// A faulting store of the title's leaves `block` as it is: whether it may be
/// left out (until that has been so often, since the block was taken, that
/// the faults cost more than opening it).
pub(crate) fn nothing_put(block: usize) -> bool {
    use std::sync::atomic::Ordering::Relaxed;
    let count = put_count(block);
    count.load(Relaxed) < crate::titlewrite::MOST && count.fetch_add(1, Relaxed) < crate::titlewrite::MOST
}

/// The title is about to write block by block around `at`: as by a fault.
pub(crate) fn opened_for_writing(at: usize) {
    open_faulted(at);
}

/// Maximum contiguous blocks opened per sequential fault streak
/// (`VICTORY_FAULT_AHEAD`, default `16`, capped at `32`; `<= 1` disables).
fn fault_ahead_max() -> usize {
    #[cfg(test)]
    if FAULT_AHEAD_IN_TEST.get() != 0 {
        return FAULT_AHEAD_IN_TEST.get().min(32);
    }
    static MAX: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    *MAX.get_or_init(|| {
        std::env::var("VICTORY_FAULT_AHEAD")
            .ok()
            .and_then(|v| v.trim().parse::<usize>().ok())
            .unwrap_or(16)
            .min(32)
    })
}

thread_local! {
    /// 4-slot LRU of `(last_block, dir, streak)` for sequential fault-ahead opening
    /// (`dir`: `1` = ascending, `-1` = descending, `0` = unset) so interleaved
    /// streams don't thrash a single-slot tracker.
    static FAULT_STREAK: std::cell::Cell<[(usize, i8, u8); 4]> =
        const { std::cell::Cell::new([(0, 0, 0); 4]) };
}

#[cfg(test)]
#[inline]
fn fault_streak_clear() {
    FAULT_STREAK.set([(0, 0, 0); 4]);
}

#[inline]
fn fault_streak_match(block: usize) -> Option<(usize, i8, u8)> {
    let slots = FAULT_STREAK.get();
    for (idx, &(last, dir, streak)) in slots.iter().enumerate() {
        if last == 0 {
            continue;
        }
        if dir >= 0 && block == last.saturating_add(1) {
            return Some((idx, 1, streak));
        }
        if dir <= 0 && last > 0 && block == last - 1 {
            return Some((idx, -1, streak));
        }
    }
    None
}

#[inline]
fn fault_streak_update(slot_idx: Option<usize>, block: usize, dir: i8, streak: u8) {
    let mut slots = FAULT_STREAK.get();
    let hit = slot_idx.unwrap_or_else(|| {
        slots
            .iter()
            .position(|&(last, _, _)| last == block || last == 0)
            .unwrap_or(slots.len() - 1)
    });
    for i in (1..=hit).rev() {
        slots[i] = slots[i - 1];
    }
    slots[0] = (block, dir, streak);
    FAULT_STREAK.set(slots);
}

#[inline]
fn fault_streak_drop(slot_idx: usize) {
    let mut slots = FAULT_STREAK.get();
    for i in slot_idx..slots.len() - 1 {
        slots[i] = slots[i + 1];
    }
    slots[slots.len() - 1] = (0, 0, 0);
    FAULT_STREAK.set(slots);
}

/// Inserts `block` and its lock-free `inplace::alias_of` peers into `out` sorted
/// and deduplicated, returning `Some(len)` (`1..=3`) or `None` on `Alias::Many`.
#[inline]
fn collect_alias_blocks_stack(block: usize, out: &mut [usize; 3]) -> Option<usize> {
    let push_unique = |arr: &mut [usize; 3], len: &mut usize, b: usize| {
        if !arr[..*len].contains(&b) {
            arr[*len] = b;
            *len += 1;
        }
    };
    let mut len = 0usize;
    push_unique(out, &mut len, block);
    match crate::inplace::alias_of(block * BLOCK) {
        crate::inplace::Alias::Alone => {}
        crate::inplace::Alias::One(a) => push_unique(out, &mut len, a / BLOCK),
        crate::inplace::Alias::Two(a, b) => {
            push_unique(out, &mut len, a / BLOCK);
            push_unique(out, &mut len, b / BLOCK);
        }
        crate::inplace::Alias::Many => return None,
    }
    out[..len].sort_unstable();
    Some(len)
}

/// Opens guarded aliased `block` while its claim and all `aliases` claims are held.
#[inline]
fn open_one_aliased_held(g: &Guards, block: usize, aliases: &[usize]) {
    g.aliased.remove(block);
    if aliases.len() > 1 || crate::soft::is_soft_page(block) {
        crate::soft::view_opened_blocks(aliases);
    }
    if open_one_view() {
        for &other in aliases {
            g.clean.remove(other);
            PUBLISHED.clear(other);
        }
        unguard(g, &[block]);
        return;
    }
    if aliases.len() <= 3 {
        let mut to_unguard = [0usize; 3];
        to_unguard[0] = block;
        let mut n = 1usize;
        for &other in aliases {
            g.aliased.remove(other);
            if other != block && g.protected.contains(other) {
                to_unguard[n] = other;
                n += 1;
            }
        }
        to_unguard[..n].sort_unstable();
        #[cfg(feature = "diagnostics")]
        if n > 1 {
            ALIASES[1].fetch_add((n - 1) as u64, std::sync::atomic::Ordering::Relaxed);
        }
        unguard(g, &to_unguard[..n]);
    } else {
        let mut to_unguard = Vec::with_capacity(aliases.len());
        to_unguard.push(block);
        for &other in aliases {
            g.aliased.remove(other);
            if other != block && g.protected.contains(other) {
                to_unguard.push(other);
            }
        }
        #[cfg(feature = "diagnostics")]
        if to_unguard.len() > 1 {
            ALIASES[1].fetch_add((to_unguard.len() - 1) as u64, std::sync::atomic::Ordering::Relaxed);
        }
        unguard(g, &to_unguard);
    }
}

/// Opens the guarded block at `at` for a write of the title's that faulted
/// there (or is about to be made), and notes it opened: how many blocks were
/// opened (0: it was not guarded, or another thread opened it first), and how
/// long the guards' lock was waited for.
///
/// With renderer port #6 the lock is taken shared and the claims of the block
/// and of its page's other views are waited for, in order: the block's state
/// is changed by nobody else meanwhile, and other faults go on beside this.
fn open_faulted(at: usize) -> (usize, std::time::Duration) {
    let block = at / BLOCK;
    #[cfg(feature = "diagnostics")]
    let began = std::time::Instant::now();
    if !port_guard() {
        let g = guards();
        #[cfg(feature = "diagnostics")]
        let waited = began.elapsed();
        #[cfg(not(feature = "diagnostics"))]
        let waited = std::time::Duration::ZERO;
        let was_aliased = g.aliased.contains(block);
        let opened = open(&g, at, at + 1);
        if opened != 0 {
            g.opened_with_alias(block, was_aliased);
        }
        return (opened, waited);
    }
    let g = guards_shared();
    #[cfg(feature = "diagnostics")]
    let waited = began.elapsed();
    #[cfg(not(feature = "diagnostics"))]
    let waited = std::time::Duration::ZERO;
    #[cfg(feature = "diagnostics")]
    port6_count(P6_FAULT_WAIT_NS, waited.as_nanos() as u64);
    let max_ahead = fault_ahead_max();
    if max_ahead > 1
        && !FAULT_VAD.has(block)
        && let Some((slot_idx, dir, streak)) = fault_streak_match(block)
    {
        let next_streak = streak.saturating_add(1);
        let want = (1usize << next_streak.min(4)).min(max_ahead);
        if dir > 0 {
            let mut end = block + 1;
            let limit = block.saturating_add(want);
            while end < limit && PROTECTED.has(end) && !FAULT_VAD.has(end) {
                end += 1;
            }
            let clipped_end = crate::inplace::split_block_range_by_views(block, end)
                .into_iter()
                .next()
                .map_or(block + 1, |(_, hi)| hi);
            if clipped_end > block + 1 {
                let opened_list = open_fault_run_shared(&g, block, block, clipped_end);
                if !opened_list.is_empty() {
                    let last_opened = opened_list.iter().map(|&(b, _)| b).max().unwrap_or(block);
                    fault_streak_update(Some(slot_idx), last_opened, 1, next_streak);
                    port6_count(P6_FAULTS, 1);
                    return (opened_list.len(), waited);
                }
                fault_streak_drop(slot_idx);
                return (0, waited);
            }
        } else {
            let mut start = block;
            let floor = block.saturating_add(1).saturating_sub(want).max(1);
            while start > floor && PROTECTED.has(start - 1) && !FAULT_VAD.has(start - 1) {
                start -= 1;
            }
            let clipped_start = crate::inplace::split_block_range_by_views(start, block + 1)
                .into_iter()
                .last()
                .map_or(block, |(lo, _)| lo);
            if clipped_start < block {
                let opened_list = open_fault_run_shared(&g, block, clipped_start, block + 1);
                if !opened_list.is_empty() {
                    let first_opened = opened_list.iter().map(|&(b, _)| b).min().unwrap_or(block);
                    fault_streak_update(Some(slot_idx), first_opened, -1, next_streak);
                    port6_count(P6_FAULTS, 1);
                    return (opened_list.len(), waited);
                }
                fault_streak_drop(slot_idx);
                return (0, waited);
            }
        }
    }
    if max_ahead > 1
        && !FAULT_VAD.has(block)
        && g.aliased.contains(block)
        && !g.clean.contains(block)
        && crate::inplace::alias_of(block * BLOCK) == crate::inplace::Alias::Alone
    {
        let span = max_ahead.min(8);
        let is_orphaned_alone = |b: usize| {
            g.protected.contains(b)
                && !FAULT_VAD.has(b)
                && g.aliased.contains(b)
                && !g.clean.contains(b)
                && crate::inplace::alias_known(b * BLOCK) == Some(crate::inplace::Alias::Alone)
        };
        let mut start = block;
        let floor = block.saturating_add(1).saturating_sub(span).max(1);
        while start > floor && is_orphaned_alone(start - 1) {
            start -= 1;
        }
        let mut end = block + 1;
        let limit = start.saturating_add(span);
        while end < limit && is_orphaned_alone(end) {
            end += 1;
        }
        if end - start > 1 {
            let (clipped_start, clipped_end) = crate::inplace::split_block_range_by_views(start, end)
                .into_iter()
                .find(|&(lo, hi)| lo <= block && block < hi)
                .unwrap_or((block, block + 1));
            if clipped_end - clipped_start > 1 {
                let opened_list = open_fault_run_shared(&g, block, clipped_start, clipped_end);
                if !opened_list.is_empty() {
                    if clipped_start < block {
                        let first_opened = opened_list.iter().map(|&(b, _)| b).min().unwrap_or(block);
                        fault_streak_update(None, first_opened, -1, 1);
                    }
                    if clipped_end > block + 1 {
                        let last_opened = opened_list.iter().map(|&(b, _)| b).max().unwrap_or(block);
                        fault_streak_update(None, last_opened, 1, 1);
                    }
                    port6_count(P6_FAULTS, 1);
                    return (opened_list.len(), waited);
                }
            }
        }
    }
    let (opened, _was_aliased) = open_one_shared(&g, block, true);
    if opened != 0 {
        fault_streak_update(None, block, 0, 0);
        port6_count(P6_FAULTS, 1);
    }
    (opened, waited)
}

/// Opens guarded block `block` (and marks its physical page's other views not
/// clean) while holding [`GUARDS`] shared and the claims of the block and its
/// aliases in sorted order. When `mark_opened` is true, records the block as
/// resting in [`Guards::opened`] while still holding those claims. Returns
/// `(opened, was_aliased)`.
fn open_one_shared(g: &Guards, block: usize, mark_opened: bool) -> (usize, bool) {
    let mut stack = [0usize; 3];
    let stack_len = if !g.aliased.contains(block) {
        stack[0] = block;
        Some(1)
    } else {
        collect_alias_blocks_stack(block, &mut stack)
    };
    if let Some(len) = stack_len {
        let _claims = StackClaims::<3>::wait_for(&stack[..len]);
        if !g.protected.contains(block) {
            return (0, false);
        }
        let was_aliased = g.aliased.contains(block);
        if !was_aliased {
            unguard(g, &[block]);
            if mark_opened {
                g.opened_with_alias(block, false);
            }
            return (1, false);
        }
        let mut now = [0usize; 3];
        if let Some(m) = collect_alias_blocks_stack(block, &mut now)
            && now[..m].iter().all(|b| stack[..len].binary_search(b).is_ok())
        {
            open_one_aliased_held(g, block, &now[..m]);
            if mark_opened {
                g.opened_with_alias(block, true);
            }
            return (1, true);
        }
    }
    let mut views: Vec<usize> = if g.aliased.contains(block) {
        let mut now: Vec<usize> = crate::inplace::pages_of(block * BLOCK).into_iter().map(|p| p / BLOCK).collect();
        now.push(block);
        now.sort_unstable();
        now.dedup();
        now
    } else {
        vec![block]
    };
    loop {
        let _claims = Claims::wait_for(&views);
        if !g.protected.contains(block) {
            return (0, false);
        }
        let was_aliased = g.aliased.contains(block);
        let given = if was_aliased {
            // (The views as the table has them now, as `open` looks them up;
            // a view mapped after this opens what is guarded of the page
            // again, holding the lock alone: `views_mapped`.)
            let mut now: Vec<usize> = crate::inplace::pages_of(block * BLOCK).into_iter().map(|p| p / BLOCK).collect();
            now.push(block);
            now.sort_unstable();
            now.dedup();
            if now.iter().any(|b| views.binary_search(b).is_err()) {
                // Their claims too, in order: again.
                views = now;
                continue;
            }
            Some(now)
        } else {
            None
        };
        let opened = open_given(g, block * BLOCK, (block + 1) * BLOCK, given.as_deref());
        if mark_opened && opened != 0 {
            g.opened_with_alias(block, was_aliased);
        }
        return (opened, was_aliased);
    }
}

/// Coalesced fault-ahead open for sequential protected blocks `[block, max_end)`
/// lying inside a single view/region boundary. Speculative blocks (`b > block`)
/// are trimmed cleanly if unguarded or contended so only uncontended contiguous
/// blocks are opened in one coalesced `VirtualProtect`.
fn open_fault_run_shared(g: &Guards, fault_block: usize, start: usize, max_end: usize) -> Vec<(usize, bool)> {
    let ascending = fault_block == start;
    let mut candidates: Vec<usize> = Vec::with_capacity(max_end - start);
    let mut claims: Vec<usize> = Vec::with_capacity((max_end - start) * 2);
    let push_candidate = |b: usize, candidates: &mut Vec<usize>, claims: &mut Vec<usize>| -> bool {
        if b != fault_block && (!g.protected.contains(b) || BUSY.has(b)) {
            return false;
        }
        if g.aliased.contains(b) {
            let mut buf = [0usize; 3];
            match collect_alias_blocks_stack(b, &mut buf) {
                Some(n) => {
                    if b != fault_block && buf[..n].iter().any(|&o| BUSY.has(o)) {
                        return false;
                    }
                    claims.extend_from_slice(&buf[..n]);
                }
                None => {
                    if b != fault_block {
                        return false;
                    }
                    let mut many: Vec<usize> =
                        crate::inplace::pages_of(b * BLOCK).into_iter().map(|p| p / BLOCK).collect();
                    many.push(b);
                    many.sort_unstable();
                    many.dedup();
                    claims.extend_from_slice(&many);
                }
            }
        } else {
            claims.push(b);
        }
        candidates.push(b);
        true
    };
    if ascending {
        for b in fault_block..max_end {
            if !push_candidate(b, &mut candidates, &mut claims) {
                break;
            }
        }
    } else {
        for b in (start..=fault_block).rev() {
            if !push_candidate(b, &mut candidates, &mut claims) {
                break;
            }
        }
        candidates.reverse();
    }
    if candidates.len() <= 1 {
        let (opened, was_aliased) = open_one_shared(g, fault_block, true);
        return if opened != 0 {
            vec![(fault_block, was_aliased)]
        } else {
            Vec::new()
        };
    }
    claims.sort_unstable();
    claims.dedup();
    loop {
        let _held = Claims::wait_for(&claims);
        if !g.protected.contains(fault_block) {
            return Vec::new();
        }
        let mut live: Vec<usize> = Vec::with_capacity(candidates.len());
        if ascending {
            for &b in &candidates {
                if g.protected.contains(b) {
                    live.push(b);
                } else if b > fault_block {
                    break;
                }
            }
        } else {
            for &b in candidates.iter().rev() {
                if g.protected.contains(b) {
                    live.push(b);
                } else if b < fault_block {
                    break;
                }
            }
            live.reverse();
        }
        if !live.contains(&fault_block) {
            return Vec::new();
        }
        let mut expanded = claims.clone();
        let mut need_retry = false;
        let mut final_live: Vec<(usize, bool)> = Vec::with_capacity(live.len());
        let mut aliased_map: Vec<(usize, Vec<usize>)> = Vec::new();
        let live_iter: Box<dyn Iterator<Item = usize>> = if ascending {
            Box::new(live.iter().copied())
        } else {
            Box::new(live.iter().rev().copied())
        };
        for b in live_iter {
            if !g.aliased.contains(b) {
                final_live.push((b, false));
                continue;
            }
            let mut buf = [0usize; 3];
            let others: Vec<usize> = match collect_alias_blocks_stack(b, &mut buf) {
                Some(n) => buf[..n].to_vec(),
                None => {
                    let mut many: Vec<usize> =
                        crate::inplace::pages_of(b * BLOCK).into_iter().map(|p| p / BLOCK).collect();
                    many.push(b);
                    many.sort_unstable();
                    many.dedup();
                    many
                }
            };
            let missing = others.iter().any(|o| claims.binary_search(o).is_err());
            if missing {
                if b == fault_block {
                    for o in others {
                        if claims.binary_search(&o).is_err() {
                            expanded.push(o);
                        }
                    }
                    need_retry = true;
                }
                break;
            }
            final_live.push((b, true));
            aliased_map.push((b, others));
        }
        if need_retry {
            expanded.sort_unstable();
            expanded.dedup();
            claims = expanded;
            continue;
        }
        if !ascending {
            final_live.reverse();
        }
        if final_live.is_empty() {
            return Vec::new();
        }
        let opened_start = final_live.first().map_or(fault_block, |&(b, _)| b);
        let opened_end = final_live.last().map_or(fault_block, |&(b, _)| b) + 1;
        let mut blocks_to_unguard: Vec<usize> = final_live.iter().map(|&(b, _)| b).collect();
        if !aliased_map.is_empty() {
            let one = open_one_view();
            let here = blocks_to_unguard.len();
            let total_others: usize = aliased_map.iter().map(|(_, others)| others.len()).sum();
            let mut all_others = Vec::with_capacity(total_others);
            for (b, others) in aliased_map {
                g.aliased.remove(b);
                all_others.extend_from_slice(&others);
                for other in others {
                    if one {
                        g.clean.remove(other);
                        PUBLISHED.clear(other);
                        continue;
                    }
                    g.aliased.remove(other);
                    if !(opened_start..opened_end).contains(&other) && g.protected.contains(other) {
                        blocks_to_unguard.push(other);
                    }
                }
            }
            if !all_others.is_empty() {
                all_others.sort_unstable();
                all_others.dedup();
                crate::soft::view_opened_blocks(&all_others);
            }
            #[cfg(feature = "diagnostics")]
            ALIASES[1].fetch_add(
                blocks_to_unguard.len().saturating_sub(here) as u64,
                std::sync::atomic::Ordering::Relaxed,
            );
            #[cfg(not(feature = "diagnostics"))]
            let _ = here;
        }
        unguard(g, &blocks_to_unguard);
        for &(b, was_aliased) in &final_live {
            g.opened_with_alias(b, was_aliased);
        }
        return final_live;
    }
}

/// Opens all guarded blocks of `[start, end)` while holding [`GUARDS`] shared
/// (renderer port #6): each protected block is opened under its own (and its
/// aliases') claims, avoiding an exclusive lock on [`GUARDS`].
///
/// The blocks by their bits of [`PROTECTED`], not by [`Guards::protected`]: a
/// block has its bit from before it is made read-only until after it is
/// writable again, and is in the set for less than that at both ends. One
/// that another thread is guarding is not in it yet, and one that another is
/// opening is in it no more, read-only still. The claim of such a block is
/// waited for: then it is open, or opened here. (By the set, the kernel's
/// write into it met a read-only page: "os error 998" of the title's reads.)
fn open_range_shared(g: &Guards, start: usize, end: usize) -> usize {
    let (first, last) = (start / BLOCK, end.div_ceil(BLOCK));
    if first >= last {
        return 0;
    }
    let targets: Vec<usize> = PROTECTED.set_in(first, last).collect();
    match targets.len() {
        0 => return 0,
        1 => return open_one_shared(g, targets[0], false).0,
        _ => {}
    }
    // Coalesce multi-block opens into one sorted Claims::wait_for + one
    // contiguous-run unguard() so contiguous 64 KiB blocks share a single
    // VirtualProtect syscall instead of one per block.
    let mut claims = targets.clone();
    loop {
        let _held = Claims::wait_for(&claims);
        let live: Vec<usize> = targets.iter().copied().filter(|&b| g.protected.contains(b)).collect();
        if live.is_empty() {
            return 0;
        }
        let mut aliased_map: Vec<(usize, Vec<usize>)> = Vec::new();
        let mut need_more = false;
        let mut expanded = claims.clone();
        for &b in &live {
            if g.aliased.contains(b) {
                let mut others: Vec<usize> =
                    crate::inplace::pages_of(b * BLOCK).into_iter().map(|p| p / BLOCK).collect();
                others.push(b);
                others.sort_unstable();
                others.dedup();
                for &o in &others {
                    if claims.binary_search(&o).is_err() {
                        need_more = true;
                        expanded.push(o);
                    }
                }
                aliased_map.push((b, others));
            }
        }
        if need_more {
            expanded.sort_unstable();
            expanded.dedup();
            claims = expanded;
            continue;
        }
        let here = live.len();
        let mut blocks = live;
        if !aliased_map.is_empty() {
            let one = open_one_view();
            for (block, others) in aliased_map {
                g.aliased.remove(block);
                crate::soft::view_opened_blocks(&others);
                for other in others {
                    if one {
                        g.clean.remove(other);
                        PUBLISHED.clear(other);
                        continue;
                    }
                    g.aliased.remove(other);
                    if !(first..last).contains(&other) && g.protected.contains(other) {
                        blocks.push(other);
                    }
                }
            }
            #[cfg(feature = "diagnostics")]
            ALIASES[1].fetch_add(
                blocks.len().saturating_sub(here) as u64,
                std::sync::atomic::Ordering::Relaxed,
            );
        }
        unguard(g, &blocks);
        return here;
    }
}

/// Waits, holding [`GUARDS`] shared, for who is guarding blocks of
/// `[first, last)` now (renderer port #6) and has not noted yet what came of
/// it, be it that a block is not there: what is noted of them after this was
/// found after this was called, or is there to be seen.
fn guards_settled(g: &Guards, first: usize, last: usize) {
    for block in PROTECTED.set_in(first, last) {
        if !g.protected.contains(block) {
            drop(Claims::wait_for(&[block]));
        }
    }
}

/// Publishes all clean or known-placeholder (`held`) blocks in `[first, last)`
/// that do not yet have `PUBLISHED` set, scanning 64 blocks per word.
fn publish_range(first: usize, last: usize) {
    if first >= last {
        return;
    }
    if port_guard() {
        let g = guards_shared();
        for word in first / 64..last.div_ceil(64) {
            let mask = in_word(word * 64, first, last);
            let candidates = mask
                & !PUBLISHED.word(word)
                & !BESIDE.word(word)
                & (g.clean.word(word) | g.held.word(word));
            for bit in BitsOf(candidates) {
                let page = word * 64 + bit;
                let _claim = Claims::wait_for(&[page]);
                if g.clean.contains(page) || g.held.contains(page) {
                    PUBLISHED.set(page);
                    if BESIDE.any(page, page + 1) {
                        PUBLISHED.clear(page);
                    }
                }
            }
        }
        return;
    }
    let g = guards();
    for word in first / 64..last.div_ceil(64) {
        let mask = in_word(word * 64, first, last);
        let candidates = mask
            & !PUBLISHED.word(word)
            & !BESIDE.word(word)
            & (g.clean.word(word) | g.held.word(word));
        for bit in BitsOf(candidates) {
            let page = word * 64 + bit;
            PUBLISHED.set(page);
            if BESIDE.any(page, page + 1) {
                PUBLISHED.clear(page);
            }
        }
    }
}

/// Whether placeholders are known for what they are (`VICTORY_KNOWN_HOLES=0`:
/// every hole is looked at at every asking, as before).
///
/// Most ranges asked about have holes, reservations the title maps its pages
/// into as it streams (231,000 regions, 1,125 of a frame's 1,530 asked view
/// ranges, run next1-1). Such a range was never known whole: each asking put
/// a question to Windows for each of its holes, under the guards' lock, and
/// 111 ms a frame of all threads' time went into waiting for that lock.
fn known_holes() -> bool {
    light()
}

/// `MEMORY_REGION_INFORMATION` (ntddk, class `MemoryRegionInformationEx = 7`).
#[repr(C)]
#[derive(Default, Clone, Copy)]
pub(crate) struct RegionInfo {
    pub(crate) allocation_base: usize,
    pub(crate) allocation_protect: u32,
    pub(crate) region_type: u32,
    pub(crate) region_size: usize,
    pub(crate) commit_size: usize,
    partition_id: usize,
    node_preference: usize,
}

pub(crate) const REGION_PRIVATE: u32 = 1 << 0;
pub(crate) const REGION_MAPPED_PAGEFILE: u32 = 1 << 3;
pub(crate) const REGION_PLACEHOLDER: u32 = 1 << 8;

/// Release-mode `VirtualProtect` timing (`[ns, calls]`) across `protect_here`
/// and `protect_aliases_batch` for `prep breakdown per frame`.
static VP_STATS: [std::sync::atomic::AtomicU64; 2] = [const { std::sync::atomic::AtomicU64::new(0) }; 2];

static VP_STATS_TOTAL: [std::sync::atomic::AtomicU64; 5] = [const {
    std::sync::atomic::AtomicU64::new(0)
}; 5];

#[inline]
fn record_vp_stat(vp_ns: u64, is_alias: bool, succeeded: bool) {
    use std::sync::atomic::Ordering::Relaxed;
    VP_STATS[0].fetch_add(vp_ns, Relaxed);
    VP_STATS[1].fetch_add(1, Relaxed);
    VP_STATS_TOTAL[0].fetch_add(vp_ns, Relaxed);
    VP_STATS_TOTAL[1].fetch_add(1, Relaxed);
    VP_STATS_TOTAL[if is_alias { 2 } else { 3 }].fetch_add(1, Relaxed);
    if !succeeded {
        VP_STATS_TOTAL[4].fetch_add(1, Relaxed);
    }
    vp_budget_charge_ns(vp_ns);
}

pub(crate) fn vp_stats() -> [u64; 2] {
    [
        VP_STATS[0].swap(0, std::sync::atomic::Ordering::Relaxed),
        VP_STATS[1].swap(0, std::sync::atomic::Ordering::Relaxed),
    ]
}

/// Per-frame ceiling on all `VirtualProtect(PAGE_READONLY)` calls
/// (`VICTORY_VP_FRAME_BUDGET`, default `192`, `0` disables; `0` in `#[cfg(test)]`),
/// paired with [`vp_frame_budget_us`] (`VICTORY_VP_FRAME_US`, default `1500` us).
/// Keyed to submit-lane [`on_present_submit`] epochs outside tests so title
/// thread lead never resets the budget mid-submission.
fn vp_frame_budget() -> u64 {
    #[cfg(test)]
    {
        VP_BUDGET_IN_TEST.get()
    }
    #[cfg(not(test))]
    {
        static BUDGET: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
        *BUDGET.get_or_init(|| {
            std::env::var("VICTORY_VP_FRAME_BUDGET")
                .ok()
                .and_then(|v| v.trim().parse().ok())
                .unwrap_or(192)
        })
    }
}

fn vp_frame_budget_us() -> u64 {
    #[cfg(test)]
    {
        0
    }
    #[cfg(not(test))]
    {
        static BUDGET_US: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
        *BUDGET_US.get_or_init(|| {
            std::env::var("VICTORY_VP_FRAME_US")
                .ok()
                .and_then(|v| v.trim().parse().ok())
                .unwrap_or(1_500)
        })
    }
}

#[cfg(test)]
thread_local! {
    static VP_BUDGET_IN_TEST: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

static VP_FRAME_EPOCH: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static VP_BUDGET_STATE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static VP_BUDGET_US_STATE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static VP_ACTIVE: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
static VP_DONE_WAKE: std::sync::OnceLock<fn()> = std::sync::OnceLock::new();

pub(crate) fn register_vp_done_wake(f: fn()) {
    let _ = VP_DONE_WAKE.set(f);
}

struct VpActiveGuard;

impl VpActiveGuard {
    fn enter() -> Self {
        VP_ACTIVE.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Self
    }
}

impl Drop for VpActiveGuard {
    fn drop(&mut self) {
        if VP_ACTIVE.fetch_sub(1, std::sync::atomic::Ordering::SeqCst) == 1
            && let Some(wake) = VP_DONE_WAKE.get()
        {
            wake();
        }
    }
}

pub(crate) fn vp_active() -> bool {
    VP_ACTIVE.load(std::sync::atomic::Ordering::SeqCst) > 0
}

pub(crate) fn on_present_submit() {
    VP_FRAME_EPOCH.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
}

fn vp_budget_epoch() -> u64 {
    #[cfg(test)]
    {
        crate::frame::current()
    }
    #[cfg(not(test))]
    {
        let e = VP_FRAME_EPOCH.load(std::sync::atomic::Ordering::Relaxed);
        if e != 0 { e } else { crate::frame::current() }
    }
}

#[cfg(test)]
fn reset_vp_budget_in_test() {
    VP_BUDGET_STATE.store(0, std::sync::atomic::Ordering::Relaxed);
    VP_BUDGET_US_STATE.store(0, std::sync::atomic::Ordering::Relaxed);
}

fn vp_budget_charge_ns(vp_ns: u64) {
    let us_cap = vp_frame_budget_us();
    if us_cap == 0 {
        return;
    }
    let add_us = vp_ns.div_ceil(1000).min(0xffff);
    if add_us == 0 {
        return;
    }
    let fbits = (vp_budget_epoch() & ((1u64 << 48) - 1)) << 16;
    let mut cur = VP_BUDGET_US_STATE.load(std::sync::atomic::Ordering::Relaxed);
    loop {
        let used = if (cur >> 16) == (fbits >> 16) { cur & 0xffff } else { 0 };
        let next = fbits | used.saturating_add(add_us).min(0xffff);
        match VP_BUDGET_US_STATE.compare_exchange_weak(
            cur,
            next,
            std::sync::atomic::Ordering::Relaxed,
            std::sync::atomic::Ordering::Relaxed,
        ) {
            Ok(_) => break,
            Err(actual) => cur = actual,
        }
    }
}

fn vp_budget_has_us_room(epoch: u64) -> bool {
    let us_cap = vp_frame_budget_us();
    if us_cap == 0 {
        return true;
    }
    let ebits = epoch & ((1u64 << 48) - 1);
    let cur = VP_BUDGET_US_STATE.load(std::sync::atomic::Ordering::Relaxed);
    (cur >> 16) != ebits || (cur & 0xffff) < us_cap.min(0xffff)
}

pub(crate) fn vp_budget_has_room() -> bool {
    let epoch = vp_budget_epoch();
    if !vp_budget_has_us_room(epoch) {
        return false;
    }
    let limit = vp_frame_budget();
    if limit == 0 {
        return true;
    }
    let fbits = epoch & ((1u64 << 48) - 1);
    let cur = VP_BUDGET_STATE.load(std::sync::atomic::Ordering::Relaxed);
    (cur >> 16) != fbits || (cur & 0xffff) < limit.min(0xffff)
}

pub(crate) fn vp_budget_remaining_calls() -> usize {
    let epoch = vp_budget_epoch();
    if !vp_budget_has_us_room(epoch) {
        return 0;
    }
    let limit = vp_frame_budget();
    if limit == 0 {
        return usize::MAX;
    }
    let fbits = epoch & ((1u64 << 48) - 1);
    let cur = VP_BUDGET_STATE.load(std::sync::atomic::Ordering::Relaxed);
    let count = if (cur >> 16) == fbits { cur & 0xffff } else { 0 };
    limit.min(0xffff).saturating_sub(count) as usize
}

fn vp_budget_take() -> bool {
    let epoch = vp_budget_epoch();
    if !vp_budget_has_us_room(epoch) {
        return false;
    }
    let limit = vp_frame_budget();
    if limit == 0 {
        return true;
    }
    let cap = limit.min(0xffff);
    let fbits = (epoch & ((1u64 << 48) - 1)) << 16;
    let mut cur = VP_BUDGET_STATE.load(std::sync::atomic::Ordering::Relaxed);
    loop {
        let count = if (cur >> 16) == (fbits >> 16) { cur & 0xffff } else { 0 };
        if count >= cap {
            return false;
        }
        let next = fbits | (count + 1);
        match VP_BUDGET_STATE.compare_exchange_weak(
            cur,
            next,
            std::sync::atomic::Ordering::Relaxed,
            std::sync::atomic::Ordering::Relaxed,
        ) {
            Ok(_) => return true,
            Err(actual) => cur = actual,
        }
    }
}

/// Monotonic cumulative `(ns, total_calls, alias_calls, here_calls, failed_calls)`
/// spent in `VirtualProtect`, for non-destructive frame-to-frame deltas in [`crate::host::panel`].
pub(crate) fn vp_stats_peek() -> [u64; 5] {
    use std::sync::atomic::Ordering::Relaxed;
    [
        VP_STATS_TOTAL[0].load(Relaxed),
        VP_STATS_TOTAL[1].load(Relaxed),
        VP_STATS_TOTAL[2].load(Relaxed),
        VP_STATS_TOTAL[3].load(Relaxed),
        VP_STATS_TOTAL[4].load(Relaxed),
    ]
}

/// Monotonic cumulative `(soft_fault_n, soft_fault_ns, guard_fault_n, guard_fault_ns)`
/// captured inside `on_write` only when `crate::host::log_hitches_on()` is active.
static VEH_FAULT_STATS: [std::sync::atomic::AtomicU64; 4] =
    [const { std::sync::atomic::AtomicU64::new(0) }; 4];

pub(crate) fn fault_stats_peek() -> [u64; 4] {
    use std::sync::atomic::Ordering::Relaxed;
    [
        VEH_FAULT_STATS[0].load(Relaxed),
        VEH_FAULT_STATS[1].load(Relaxed),
        VEH_FAULT_STATS[2].load(Relaxed),
        VEH_FAULT_STATS[3].load(Relaxed),
    ]
}

/// VAD-level region query via `NtQueryVirtualMemory(MemoryRegionInformationEx)`:
/// O(log V) kernel lookup (~1 us) that does NOT walk 4 KiB page tables, unlike
/// `VirtualQuery` which walks PTEs to the end of a region (1-2 ms in the
/// title's 24 GiB graphics pools). Returns `None` for `MEM_FREE` addresses.
pub(crate) fn query_region_addr(addr: usize) -> Option<RegionInfo> {
    #[link(name = "ntdll", kind = "raw-dylib")]
    unsafe extern "system" {
        fn NtQueryVirtualMemory(
            process: *mut std::ffi::c_void,
            at: *const std::ffi::c_void,
            class: u32,
            out: *mut std::ffi::c_void,
            len: usize,
            returned: *mut usize,
        ) -> i32;
    }
    // (Class 3 answers with the kind of memory in that word, not the flags.)
    const MEMORY_REGION_INFORMATION_EX: u32 = 7;
    let mut region = RegionInfo::default();
    // SAFETY: the answer's room and its size.
    let status = unsafe {
        NtQueryVirtualMemory(
            windows_sys::Win32::System::Threading::GetCurrentProcess(),
            addr as *const _,
            MEMORY_REGION_INFORMATION_EX,
            (&raw mut region).cast(),
            size_of::<RegionInfo>(),
            std::ptr::null_mut(),
        )
    };
    (status >= 0).then_some(region)
}

fn query_region(block: usize) -> Option<RegionInfo> {
    query_region_addr(block * BLOCK)
}

/// Fast O(log V) classification of whether `addr` lies in a mapped view
/// (`Some(true)`), free/placeholder/private memory (`Some(false)`), or an
/// unrecognized region type requiring `VirtualQuery` (`None`).
pub(crate) fn is_address_mapped_view(addr: usize) -> Option<bool> {
    let Some(region) = query_region_addr(addr) else {
        return Some(false);
    };
    let is_placeholder = region.region_type & REGION_PLACEHOLDER != 0;
    let is_mapped = !is_placeholder && region.region_type & REGION_MAPPED_PAGEFILE != 0;
    let is_private = region.region_type & REGION_PRIVATE != 0;
    if is_mapped {
        Some(true)
    } else if is_placeholder || is_private {
        Some(false)
    } else {
        None
    }
}

#[cfg(test)]
fn placeholder(block: usize) -> bool {
    query_region(block).is_some_and(|r| r.region_type & REGION_PLACEHOLDER != 0)
}

/// The runtime gave the title memory at `[at, at + len)`, allocated or
/// committed: what was known of holes there is asked again.
pub fn title_memory_allocated(at: usize, len: usize) {
    if len == 0 {
        return;
    }
    forget_refused_watch(at, len);
    let holes = known_holes();
    let range = at / BLOCK..at.saturating_add(len).div_ceil(BLOCK);
    if port_guard() {
        let g = guards_shared();
        guards_settled(&g, range.start, range.end);
        let foreign: Vec<usize> = g.foreign.range(range.clone()).collect();
        for block in foreign {
            g.foreign.remove(block);
        }
        if holes {
            let blocks: Vec<usize> = g.held.range(range).collect();
            for block in blocks {
                g.remove_held(block);
                PUBLISHED.clear(block);
            }
        }
        return;
    }
    {
        let g = guards_shared();
        guards_settled(&g, range.start, range.end);
        if (!holes || g.held.range(range.clone()).next().is_none())
            && g.foreign.range(range.clone()).next().is_none()
        {
            return;
        }
    }
    let g = guards();
    let foreign: Vec<usize> = g.foreign.range(range.clone()).collect();
    for block in foreign {
        g.foreign.remove(block);
    }
    if holes {
        let blocks: Vec<usize> = g.held.range(range).collect();
        for block in blocks {
            g.remove_held(block);
            PUBLISHED.clear(block);
        }
    }
}

/// Once a frame: a hundredth of the known holes are looked at, in case one
/// was filled with nobody telling ([`title_memory_allocated`],
/// [`title_memory_remapped`]), which no title we know does.
pub(crate) fn look_at_holes() {
    const PARTS: usize = 100;
    if !known_holes() {
        return;
    }
    static FROM: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let blocks: Vec<usize> = {
        let g = guards_shared();
        let from = FROM.load(std::sync::atomic::Ordering::Relaxed);
        let part: Vec<usize> = g.held.range(from..).take(g.held.len() / PARTS + 1).collect();
        FROM.store(part.last().map_or(0, |b| b + 1), std::sync::atomic::Ordering::Relaxed);
        part
    };
    let mut until = 0;
    for block in blocks {
        if crate::soft::leaving(block * BLOCK, (block + 1) * BLOCK)
            || crate::soft::any(block * BLOCK, (block + 1) * BLOCK)
        {
            continue;
        }
        let Some(_reading) = title_memory_reading_now_of(block * BLOCK, BLOCK) else {
            continue;
        };
        if block >= until {
            until = uncommitted_end(block);
        }
        if block >= until {
            if crate::soft::leaving(block * BLOCK, (block + 1) * BLOCK)
                || crate::soft::any(block * BLOCK, (block + 1) * BLOCK)
            {
                continue;
            }
            // (Or unmapped memory was mapped since the part was taken: told
            // already, and forgotten.)
            let removed = if port_guard() {
                let g = guards_shared();
                if !g.held.contains(block) {
                    false
                } else {
                    let _claims = Claims::wait_for(&[block]);
                    g.absent.remove(block);
                    g.remove_held(block)
                }
            } else {
                let g = guards();
                g.absent.remove(block);
                g.remove_held(block)
            };
            if removed {
                PUBLISHED.clear(block);
                static SAID: std::sync::Once = std::sync::Once::new();
                SAID.call_once(|| {
                    tracing::warn!(
                        address = format_args!("{:#x}", block * BLOCK),
                        "a placeholder of the title's was filled with nobody telling (VICTORY_KNOWN_HOLES=0 asks every time)"
                    );
                });
            }
        }
    }
}

/// Whether a block of `[start, end)` is view memory read-only by our hand:
/// the kernel keeps no written pages of it and would refuse an asking.
pub(crate) fn guarded(start: usize, end: usize) -> bool {
    PROTECTED.any(start / BLOCK, end.div_ceil(BLOCK))
}

/// Whether `block` (`64 KiB` index) is a known unmapped placeholder hole.
pub(crate) fn is_known_hole(block: usize) -> bool {
    light() && KNOWN_HOLES.all(block, block + 1) && !BESIDE.any(block, block + 1)
}

/// Whether any 64 KiB block in `[start, end)` is recorded in `KNOWN_HOLES`.
pub(crate) fn any_known_hole(start: usize, end: usize) -> bool {
    light() && start < end && KNOWN_HOLES.any(start / BLOCK, end.div_ceil(BLOCK))
}

/// Lock-free word-level check of whether any 64 KiB block in `[start, end)` is
/// streamed, unshown in `inplace`, not soft, and not currently leaving.
#[inline]
pub(crate) fn any_unshown_streamed_hole(start: usize, end: usize) -> bool {
    if !light() || start >= end {
        return false;
    }
    let (first, last) = (start / BLOCK, end.div_ceil(BLOCK));
    let soft_any = crate::soft::any_soft();
    let leaving_any = crate::soft::leaving_any();
    for word in first / 64..last.div_ceil(64) {
        let streamed = STREAMED.word(word) & in_word(word * 64, first, last);
        if streamed == 0 {
            continue;
        }
        let Some(shown) = crate::inplace::shown_word_lockfree(word) else {
            return false;
        };
        let mut cand = streamed & !shown;
        if soft_any {
            cand &= !crate::soft::table_word(word);
        }
        if leaving_any {
            cand &= !crate::soft::leaving_word(word);
        }
        if cand != 0 {
            return true;
        }
    }
    false
}

/// Lock-free check of whether 64 KiB `block` is a streamed page with no soft
/// mapping, not currently leaving, and no view registered in `inplace`.
#[inline]
pub(crate) fn is_unshown_streamed_hole(block: usize) -> bool {
    let at = block * BLOCK;
    light()
        && STREAMED.any(block, block + 1)
        && !crate::soft::is_soft_page(block)
        && !crate::soft::leaving(at, at + BLOCK)
        && crate::inplace::is_block_unshown_lockfree(block) == Some(true)
}

/// Lock-free check of whether 64 KiB `block` is a streamed page backed by a
/// shown view (not soft, not leaving).
#[inline]
pub(crate) fn is_shown_streamed_block(block: usize) -> bool {
    let at = block * BLOCK;
    light()
        && STREAMED.any(block, block + 1)
        && !crate::soft::is_soft_page(block)
        && !crate::soft::leaving(at, at + BLOCK)
        && crate::inplace::is_block_unshown_lockfree(block) == Some(false)
}

/// Whether nothing of `[start, end)` can have been written since an asking
/// noted it in the journal ([`PUBLISHED`]).
fn published(start: usize, end: usize) -> bool {
    let (first, last) = (start / BLOCK, end.div_ceil(BLOCK));
    // (In this order: who puts something in beside a guard sets the one bit,
    // then clears the other, which an asking that is publishing the block may
    // just be setting.)
    light() && PUBLISHED.all(first, last) && !BESIDE.any(first, last)
}

/// Since the last frame line: what asking about title memory was. Kernel
/// askings and the KiB they walked; view ranges answered by their bits, by
/// the guards whole clean, and block by block; blocks made read-only; blocks
/// opened by ourselves; nanoseconds waiting for the guards' lock and
/// nanoseconds of changing protections (all threads); questions to Windows
/// about holes; kernel askings refused; nanoseconds in kernel askings; the
/// 4 KiB pages they found written.
#[cfg(feature = "diagnostics")]
static ASKS: [std::sync::atomic::AtomicU64; 13] = [const { std::sync::atomic::AtomicU64::new(0) }; 13];

#[cfg(feature = "diagnostics")]
fn tally(what: usize, n: u64) {
    ASKS[what].fetch_add(n, std::sync::atomic::Ordering::Relaxed);
}

/// [`ASKS`], taken.
#[cfg(feature = "diagnostics")]
pub(crate) fn asks() -> [u64; 13] {
    std::array::from_fn(|i| ASKS[i].swap(0, std::sync::atomic::Ordering::Relaxed))
}

/// The guards' lock, the wait for it counted.
fn guards_timed() -> GuardsAlone {
    #[cfg(feature = "diagnostics")]
    let started = std::time::Instant::now();
    let g = guards();
    #[cfg(feature = "diagnostics")]
    tally(7, started.elapsed().as_nanos() as u64);
    g
}

/// [`guards_shared`], the wait for it counted.
fn guards_timed_shared() -> std::sync::RwLockReadGuard<'static, Guards> {
    #[cfg(feature = "diagnostics")]
    let started = std::time::Instant::now();
    let g = guards_shared();
    #[cfg(feature = "diagnostics")]
    tally(7, started.elapsed().as_nanos() as u64);
    g
}

/// A set of blocks, a bit each: a fault, or a look at a range of thousands of
/// blocks, is a few words of it and no walk through a tree of every guarded
/// block there is. Of atomic words (renderer port #6): a thread holding
/// [`GUARDS`] shared changes the bits of the blocks it holds the claims of
/// ([`BUSY`]), while others read and change other blocks' bits of the same
/// words. Who holds the lock alone sees and changes them as before.
struct Blocks(Bits);

impl Blocks {
    /// The blocks of 4 GiB (a piece of [`Bits`]).
    #[cfg(test)]
    const IN_PIECE: usize = Bits::WORDS * 64;

    const fn new() -> Blocks {
        Blocks(Bits::new())
    }

    fn word(&self, word: usize) -> u64 {
        self.0.word(word)
    }

    fn any(&self, first: usize, last: usize) -> bool {
        self.0.any(first, last)
    }

    fn contains(&self, block: usize) -> bool {
        self.word(block / 64) >> (block % 64) & 1 != 0
    }

    /// Whether it was not there.
    fn insert(&self, block: usize) -> bool {
        self.0.set_was(block) == Some(false)
    }

    /// Whether it was there.
    fn remove(&self, block: usize) -> bool {
        self.0.clear_was(block)
    }

    fn set_word_mask_release(&self, word: usize, mask: u64) -> bool {
        self.0.set_word_mask_release(word, mask)
    }

    fn clear_word_mask_release(&self, word: usize, mask: u64) -> bool {
        self.0.clear_word_mask_release(word, mask)
    }

    fn clear_word_mask_prev_release(&self, word: usize, mask: u64) -> u64 {
        self.0.clear_word_mask_prev_release(word, mask)
    }

    fn insert_all(&self, blocks: std::ops::Range<usize>) {
        for block in blocks {
            self.insert(block);
        }
    }

    /// Those of `range`, in order.
    fn range(&self, range: impl RangeBounds<usize>) -> impl Iterator<Item = usize> + '_ {
        let first = match range.start_bound() {
            Bound::Included(&first) => first,
            Bound::Excluded(&before) => before.saturating_add(1),
            Bound::Unbounded => 0,
        };
        // (Exclusive. No block's number is near the top.)
        let last = match range.end_bound() {
            Bound::Included(&last) => last.saturating_add(1),
            Bound::Excluded(&last) => last,
            Bound::Unbounded => usize::MAX,
        }
        .max(first);
        self.0.set_in(first, last)
    }

    fn len(&self) -> usize {
        self.0.count()
    }
}

/// Of the 64 blocks from `at` on, those in `[from, to)`, a bit each.
fn in_word(at: usize, from: usize, to: usize) -> u64 {
    let low = from.saturating_sub(at).min(64);
    let high = to.saturating_sub(at).min(64);
    if low >= high { 0 } else { (u64::MAX >> (64 - (high - low))) << low }
}

/// The bits of a word that are set, by number.
struct BitsOf(u64);

impl Iterator for BitsOf {
    type Item = usize;
    fn next(&mut self) -> Option<usize> {
        let bit = (self.0 != 0).then(|| self.0.trailing_zeros() as usize)?;
        self.0 &= self.0 - 1;
        Some(bit)
    }
}

/// Whether a write fault opens the view that was written and leaves the
/// page's other views read-only, not clean any more
/// (`VICTORY_OPEN_ONE_VIEW=0`: opens them all, as before).
///
/// The others were opened (a change of protection each, under the guards'
/// lock, with other faults waiting) and made read-only again when the page
/// was next taken, though the title writes through one of them: 586 faults a
/// frame opened 880 blocks (run faults-1). A write through one left as it was
/// faults, and opens it.
const fn open_one_view() -> bool {
    true
}

/// How long a block the title has just opened by a write is left open by
/// those that take it (`VICTORY_GUARD_REST=<microseconds>`, 3,000 unless
/// given; `0`: not at all, as before).
///
/// 220 of a frame's 586 faults came within 3 ms after a refresh had taken the
/// block and made it read-only, while the title was still writing it, and
/// what a refresh takes is asked about again by the next within a millisecond
/// (run faults-1): made read-only, written, opened, up to a dozen times a
/// frame. A block that rests counts as written at each asking, so nothing is
/// missed; it is read-only at the first asking after its rest, which the
/// title's later writes are seen by.
fn rest() -> std::time::Duration {
    #[cfg(test)]
    {
        REST_IN_TEST.get()
    }
    #[cfg(not(test))]
    {
        static US: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
        if !crate::toggled!("VICTORY_GUARD_REST") {
            return std::time::Duration::ZERO;
        }
        let us = *US.get_or_init(|| {
            std::env::var("VICTORY_GUARD_REST").ok().and_then(|v| v.trim().parse().ok()).filter(|us| *us > 1).unwrap_or(10_000)
        });
        std::time::Duration::from_micros(us)
    }
}

#[cfg(test)]
thread_local! {
    /// [`rest`], for what this thread asks.
    static REST_IN_TEST: std::cell::Cell<std::time::Duration> = const { std::cell::Cell::new(std::time::Duration::ZERO) };
}

struct Guards {
    /// Blocks we made read-only. ([`PROTECTED_BLOCKS`]: readable with no
    /// lock, [`guard_soft_aliases`].)
    protected: &'static Blocks,
    /// Of those, the ones not written since a copy took them.
    clean: Blocks,
    /// Blocks already copied as zeros. While they remain wholly uncommitted,
    /// the copy can skip hundreds of MB of failing kernel reads per world frame.
    absent: Blocks,
    /// Of those, the ones in placeholders ([`known_holes`]).
    held: Blocks,
    /// Blocks that were absent and turned out to be other memory than views
    /// when something was there again: never guarded, copied every time.
    foreign: Blocks,
    /// Blocks whose page is shown at other addresses too and that were made
    /// read-only together with those (which are in it as well): what opens
    /// one opens them all. (A write's range can be huge, `fread`'s, so only
    /// these are looked up.) ([`ALIASED_BLOCKS`], as `protected`.)
    aliased: &'static Blocks,
    /// Blocks opened by a write fault, and when ([`rest`]); and how hot each
    /// is ([`hot_rest`]). Sharded by `block % OPENED_SHARDS` to avoid global
    /// mutex contention across parallel refresh workers.
    opened: [OpenedShard; OPENED_SHARDS],
}

/// Number of cache-line-aligned shards for [`Guards::opened`].
const OPENED_SHARDS: usize = 64;

#[repr(align(64))]
struct OpenedShard(Mutex<std::collections::HashMap<usize, Opened, std::hash::BuildHasherDefault<PageHash>>>);

impl OpenedShard {
    const fn new() -> Self {
        Self(Mutex::new(std::collections::HashMap::with_hasher(
            std::hash::BuildHasherDefault::new(),
        )))
    }
}

/// When a write fault opened a block, and how often it had been written again
/// soon after it was taken ([`hot_rest`]).
#[derive(Clone, Copy)]
struct Opened {
    at: std::time::Instant,
    hot: u8,
    /// How many times in a row it was written late ([`HOT_ENTER`]) and kept
    /// its heat all the same ([`HOT_FORGIVEN`]).
    late: u8,
}

/// How long a block the title writes again soon after each time it is taken
/// rests at most (renderer port #6, `VICTORY_GUARD_HOT=<ms>`; unset or 0:
/// off, [`rest`] for all). A block opened by a fault within its rest and
/// [`HOT_ENTER`] more after it last was rests twice as long the next time, up
/// to this; a hot one opened within [`HOT_GRACE`] rests as long as it did
/// (with per-block phase jitter so blocks opened on the same frame do not
/// expire in a synchronized `VirtualProtect` storm); one written after a
/// longer pause steps down gently before resetting to [`rest`]. Such a block
/// is told as written at every asking while it rests (as a resting block
/// always was), so what is missed is nothing; what it costs is a look at its
/// bytes at every refresh of a copy over it instead of a protection change and
/// a fault each time.
const HOT_GRACE: std::time::Duration = std::time::Duration::from_millis(250);
/// How soon after its rest a block must be written again to grow hotter
/// (about a frame and a half: only a block written nearly every frame gains
/// from resting, since a resting block is told as written, and every copy
/// over it refreshed, at every asking). [`HOT_GRACE`] only keeps the heat a
/// block already has; it neither makes a cold block hot nor a hot one hotter.
const HOT_ENTER: std::time::Duration = std::time::Duration::from_millis(90);
/// How many late writes in a row a hot block is forgiven (a hitch is a frame
/// or two; a block late every time is one written every few frames, which a
/// burst of writes once made hot and nothing else would ever cool).
const HOT_FORGIVEN: u8 = 2;
const HOT_COOLDOWN: std::time::Duration = std::time::Duration::from_secs(1);

fn hot_rest() -> std::time::Duration {
    #[cfg(test)]
    if HOT_IN_TEST.get() != 0 {
        return std::time::Duration::from_millis(HOT_IN_TEST.get());
    }
    #[cfg(feature = "diagnostics")]
    if crate::ab::pick("VICTORY_GUARD_HOT") == Some(false) {
        return std::time::Duration::ZERO;
    }
    static MS: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    let ms = *MS.get_or_init(|| {
        std::env::var("VICTORY_GUARD_HOT").ok().and_then(|v| v.trim().parse().ok()).unwrap_or(1000).min(2000)
    });
    if ms == 0 || !port_guard() {
        return std::time::Duration::ZERO;
    }
    std::time::Duration::from_millis(ms)
}

/// Maximum hot-block rest duration for aliased page-pool blocks guarded via
/// [`protect_alias_was`] / [`protect_aliases_batch`] (`VICTORY_ALIAS_HOT_MS`,
/// default `150` ms; `0` = uncapped, uses full [`hot_rest`]).
///
/// When a streaming page-pool alias block rests unguarded for the full
/// 1,000-1,250 ms `VICTORY_GUARD_HOT` window, every soft-table page aliasing
/// it stays unsettled (`WAITING` / `Seen::Open`), defeating `VICTORY_SOFT_KNOWN`
/// and forcing `windows outside buffers` to re-copy static streamed geometry
/// on every submission (12.5/frame -> 183 MB/frame during fast driving).
/// Capping alias rest to 150 ms suppresses intra-burst fault/claim-spin storms
/// while still letting streamed pool blocks settle ~7x faster.
fn alias_hot_cap() -> std::time::Duration {
    static MS: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    let ms = *MS.get_or_init(|| {
        std::env::var("VICTORY_ALIAS_HOT_MS")
            .ok()
            .and_then(|v| v.trim().parse().ok())
            .unwrap_or(150)
    });
    if ms == 0 {
        std::time::Duration::MAX
    } else {
        std::time::Duration::from_millis(ms)
    }
}

/// Heat threshold at which a continuously-written aliased block escapes
/// [`alias_hot_cap`] to full [`hot_rest`] (`VICTORY_ALIAS_HOT_ESCAPE`, default `2`;
/// `0` keeps all alias blocks capped).
fn alias_hot_escape() -> u8 {
    static ESCAPE: std::sync::OnceLock<u8> = std::sync::OnceLock::new();
    *ESCAPE.get_or_init(|| {
        std::env::var("VICTORY_ALIAS_HOT_ESCAPE")
            .ok()
            .and_then(|v| v.trim().parse().ok())
            .unwrap_or(2)
    })
}

/// Effective rest cap for an aliased block at heat `hot`: streaming pool blocks
/// (`hot < escape`) stay capped to settle quickly, while long-lived dynamic
/// blocks (`hot >= escape`) escalate to full [`hot_rest`].
#[inline]
fn alias_rest_cap_for(hot: u8) -> std::time::Duration {
    let escape = alias_hot_escape();
    if escape > 0 && hot >= escape {
        std::time::Duration::MAX
    } else {
        alias_hot_cap()
    }
}

#[inline]
fn alias_base_rest(rest: std::time::Duration) -> std::time::Duration {
    if rest.is_zero() || hot_rest().is_zero() {
        rest
    } else {
        rest.max(std::time::Duration::from_millis(64))
    }
}

#[inline]
fn alias_cold_rest(block: usize, base: std::time::Duration) -> std::time::Duration {
    let mix = ((block >> 4).wrapping_mul(0x9e37_79b9_7f4a_7c15) >> 56) as u128;
    let scaled_us = (base.as_micros() * (192 + mix / 2)) / 256;
    std::time::Duration::from_micros(scaled_us as u64)
}

impl Opened {
    /// How long `block` opened so rests, with deterministic per-block phase
    /// jitter across `[75%, 125%)` once hot so blocks opened on the same frame
    /// expire across many frames instead of triggering a synchronized
    /// `VirtualProtect` / TLB-shootdown spike.
    fn rest(&self, block: usize, rest: std::time::Duration) -> std::time::Duration {
        self.rest_capped(block, rest, std::time::Duration::MAX)
    }

    /// Variant of [`Opened::rest`] that applies `cap` before phase jitter so
    /// capped blocks (such as aliases under `alias_hot_cap`) spread expiry
    /// across `[0.5, 1.5)` of `cap` rather than clumping on one tick.
    fn rest_capped(
        &self,
        block: usize,
        rest: std::time::Duration,
        cap: std::time::Duration,
    ) -> std::time::Duration {
        if rest.is_zero() {
            return rest;
        }
        let most = hot_rest();
        if most.is_zero() {
            return rest;
        }
        if self.hot == 0 {
            return rest;
        }
        let uncapped = rest.saturating_mul(1 << self.hot.min(16)).min(most.max(rest));
        let capped = uncapped.min(cap.max(rest));
        if capped <= rest {
            return capped;
        }
        // Spread uncapped hot blocks per 256 KiB super-block (`block >> 2`)
        // and capped alias blocks per 1 MiB super-block (`block >> 4`) so
        // contiguous 64 KiB hot pool blocks expire together and coalesce.
        let shift = if capped < uncapped { 4 } else { 2 };
        let mix = ((block >> shift).wrapping_mul(0x9e37_79b9_7f4a_7c15) >> 56) as u128;
        let num = if capped < uncapped {
            128 + mix
        } else {
            192 + mix / 2
        };
        let scaled_us = (capped.as_micros() * num) / 256;
        std::time::Duration::from_micros(scaled_us as u64).max(rest)
    }
}

/// Blocks (first, past the last) the kernel writes now ([`kernel_writing`]).
/// Kept behind its own lock (with an atomic count for the fast path) so file
/// reads never take [`GUARDS`] exclusively or stall refresh threads.
static KERNEL_WRITES: RwLock<Vec<(usize, usize)>> = RwLock::new(Vec::new());
static KERNEL_ACTIVE: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// Whether the kernel writes `block` now ([`kernel_writing`]).
///
/// Who is about to guard the block asks with its bit of [`PROTECTED`] set
/// (or with [`GUARDS`] held alone); who notes a write looks at those bits
/// after noting it. Both in the one order of `SeqCst`: either the guard finds
/// the write here and leaves the block open, or the write finds the bit and
/// waits for the guard's claim, then opens the block. Asked with the bit not
/// set yet, the answer may be of before the write was noted, and the write
/// not find the guard.
fn kernel_left_alone(block: usize) -> bool {
    if KERNEL_ACTIVE.load(std::sync::atomic::Ordering::SeqCst) == 0 {
        return false;
    }
    KERNEL_WRITES
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .any(|&(first, last)| (first..last).contains(&block))
}

/// The parts of `[from, to)` the kernel writes now, in order
/// ([`kernel_left_alone`]).
fn kernel_left_alone_in(from: usize, to: usize) -> Vec<(usize, usize)> {
    if KERNEL_ACTIVE.load(std::sync::atomic::Ordering::SeqCst) == 0 {
        return Vec::new();
    }
    let mut parts: Vec<(usize, usize)> = KERNEL_WRITES
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .map(|&(first, last)| (first.max(from), last.min(to)))
        .filter(|&(first, last)| first < last)
        .collect();
    parts.sort_unstable();
    parts
}

/// Blocks (first, past the last) the runtime has unmapped in a change not yet
/// done ([`title_memory_unmapping`], [`title_memory_splitting`]), each with
/// the change's number: a change gives up only its own blocks when it ends
/// ([`remove_changing_ranges`]), not those of another change still under way.
/// Kept behind its own lock + atomic count (same `SeqCst` protocol as
/// [`KERNEL_WRITES`]) so streaming remaps never take [`GUARDS`] exclusively
/// or stall refresh threads.
static CHANGING_RANGES: RwLock<Vec<(u64, usize, usize)>> = RwLock::new(Vec::new());
static CHANGING_ACTIVE: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
static CHANGING_MIN: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(usize::MAX);
static CHANGING_MAX: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

fn sync_changing_bounds(ranges: &[(u64, usize, usize)]) {
    use std::sync::atomic::Ordering::{Release, SeqCst};
    let (mut min_b, mut max_b) = (usize::MAX, 0usize);
    for &(_, a, b) in ranges {
        if a < b {
            min_b = min_b.min(a);
            max_b = max_b.max(b);
        }
    }
    CHANGING_MIN.store(min_b, Release);
    CHANGING_MAX.store(max_b, Release);
    CHANGING_ACTIVE.store(ranges.len(), SeqCst);
}

/// Batched [`add_changing_range`] locking `CHANGING_RANGES` once across sorted/merged
/// block runs `[first, last)` for `change`, skipping intervals already covered.
fn add_changing_ranges_batch(change: u64, block_runs: &[(usize, usize)]) {
    if block_runs.is_empty() {
        return;
    }
    {
        let ranges = CHANGING_RANGES.read().unwrap_or_else(|e| e.into_inner());
        if !ranges.is_empty()
            && block_runs.iter().all(|&(first, last)| {
                first >= last || ranges.iter().any(|&(c, a, b)| c == change && a <= first && last <= b)
            })
        {
            return;
        }
    }
    let mut ranges = CHANGING_RANGES.write().unwrap_or_else(|e| e.into_inner());
    let mut existing: Vec<(usize, usize)> = ranges
        .iter()
        .filter_map(|&(c, a, b)| (c == change && a < b).then_some((a, b)))
        .collect();
    let covered_by = |cov: &[(usize, usize)], first: usize, last: usize| -> bool {
        let idx = cov.partition_point(|&(a, _)| a <= first);
        idx > 0 && last <= cov[idx - 1].1
    };
    let mut merged_existing: Vec<(usize, usize)> = Vec::new();
    if !existing.is_empty() {
        existing.sort_unstable();
        for (a, b) in existing {
            match merged_existing.last_mut() {
                Some(prev) if a <= prev.1 => prev.1 = prev.1.max(b),
                _ => merged_existing.push((a, b)),
            }
        }
    }
    let mut runs_sorted: Vec<(usize, usize)> = Vec::new();
    for &(first, last) in block_runs {
        if first < last && !covered_by(&merged_existing, first, last) {
            runs_sorted.push((first, last));
        }
    }
    if runs_sorted.is_empty() {
        return;
    }
    runs_sorted.sort_unstable();
    let mut changed = false;
    for (first, last) in runs_sorted {
        match ranges.last_mut() {
            Some(before) if before.0 == change && first <= before.2 && last >= before.1 => {
                before.1 = before.1.min(first);
                before.2 = before.2.max(last);
            }
            _ => ranges.push((change, first, last)),
        }
        changed = true;
    }
    if changed {
        sync_changing_bounds(&ranges);
    }
}

/// Blocks `change` (a [`Remapping`]'s number) has unmapped so far, joined
/// with that change's last ones when they meet.
fn add_changing_range(change: u64, first: usize, last: usize) {
    if first >= last {
        return;
    }
    let mut ranges = CHANGING_RANGES.write().unwrap_or_else(|e| e.into_inner());
    match ranges.last_mut() {
        Some(before) if before.0 == change && before.2 == first => before.2 = last,
        _ => ranges.push((change, first, last)),
    }
    sync_changing_bounds(&ranges);
}

/// The blocks of `change` only: another change under way keeps its own.
fn remove_changing_ranges(change: u64) {
    let mut ranges = CHANGING_RANGES.write().unwrap_or_else(|e| e.into_inner());
    let before = ranges.len();
    ranges.retain(|&(of, _, _)| of != change);
    if ranges.len() != before {
        sync_changing_bounds(&ranges);
    }
}

fn changing_left_alone(block: usize) -> bool {
    use std::sync::atomic::Ordering::{Acquire, SeqCst};
    if CHANGING_ACTIVE.load(SeqCst) == 0 {
        return false;
    }
    if block < CHANGING_MIN.load(Acquire) || block >= CHANGING_MAX.load(Acquire) {
        return false;
    }
    CHANGING_RANGES
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .any(|&(_, first, last)| (first..last).contains(&block))
}

/// Whether `block` is currently being written by the kernel OR remapped by the
/// runtime (checked after `PROTECTED.set(block)` with `SeqCst` ordering).
fn left_alone_now(block: usize) -> bool {
    kernel_left_alone(block) || changing_left_alone(block)
}

/// Parts of `[from, to)` currently left alone (kernel writes or runtime
/// remappings), sorted.
fn left_alone_in(from: usize, to: usize) -> Vec<(usize, usize)> {
    let mut parts = kernel_left_alone_in(from, to);
    if CHANGING_ACTIVE.load(std::sync::atomic::Ordering::SeqCst) != 0 {
        let ranges = CHANGING_RANGES.read().unwrap_or_else(|e| e.into_inner());
        for &(_, first, last) in ranges.iter() {
            let (a, b) = (first.max(from), last.min(to));
            if a < b {
                parts.push((a, b));
            }
        }
        parts.sort_unstable();
    }
    parts
}

/// Lock-free filter for blocks currently recorded in `Guards::opened`: avoids
/// acquiring `Guards::opened` mutex on the ~99% of guarded blocks not resting.
static RESTING: Bits = Bits::new();

impl Guards {
    fn insert_held(&self, block: usize) {
        self.held.insert(block);
        KNOWN_HOLES.set(block);
    }

    fn remove_held(&self, block: usize) -> bool {
        if KNOWN_HOLES.has(block) {
            KNOWN_HOLES.clear(block);
        }
        self.held.remove(block)
    }

    fn left_alone(&self, block: usize) -> bool {
        left_alone_now(block)
    }

    /// Whether `block` is left open for now: the title has just written it,
    /// with hot-rest escalation capped at `cap`.
    fn rests_capped(&self, block: usize, rest: std::time::Duration, cap: std::time::Duration) -> bool {
        if rest.is_zero() || !RESTING.has(block) {
            return false;
        }
        let opened = self.opened[block % OPENED_SHARDS].0.lock().unwrap_or_else(|e| e.into_inner());
        let (resting, full_expired) = match opened.get(&block) {
            Some(o) => {
                let elapsed = o.at.elapsed();
                let full_rest = o.rest(block, rest);
                let longer = o.rest_capped(block, rest, cap).min(full_rest);
                if elapsed >= rest && elapsed < longer {
                    port6_count(P6_RESTED_HOT, 1);
                }
                (elapsed < longer, elapsed >= full_rest)
            }
            None => (false, true),
        };
        drop(opened);
        if full_expired {
            RESTING.clear_was(block);
        }
        resting
    }

    /// Whether `block` is left open for now as an aliased page-pool block,
    /// using the two-tier alias rest cap ([`alias_rest_cap_for`]).
    fn rests_alias(&self, block: usize, rest: std::time::Duration) -> bool {
        if rest.is_zero() || !RESTING.has(block) {
            return false;
        }
        let base = alias_base_rest(rest);
        let opened = self.opened[block % OPENED_SHARDS].0.lock().unwrap_or_else(|e| e.into_inner());
        let (resting, full_expired) = match opened.get(&block) {
            Some(o) => {
                let elapsed = o.at.elapsed();
                let (full_rest, longer) = if o.hot == 0 && base > rest {
                    let cold = alias_cold_rest(block, base);
                    (cold, cold)
                } else {
                    let full_rest = o.rest(block, base);
                    let cap = alias_rest_cap_for(o.hot);
                    (full_rest, o.rest_capped(block, base, cap).min(full_rest))
                };
                if elapsed >= rest && elapsed < longer {
                    port6_count(P6_RESTED_HOT, 1);
                }
                (elapsed < longer, elapsed >= full_rest)
            }
            None => (false, true),
        };
        drop(opened);
        if full_expired {
            RESTING.clear_was(block);
        }
        resting
    }

    /// Whether `block` is left open for now: the title has just written it.
    fn rests(&self, block: usize, rest: std::time::Duration) -> bool {
        self.rests_capped(block, rest, std::time::Duration::MAX)
    }

    /// A write fault opened `block`.
    fn opened(&self, block: usize) {
        self.opened_with_alias(block, false);
    }

    /// A write fault opened `block`, with caller-captured `was_aliased` from
    /// before `open_given` / `open_fault_run_shared` cleared `self.aliased`.
    fn opened_with_alias(&self, block: usize, was_aliased: bool) {
        const MANY_PER_SHARD: usize = (1 << 14) / OPENED_SHARDS;
        let rest = rest();
        RESTING.set(block);
        let mut opened = self.opened[block % OPENED_SHARDS].0.lock().unwrap_or_else(|e| e.into_inner());
        if opened.len() >= MANY_PER_SHARD {
            let max_hot = hot_rest().saturating_mul(5) / 4;
            let keep = HOT_GRACE.max(max_hot + HOT_COOLDOWN);
            opened.retain(|_, o| o.at.elapsed() < keep);
            if opened.len() >= MANY_PER_SHARD {
                opened.clear();
            }
        }
        put_count(block).store(0, std::sync::atomic::Ordering::Relaxed);
        let now = std::time::Instant::now();
        let (hot, late) = if hot_rest().is_zero() {
            (0, 0)
        } else {
            match opened.get(&block) {
                Some(o) => {
                    // Compare against the effective two-tier alias cap (if aliased)
                    // so 150 ms re-faults escalate cleanly while escaped blocks
                    // step down accurately at full `hot_rest`.
                    let is_aliased = was_aliased || self.aliased.contains(block);
                    let eff_rest = if is_aliased {
                        let base = alias_base_rest(rest);
                        if o.hot == 0 && base > rest {
                            alias_cold_rest(block, base)
                        } else {
                            o.rest_capped(block, base, alias_rest_cap_for(o.hot))
                        }
                    } else {
                        o.rest_capped(block, rest, std::time::Duration::MAX)
                    };
                    let late = now.duration_since(o.at).saturating_sub(eff_rest);
                    let (mut hot, late_count) = opened_next_heat(
                        o.hot,
                        o.late,
                        late,
                        crate::toggled!("VICTORY_HOT_ENTER"),
                    );
                    if is_aliased && hot == 0 && o.hot > 1 && o.late >= HOT_FORGIVEN && late < HOT_GRACE {
                        hot = o.hot.saturating_sub(1);
                    }
                    (hot, late_count)
                }
                None => (0, 0),
            }
        };
        opened.insert(block, Opened { at: now, hot, late });
    }
}

fn opened_next_heat(
    prev_hot: u8,
    prev_late: u8,
    late: std::time::Duration,
    narrow: bool,
) -> (u8, u8) {
    if late < if narrow { HOT_ENTER } else { HOT_GRACE } {
        port6_count(P6_HOT, 1);
        (prev_hot.max(1).saturating_add(1).min(16), 0)
    } else if narrow && prev_late >= HOT_FORGIVEN {
        (0, 0)
    } else if prev_hot > 0 && late < HOT_GRACE {
        (prev_hot, prev_late.saturating_add(1))
    } else if prev_hot > 1 && late < HOT_COOLDOWN {
        (prev_hot - 1, prev_late.saturating_add(1))
    } else {
        (0, 0)
    }
}

/// Returns true if `page_addr`'s primary alias block is currently resting open
/// under [`alias_rest_cap_for`] so background `soft::look_again` skips wasted rescans.
pub(crate) fn alias_is_resting(page_addr: usize) -> bool {
    let check = |other: usize| {
        let block = other / BLOCK;
        if !RESTING.has(block) {
            return false;
        }
        let rest_dur = rest();
        if port_guard() {
            guards_shared().rests_alias(block, rest_dur)
        } else {
            guards().rests_alias(block, rest_dur)
        }
    };
    match crate::inplace::alias_known(page_addr) {
        Some(crate::inplace::Alias::One(other)) => check(other),
        Some(crate::inplace::Alias::Two(a, b)) => check(a) && check(b),
        _ => false,
    }
}

/// Read by many threads at once with renderer port #6 ([`port_guard`]), held
/// alone otherwise and by what changes more than single blocks' states.
static GUARDS: RwLock<Guards> = RwLock::new(Guards {
    protected: &PROTECTED_BLOCKS,
    clean: Blocks::new(),
    absent: Blocks::new(),
    held: Blocks::new(),
    foreign: Blocks::new(),
    aliased: &ALIASED_BLOCKS,
    opened: [const { OpenedShard::new() }; OPENED_SHARDS],
});

/// [`Guards::protected`] and [`Guards::aliased`], atomic words as all the
/// sets are, kept out of the lock so that a look at a few blocks can be made
/// with no lock ([`guard_soft_aliases`]): changed as before, by who holds
/// the lock alone or holds it shared and the block's claim.
static PROTECTED_BLOCKS: Blocks = Blocks::new();
static ALIASED_BLOCKS: Blocks = Blocks::new();

/// Odd while someone holds [`GUARDS`] alone, counted up as it is taken and
/// let go ([`GuardsAlone`]): a look with no lock that finds it even and the
/// same before and after saw no change made by such a holder midway (who
/// holds the lock alone takes no claims).
static GUARDS_ALONE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// [`GUARDS`] held alone, [`GUARDS_ALONE`] odd meanwhile.
struct GuardsAlone(std::sync::RwLockWriteGuard<'static, Guards>);

impl GuardsAlone {
    fn new(g: std::sync::RwLockWriteGuard<'static, Guards>) -> GuardsAlone {
        GUARDS_ALONE.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        GuardsAlone(g)
    }
}

impl Drop for GuardsAlone {
    fn drop(&mut self) {
        // (Before the lock is let go: the field is dropped after this.)
        GUARDS_ALONE.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }
}

impl std::ops::Deref for GuardsAlone {
    type Target = Guards;
    fn deref(&self) -> &Guards {
        &self.0
    }
}

impl std::ops::DerefMut for GuardsAlone {
    fn deref_mut(&mut self) -> &mut Guards {
        &mut self.0
    }
}

/// The guards, alone.
fn guards() -> GuardsAlone {
    if let Ok(g) = GUARDS.try_write() {
        return GuardsAlone::new(g);
    }
    GuardsAlone::new(waited(3, || GUARDS.write().unwrap_or_else(|e| e.into_inner())))
}

/// The guards, shared (renderer port #6): what changes a block's state holds
/// its claim ([`Claims`]).
fn guards_shared() -> std::sync::RwLockReadGuard<'static, Guards> {
    if let Ok(g) = GUARDS.try_read() {
        return g;
    }
    waited(3, || GUARDS.read().unwrap_or_else(|e| e.into_inner()))
}

/// The 4 KiB pages of title memory that what shaders wrote was put into,
/// and the frame it last was: in pieces made when first needed and never let
/// go. Some 20,000 pages a frame are noted by the relay and the landing
/// threads: in a map behind one lock that was 309 waits for it and 280 looks
/// at its table in the 40 s of a profile, as many as all else of the landings'
/// notes (run faults-5).
struct Landed([std::sync::atomic::AtomicPtr<LandedPiece>; Landed::PIECES]);

/// Of 256 MiB: the frame (its low 31 bits and one), 0 for never.
type LandedPiece = [std::sync::atomic::AtomicU32; Landed::PAGES];

impl Landed {
    const PAGES: usize = 1 << 16;
    /// 128 TiB, what a process has.
    const PIECES: usize = 1 << 19;

    fn stamp(frame: u64) -> u32 {
        (frame as u32 & 0x7fff_ffff) + 1
    }

    fn note(&self, page: usize, frame: u64) {
        use std::sync::atomic::Ordering::{AcqRel, Acquire, Relaxed};
        let Some(place) = self.0.get(page / Landed::PAGES) else {
            return;
        };
        let mut piece = place.load(Acquire);
        if piece.is_null() {
            let made: Box<LandedPiece> = Box::new([const { std::sync::atomic::AtomicU32::new(0) }; Landed::PAGES]);
            let made = Box::into_raw(made);
            piece = match place.compare_exchange(std::ptr::null_mut(), made, AcqRel, Acquire) {
                Ok(_) => made,
                Err(there) => {
                    // SAFETY: made just now, and another thread's is there.
                    drop(unsafe { Box::from_raw(made) });
                    there
                }
            };
        }
        // SAFETY: a piece, which is never freed.
        let at = unsafe { &(&*piece)[page % Landed::PAGES] };
        let stamp = Landed::stamp(frame);
        // (Most are noted several times a frame: no write then.)
        if at.load(Relaxed) != stamp {
            at.store(stamp, Relaxed);
        }
    }

    /// Whether `page` was noted in a frame from `since` on, up to `now`.
    fn since(&self, page: usize, since: u64, now: u64) -> bool {
        let Some(place) = self.0.get(page / Landed::PAGES) else {
            return false;
        };
        // SAFETY: null, or a piece, which is never freed.
        let Some(piece) = (unsafe { place.load(std::sync::atomic::Ordering::Acquire).as_ref() }) else {
            return false;
        };
        let stamp = piece[page % Landed::PAGES].load(std::sync::atomic::Ordering::Relaxed);
        stamp != 0 && u64::from(Landed::stamp(now).wrapping_sub(stamp) & 0x7fff_ffff) <= now.saturating_sub(since)
    }
}

static LANDED: Landed = Landed([const { std::sync::atomic::AtomicPtr::new(std::ptr::null_mut()) }; Landed::PIECES]);

/// A page's number, spread.
#[derive(Default)]
struct PageHash(u64);

impl std::hash::Hasher for PageHash {
    fn finish(&self) -> u64 {
        self.0
    }
    fn write(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            self.write_u64(u64::from(byte));
        }
    }
    fn write_u64(&mut self, n: u64) {
        self.0 = (self.0 ^ n).wrapping_mul(0x9e37_79b9_7f4a_7c15).rotate_left(26).wrapping_mul(0x9e37_79b9_7f4a_7c15);
    }
    fn write_usize(&mut self, n: usize) {
        self.write_u64(n as u64);
    }
}

/// What shaders wrote is about to go into title memory at `[at, at + len)`.
pub(crate) fn landing(at: usize, len: usize) {
    {
        let frame = crate::frame::current();
        let (first, last) = (at / KERNEL_PAGE, (at + len.max(1) - 1) / KERNEL_PAGE);
        (first..=last).for_each(|page| LANDED.note(page, frame));
        for (block, others) in elsewhere(at, len) {
            let block = block / KERNEL_PAGE;
            let here = first.max(block)..=last.min(block + BLOCK / KERNEL_PAGE - 1);
            for other in others {
                here.clone().for_each(|page| LANDED.note(page - block + other / KERNEL_PAGE, frame));
            }
        }
    }
    writing(at, len);
}


/// What shaders wrote went into title memory through another view of the
/// same pages (`crate::inplace::beside`): `pages` (of 4 KiB, by number)
/// hold some of it, all of them in `spans` (address, bytes).
///
/// Nothing faulted and no guard was opened. A guarded block stays read-only,
/// clean, and known by its bit ([`PUBLISHED`]), all of which say that the
/// title wrote nothing there: our write is an entry of the journal, which
/// every answer about the block comes from, the quick ones and the guards'
/// alike (a block whose guard is off they report anyway). So neither the
/// guards' lock nor a protection is touched here, or by the next refresh.
/// Noted after the bytes are in, never before: a copy that read the block
/// before they were did so with the number of an asking made before that,
/// which is under the one given here, and takes it again; noted before, a
/// copy could read the older bytes with a number above the note's.
///
/// Returns the note's number, and for each 64 KiB block noted the number of
/// the block's last write before (0: none is known).
pub(crate) fn landed_beside(pages: &[usize], spans: &[(usize, usize)]) -> (u64, Vec<(usize, u64)>) {
    let mut before = Vec::with_capacity(spans.len());
    let noted;
    // The same pages at other addresses: copies of the memory there have not
    // what was put in either.
    let elsewhere: Vec<(usize, Vec<usize>)> = spans.iter().flat_map(|&(at, len)| elsewhere(at, len)).collect();
    {
        let frame = crate::frame::current();
        for &page in pages {
            LANDED.note(page, frame);
        }
        for (block, others) in &elsewhere {
            let first = block / KERNEL_PAGE;
            for &page in pages.iter().filter(|&&page| (first..first + BLOCK / KERNEL_PAGE).contains(&page)) {
                others.iter().for_each(|other| LANDED.note(page - first + other / KERNEL_PAGE, frame));
            }
        }
    }
    {
        let mut blocks: Vec<(usize, u16)> = Vec::with_capacity(spans.len());
        for &page in pages {
            let (block, part) = (page / PARTS, 1u16 << (page % PARTS));
            match blocks.last_mut() {
                Some((last, parts)) if *last == block => *parts |= part,
                _ => blocks.push((block, part)),
            }
        }
        let others = || elsewhere.iter().flat_map(|(_, others)| others.iter().map(|other| other / PAGE));
        if port_journal() {
            // Renderer port #7: shared, the parts of its pages held.
            let j = journal();
            let mut held = j.notes.hold(shards_of_pages(blocks.iter().map(|b| b.0).chain(others())), true);
            let now = next_asking();
            noted = now;
            for (block, parts) in blocks {
                before.push((block, held.note(block, parts, now)));
            }
            for other in others() {
                held.note(other, WHOLE, now);
            }
            port7_count(P7_SHARED_NOTES, 1);
        } else {
            let mut j = journal_mut();
            let now = next_asking();
            noted = now;
            for (block, parts) in blocks {
                before.push((block, j.notes.note(block, parts, now)));
            }
            for other in others() {
                j.notes.note(other, WHOLE, now);
            }
        }
    }
    for &(at, len) in spans {
        // The runtime's table's pages there or at the same pages elsewhere
        // (`crate::soft`): not in the journal, stamped.
        crate::soft::bytes_changed(at, len);
        // A placed texture there changes with no descriptor written.
        crate::descriptor::host::remapped(at, len);
    }
    note_beside_write(spans, &elsewhere);
    for other in elsewhere.into_iter().flat_map(|(_, others)| others) {
        crate::descriptor::host::remapped(other, BLOCK);
    }
    (noted, before)
}

/// Whether every write of the title's to 64 KiB block `block` so far is in
/// the journal ([`PUBLISHED`]).
pub(crate) fn block_published(block: usize) -> bool {
    published(block * BLOCK, (block + 1) * BLOCK)
}

/// Whether shaders' writes went into a page of `[at, at + len)` in the last
/// `frames` frames.
pub(crate) fn landed_lately(at: usize, len: usize, frames: u64) -> bool {
    let now = crate::frame::current();
    (at / 4096..=(at + len.max(1) - 1) / 4096).any(|page| LANDED.since(page, now.saturating_sub(frames), now))
}

/// Whether every block of `[at, at + len)` is view memory written since a
/// host copy last took it: guarded then, and the guard is off. (Written by
/// the title, or by us putting a flight's shader writes into it, if not
/// beside the guard, [`landed_beside`].) Not for
/// blocks no copy ever took, which were never guarded: the caller's range
/// lies in a copy a flight was given, which took all of it. (Nor for blocks
/// read-only by way of another view of their page: whether they were written
/// since is not known.)
pub(crate) fn written_since_taken(at: usize, len: usize) -> bool {
    if len == 0 {
        return false;
    }
    let g = guards_shared();
    (at / BLOCK..=(at + len - 1) / BLOCK)
        .all(|b| !g.clean.contains(b) && !g.absent.contains(b) && !g.protected.contains(b))
}

/// For view memory: the pages of `[start, end)`'s blocks written since
/// they were last guarded (all of a block's pages), guarding them again
/// before the caller copies them. `None` if the memory is not a view.
#[cfg(test)]
fn guard(start: usize, end: usize) -> Option<Vec<usize>> {
    guard_inner(start, end, false)
}

fn guard_inner(start: usize, end: usize, skip_soft: bool) -> Option<Vec<usize>> {
    // A range whose first block the guards hold already (read-only by our
    // hand, or noted absent) is a view: no question to Windows. The
    // question walks the page tables to the end of the pages that share the
    // first one's state, and a guarded view is one long run of read-only
    // pages: 0.6 ms for the title's 174 MB heap, 16 times a frame, and most
    // of the 68 ms a frame of "guards" (run 58).
    // `VICTORY_GUARD_ASK=1` asks every time, as before.
    static ASK: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    let (first, last) = (start / BLOCK, end.div_ceil(BLOCK));
    let known = !*ASK.get_or_init(|| std::env::var_os("VICTORY_GUARD_ASK").is_some_and(|v| v == "1"))
        && (PROTECTED.any(first, last)
            || skip_soft
            || {
                // (Renderer port #6: shared, a look only.)
                let of = |g: &Guards| g.protected.contains(first) || g.absent.contains(first);
                if port_guard() { of(&guards_timed_shared()) } else { of(&guards_timed()) }
            });
    if !known && !is_view(start, end) {
        return None;
    }
    install();
    // The holes that an ordinary commit may have filled, with no word of the
    // runtime's. Windows is asked with the lock not held (the range is, no
    // other thread asks about it: `ASKING`); what the runtime tells meanwhile
    // takes the block out of the set, and it is looked at as any other.
    let rest = rest();
    thread_local! {
        static GUARD_SCRATCH: std::cell::RefCell<(Vec<usize>, Vec<(usize, bool)>)> =
            const { std::cell::RefCell::new((Vec::new(), Vec::new())) };
    }
    struct GuardScratch {
        unsure: Vec<usize>,
        came: Vec<(usize, bool)>,
    }
    impl Drop for GuardScratch {
        fn drop(&mut self) {
            self.unsure.clear();
            self.came.clear();
            if self.unsure.capacity() > 4096 {
                self.unsure.shrink_to(4096);
            }
            if self.came.capacity() > 4096 {
                self.came.shrink_to(4096);
            }
            GUARD_SCRATCH.with(|s| {
                *s.borrow_mut() = (std::mem::take(&mut self.unsure), std::mem::take(&mut self.came));
            });
        }
    }
    let mut scratch = GUARD_SCRATCH.with(|s| {
        let (unsure, came) = std::mem::take(&mut *s.borrow_mut());
        GuardScratch { unsure, came }
    });
    let fill_unsure = |g: &Guards, unsure: &mut Vec<usize>| -> bool {
        let soft_word = |w: usize| if skip_soft { crate::soft::table_word(w) } else { 0 };
        let all_known = !BESIDE.any(first, last)
            && (first / 64..last.div_ceil(64)).all(|word| {
                let of_bits = in_word(word * 64, first, last);
                let known = g.clean.word(word) | g.held.word(word) | soft_word(word);
                of_bits & !known == 0
            });
        if all_known {
            return false;
        }
        unsure.clear();
        unsure.extend(
            g.absent
                .range(first..last)
                .filter(|block| !g.held.contains(*block) && (!skip_soft || !crate::soft::any(*block * BLOCK, (*block + 1) * BLOCK))),
        );
        true
    };
    if port_guard() {
        // Keep the single shared `GUARDS` lock straight into `guard_shared_held`
        // on the common path where no uncommitted holes need out-of-lock queries.
        let g = guards_timed_shared();
        if !fill_unsure(&g, &mut scratch.unsure) {
            #[cfg(feature = "diagnostics")]
            tally(3, 1);
            return Some(Vec::new());
        }
        if scratch.unsure.is_empty() {
            if !VIEWS.all(first, last) {
                (first..last).for_each(|block| VIEWS.set(block));
            }
            return Some(guard_shared_held(g, first, last, &[], rest, skip_soft));
        }
    } else if !fill_unsure(&guards_timed(), &mut scratch.unsure) {
        // Nothing written, mapped or new since the range was last taken.
        #[cfg(feature = "diagnostics")]
        tally(3, 1);
        return Some(Vec::new());
    }
    let mut uncommitted_until = first;
    for &block in &scratch.unsure {
        // One question for the blocks of a region.
        if block >= uncommitted_until {
            uncommitted_until = uncommitted_end(block);
            #[cfg(feature = "diagnostics")]
            tally(9, 1);
        }
        if block >= uncommitted_until {
            // The hole may have been given up, and its address be the
            // title's heap's, or code's, now: not ours to guard.
            scratch.came.push((block, is_view(block * BLOCK, (block + 1) * BLOCK)));
        }
    }
    if port_guard() {
        // (Renderer port #6: known for a view from now on.)
        if !VIEWS.all(first, last) {
            (first..last).for_each(|block| VIEWS.set(block));
        }
        return Some(guard_shared(first, last, &scratch.came, rest, skip_soft));
    }
    let mut g = guards_timed();
    #[cfg(feature = "diagnostics")]
    tally(4, 1);
    for &(block, view) in &scratch.came {
        if g.absent.remove(block) && !view {
            g.foreign.insert(block);
        }
    }
    // The range's blocks that are neither clean nor known to be holes. A
    // frame asks about some 10 GB of view memory, 150,000 blocks, nearly all
    // clean.
    let mut written = Vec::new();
    for word in first / 64..last.div_ceil(64) {
        let soft_mask = if skip_soft { crate::soft::table_word(word) } else { 0 };
        let known = (g.clean.word(word) & !BESIDE.word(word)) | g.absent.word(word) | soft_mask;
        written.extend(BitsOf(!known & in_word(word * 64, first, last)).map(|bit| word * 64 + bit));
    }
    let mut run: Option<(usize, usize)> = None;
    for &block in &written {
        if let Some((from, to)) = run
            && to != block
        {
            protect(&g, from, to);
            run = None;
            // Faults of the title's wait for the lock: each block is done on
            // its own, and looked at anew below.
            drop(g);
            g = guards_timed();
        }
        // Told as written by this, and read by the caller after.
        if BESIDE.take(block) {
            put_count(block).store(0, std::sync::atomic::Ordering::Relaxed);
        }
        if g.protected.contains(block) {
            // Read-only by way of another view of its page, or not clean
            // because one could not be made so. (Or clean, and bytes were put
            // in beside the guard: it stays.)
            if let Some((from, to)) = run.take() {
                protect(&g, from, to);
            }
            if g.clean.contains(block) {
                continue;
            }
            if cover(&g, block, block + 1, None) {
                g.clean.insert(block);
            }
        } else if !g.foreign.contains(block)
            && !g.left_alone(block)
            && !g.rests(block, rest)
            && !crate::soft::leaving(block * BLOCK, (block + 1) * BLOCK)
        {
            run = Some((run.map_or(block, |r| r.0), block + 1));
        } else if let Some((from, to)) = run.take() {
            protect(&g, from, to);
        }
    }
    if let Some((from, to)) = run {
        protect(&g, from, to);
    }
    drop(g);
    #[cfg(feature = "diagnostics")]
    crate::faultbook::note(crate::faultbook::What::Asked, first, last, written.len() as u64);
    Some(written)
}

/// The rest of [`guard`] with renderer port #6: the lock shared, and a
/// block's claim held while its state changes. What a fault opens meanwhile
/// is opened before or after the block's state is looked at and changed,
/// never in between; a block whose claim another holds (a fault, a cover of
/// another range's) is left as it is, written: told so now, and looked at
/// again at the next asking.
fn guard_shared(first: usize, last: usize, came: &[(usize, bool)], rest: std::time::Duration, skip_soft: bool) -> Vec<usize> {
    guard_shared_held(guards_timed_shared(), first, last, came, rest, skip_soft)
}

fn guard_shared_held(
    g: std::sync::RwLockReadGuard<'static, Guards>,
    first: usize,
    last: usize,
    came: &[(usize, bool)],
    rest: std::time::Duration,
    skip_soft: bool,
) -> Vec<usize> {
    if !came.is_empty() {
        // `absent` and `foreign` are both atomic bitsets and `Asking::hold(first, last)`
        // keeps other askings off this range: no exclusive `GUARDS` lock needed.
        for &(block, view) in came {
            if g.absent.remove(block) && !view {
                g.foreign.insert(block);
            }
        }
    }
    port6_count(P6_GUARDS, 1);
    #[cfg(feature = "diagnostics")]
    tally(4, 1);
    let mut written = Vec::new();
    for word in first / 64..last.div_ceil(64) {
        let soft_mask = if skip_soft { crate::soft::table_word(word) } else { 0 };
        let known = (g.clean.word(word) & !BESIDE.word(word)) | g.absent.word(word) | soft_mask;
        written.extend(BitsOf(!known & in_word(word * 64, first, last)).map(|bit| word * 64 + bit));
    }
    let mut hint = UncommittedHint::default();
    let mut run: Option<(usize, usize)> = None;
    for &block in &written {
        if let Some((from, to)) = run
            && to != block
        {
            flush_run(&g, from, to, &mut hint);
            run = None;
        }
        // Told as written by this, and read by the caller after.
        if BESIDE.take(block) {
            put_count(block).store(0, std::sync::atomic::Ordering::Relaxed);
        }
        if g.protected.contains(block) {
            if let Some((from, to)) = run.take() {
                flush_run(&g, from, to, &mut hint);
            }
            if g.clean.contains(block) {
                continue;
            }
            // (No other claim is held here.)
            let mut claims = Claims::wait_for(&[block]);
            if g.protected.contains(block) && !g.clean.contains(block) && cover(&g, block, block + 1, Some(&mut claims)) {
                g.clean.insert(block);
            }
        } else if !g.foreign.contains(block)
            && !g.left_alone(block)
            && !g.rests(block, rest)
            && !crate::soft::leaving(block * BLOCK, (block + 1) * BLOCK)
        {
            run = Some((run.map_or(block, |r| r.0), block + 1));
        } else if let Some((from, to)) = run.take() {
            flush_run(&g, from, to, &mut hint);
        }
    }
    if let Some((from, to)) = run {
        flush_run(&g, from, to, &mut hint);
    }
    written.retain(|&b| !g.absent.contains(b));
    drop(g);
    #[cfg(feature = "diagnostics")]
    crate::faultbook::note(crate::faultbook::What::Asked, first, last, written.len() as u64);
    written
}

fn flush_run(g: &Guards, from: usize, to: usize, hint: &mut UncommittedHint) {
    if vp_budget_has_room() {
        protect_claimed(g, from, to, hint);
    } else {
        probe_unshown_holes(g, from, to, hint);
    }
}

/// Probes `!in_view` sub-ranges for uncommitted/placeholder holes when VP
/// budget is exhausted, populating `g.absent` / `KNOWN_HOLES` without calling
/// `VirtualProtect` or mutating `PROTECTED`.
fn probe_unshown_holes(g: &Guards, from: usize, to: usize, hint: &mut UncommittedHint) {
    if !STREAMED.any(from, to) {
        return;
    }
    let holes = known_holes();
    let single_here;
    let multi_here;
    let sub_ranges: &[(usize, usize, bool)] = if to - from <= 1 {
        single_here = [(from, to, crate::inplace::is_block_shown(from))];
        &single_here
    } else {
        multi_here = crate::inplace::split_block_range_by_views_annotated(from, to);
        &multi_here
    };
    let mut claims = Claims::none();
    for &(sub_from, sub_to, in_view) in sub_ranges {
        if in_view || !STREAMED.any(sub_from, sub_to) {
            continue;
        }
        let mut run_start = None;
        for block in sub_from..sub_to {
            if !crate::soft::any(block * BLOCK, (block + 1) * BLOCK) && claims.try_one(block) {
                if crate::soft::any(block * BLOCK, (block + 1) * BLOCK) || left_alone_now(block) {
                    claims.release_last(block);
                    if let Some(s) = run_start.take() {
                        let mut lo = s;
                        skip_uncommitted_here_opt(g, holes, &mut lo, block, hint, true, false, true);
                        claims.release_all();
                    }
                } else {
                    run_start.get_or_insert(block);
                }
            } else if let Some(s) = run_start.take() {
                let mut lo = s;
                skip_uncommitted_here_opt(g, holes, &mut lo, block, hint, true, false, true);
                claims.release_all();
            }
        }
        if let Some(s) = run_start {
            let mut lo = s;
            skip_uncommitted_here_opt(g, holes, &mut lo, sub_to, hint, true, false, true);
            claims.release_all();
        }
    }
}

/// [`protect`] of `[from, to)` with the lock shared: of the blocks whose
/// claims can be had now, each run, its other views' blocks only where their
/// claims can be had too.
fn protect_claimed(g: &Guards, from: usize, to: usize, hint: &mut UncommittedHint) {
    #[cfg(test)]
    in_flight(Step::Found);
    let mut claims = Claims::none();
    let mut start = None;
    for block in from..to {
        if claims.try_one(block) {
            start.get_or_insert(block);
        } else if let Some(s) = start.take() {
            protect_run(g, s, block, &mut claims, hint);
        }
    }
    if let Some(s) = start {
        protect_run(g, s, to, &mut claims, hint);
    }
}

fn protect_run(g: &Guards, from: usize, to: usize, claims: &mut Claims, hint: &mut UncommittedHint) {
    #[cfg(feature = "diagnostics")]
    crate::faultbook::note(crate::faultbook::What::Taken, from, to, 0);
    protect_here_with_hint(g, from, to, hint);
    cover(g, from, to, Some(claims));
}

/// Whether `[start, end)` is view memory. The title's views lie in
/// placeholders, mapped and unmapped block by block as it streams, so a
/// range can begin in a block that is not mapped right now: the first
/// pages of the range that are there decide. A range with nothing there
/// counts as a view (its blocks are noted absent, and looked at again when
/// the runtime maps them).
///
/// Looking at the first address only took such a range for "not a view":
/// its copy was marked not watched for good and copied whole at every
/// refresh, around its unmapped pages (run 54: 300 such ranges, 570 MB
/// copied a frame for them, 255 copies a frame reading around holes).
/// `VICTORY_GUARD_HOLES=0` looks at the first address only, as before.
fn is_view(start: usize, end: usize) -> bool {
    use windows_sys::Win32::System::Memory::{
        MEM_COMMIT, MEM_MAPPED, MEMORY_BASIC_INFORMATION, VirtualQuery,
    };
    static HOLES: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    let holes = *HOLES.get_or_init(|| std::env::var_os("VICTORY_GUARD_HOLES").is_none_or(|v| v != "0"));
    let mut at = start;
    loop {
        if let Some(region) = query_region_addr(at) {
            let is_placeholder = region.region_type & REGION_PLACEHOLDER != 0;
            if !is_placeholder && region.region_type & REGION_MAPPED_PAGEFILE != 0 {
                return true;
            }
            if !is_placeholder && region.region_type & REGION_PRIVATE != 0 && region.commit_size >= region.region_size {
                return false;
            }
            if is_placeholder || (region.region_type & REGION_PRIVATE != 0 && region.commit_size == 0) {
                if !holes {
                    return false;
                }
                let next = region.allocation_base.saturating_add(region.region_size);
                if next <= at || next >= end {
                    return true;
                }
                at = next;
                continue;
            }
        }
        // SAFETY: plain data filled in by the query.
        let mut info: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
        // SAFETY: a valid out pointer of the right size.
        let n = unsafe { VirtualQuery(at as *const _, &mut info, size_of_val(&info)) };
        if n == 0 {
            return false;
        }
        if info.Type == MEM_MAPPED {
            return true;
        }
        // Committed memory that is no view (the title's heaps, ours), or
        // the answer as it was before.
        if info.State == MEM_COMMIT || !holes {
            return false;
        }
        // A hole (a placeholder, or free): on to what follows it.
        let next = (info.BaseAddress as usize).saturating_add(info.RegionSize);
        if next <= at || next >= end {
            return true;
        }
        at = next;
    }
}

/// Makes blocks `[from, to)` read-only and notes them guarded and clean;
/// block by block if they span views, leaving out any that fail, and
/// noting those not committed (unmapped) absent. The same physical pages
/// at every other view of them are made read-only too: a write through
/// one of those is this memory written, and only a fault can say so.
/// `VICTORY_VIEW_GUARD=0` leaves the other views as they are, as before.
fn protect(g: &Guards, from: usize, to: usize) {
    #[cfg(feature = "diagnostics")]
    crate::faultbook::note(crate::faultbook::What::Taken, from, to, 0);
    protect_here(g, from, to);
    cover(g, from, to, None);
}

/// Views of one page past which its views are not guarded together.
pub(crate) const MANY_VIEWS: usize = 64;

/// Whether all the views of a guarded page are guarded together
/// (`VICTORY_VIEW_GUARD`).
const fn view_guard() -> bool {
    true
}

/// Diagnostics: blocks guarded together with their other views, blocks
/// opened because another view of theirs was written, and blocks opened
/// because a view of theirs was mapped; since the start.
#[cfg(feature = "diagnostics")]
pub(crate) static ALIASES: [std::sync::atomic::AtomicU64; 3] = [const { std::sync::atomic::AtomicU64::new(0) }; 3];

/// Of the blocks `[from, to)`, which are read-only by our hand where they
/// can be: every other view of their pages is made read-only too. Where one
/// cannot be (the kernel writes through it now, or the runtime is changing
/// it), a write through it would not be seen: that block is not clean, and
/// told as written at every asking, until it can. Whether all are covered.
///
/// With the lock shared (renderer port #6), `claims` holds the claims of
/// `[from, to)`'s blocks, and gets those of the other views' blocks it can
/// have now; a view whose block's claim cannot be had is not covered.
fn cover(g: &Guards, from: usize, to: usize, claims: Option<&mut Claims>) -> bool {
    let mut entries: Vec<(usize, Vec<usize>)> = Vec::new();
    let mut unique_others: Vec<usize> = Vec::new();
    for (page, others) in elsewhere(from * BLOCK, (to - from) * BLOCK) {
        let block = page / BLOCK;
        if !g.protected.contains(block) {
            continue; // not there, or not ours to guard
        }
        #[cfg(feature = "diagnostics")]
        ALIASES[0].fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        g.aliased.insert(block);
        let other_blocks: Vec<usize> = others.into_iter().map(|o| o / BLOCK).collect();
        unique_others.extend_from_slice(&other_blocks);
        entries.push((block, other_blocks));
    }
    if unique_others.is_empty() {
        return true;
    }
    unique_others.sort_unstable();
    unique_others.dedup();
    let results = protect_aliases_batch(g, &unique_others, claims);
    let mut all = true;
    for (block, other_blocks) in entries {
        let covered = other_blocks.iter().all(|ob| {
            unique_others
                .binary_search(ob)
                .ok()
                .is_some_and(|idx| results[idx].0)
        });
        if !covered {
            all = false;
            g.clean.remove(block);
        }
    }
    all
}

/// Makes `block` read-only: another view of a page a copy is about to take
/// through its own, so that a write through this one faults too. It is not
/// noted clean: the copies of title memory at this view have not taken the
/// page ([`guard`] tells such a block as written, then notes it clean).
/// Returns whether it is read-only now, and whether the block was read-only
/// already (or a page of the runtime's table, which faults), as found once its
/// claim is held: if not, what came through it until now was not seen, and the
/// table pages it shows are to be taken as written ([`guard_soft_aliases`]).
fn protect_alias_was(g: &Guards, block: usize, claims: Option<&mut Claims>) -> (bool, bool) {
    use windows_sys::Win32::System::Memory::{PAGE_READONLY, PAGE_READWRITE, VirtualProtect};
    if let Some(claims) = claims
        && !claims.holds(block)
        && !claims.try_one(block)
    {
        // Another changes it now (a fault opens it): not covered.
        return (false, false);
    }
    // Shown by the runtime's table and not mapped (`crate::soft`): nothing
    // writes it in place without a fault, which tells of it.
    if crate::soft::any(block * BLOCK, (block + 1) * BLOCK) {
        return (true, true);
    }
    g.aliased.insert(block);
    if g.protected.contains(block) {
        return (true, true);
    }
    if g.left_alone(block) || g.rests_alias(block, rest()) {
        return (false, false);
    }
    #[cfg(test)]
    in_flight(Step::AliasFound);
    // Ahead of the protection.
    PROTECTED.set(block);
    #[cfg(test)]
    in_flight(Step::AliasNoted);
    // (Again, with the bit set: [`left_alone_now`].)
    if left_alone_now(block) {
        PROTECTED.clear(block);
        return (false, false);
    }
    let mut old = 0;
    #[cfg(feature = "diagnostics")]
    let started = std::time::Instant::now();
    // SAFETY: title view memory; only its protection changes.
    let done = unsafe { VirtualProtect((block * BLOCK) as *const _, BLOCK, PAGE_READONLY, &mut old) } != 0;
    guard_class(block, 1);
    #[cfg(feature = "diagnostics")]
    {
        tally(5, 1);
        tally(8, started.elapsed().as_nanos() as u64);
    }
    if done && matches!(old, PAGE_READWRITE | PAGE_READONLY) {
        #[cfg(test)]
        in_flight(Step::AliasReadOnly);
        g.protected.insert(block);
        #[cfg(feature = "diagnostics")]
        crate::faultbook::note(crate::faultbook::What::Alias, block, 0, 0);
        return (true, false);
    }
    if done {
        // Not for us to guard: as it was.
        // SAFETY: as above.
        unsafe { VirtualProtect((block * BLOCK) as *const _, BLOCK, old, &mut old) };
    }
    PROTECTED.clear(block);
    (false, false)
}

/// Coalesced batch version of [`protect_alias_was`] for a sorted, deduplicated
/// slice of 64 KiB alias blocks. Returns a parallel `Vec<(now, guarded)>` with
/// identical semantics to calling [`protect_alias_was`] on each block, while
/// issuing one `VirtualProtect` per contiguous run of blocks (falling back to
/// single-block `VirtualProtect` if a run crosses a view boundary or unexpected
/// protection).
fn protect_aliases_batch(g: &Guards, blocks: &[usize], claims: Option<&mut Claims>) -> Vec<(bool, bool)> {
    let mut uncommitted: (usize, usize, bool) = (0, 0, false);
    protect_aliases_batch_with_hint(g, blocks, claims, &mut uncommitted)
}

fn protect_aliases_batch_with_hint(
    g: &Guards,
    blocks: &[usize],
    mut claims: Option<&mut Claims>,
    uncommitted: &mut (usize, usize, bool),
) -> Vec<(bool, bool)> {
    use windows_sys::Win32::System::Memory::{PAGE_READONLY, PAGE_READWRITE, VirtualProtect};
    let holes = known_holes();
    let mut results = vec![(false, false); blocks.len()];
    let rest_dur = rest();
    let check_holds = claims.as_ref().is_some_and(|c| !c.is_empty());
    debug_assert!(blocks.windows(2).all(|w| w[0] < w[1]));

    // Phase 1: unlocked pre-filter so we resolve view boundaries BEFORE taking
    // any `Claims` or setting `PROTECTED` bits.
    let mut cand: Vec<usize> = Vec::with_capacity(blocks.len());
    for (pos, &block) in blocks.iter().enumerate() {
        if (g.protected.contains(block) && g.aliased.contains(block) && !BUSY.any(block, block + 1))
            || crate::soft::any(block * BLOCK, (block + 1) * BLOCK)
        {
            results[pos] = (true, true);
            continue;
        }
        if !PROTECTED.has(block)
            && (g.absent.contains(block)
                || g.foreign.contains(block)
                || g.left_alone(block)
                || g.rests_alias(block, rest_dur))
        {
            continue;
        }
        cand.push(pos);
    }
    if cand.is_empty() {
        return results;
    }

    // Phase 2: split candidate runs against `VIEWS` outside all per-block `Claims`.
    let mut raw_runs: Vec<(usize, usize, usize)> = Vec::new();
    let mut raw_block_runs: Vec<(usize, usize)> = Vec::new();
    let mut i = 0;
    while i < cand.len() {
        let base_block = blocks[cand[i]];
        let mut j = i + 1;
        if !FAULT_VAD.has(base_block) {
            while j < cand.len() {
                let b = blocks[cand[j]];
                if b != blocks[cand[j - 1]] + 1 || FAULT_VAD.has(b) {
                    break;
                }
                j += 1;
            }
        }
        let run_end = base_block + (j - i);
        raw_runs.push((i, base_block, run_end));
        raw_block_runs.push((base_block, run_end));
        i = j;
    }
    let mut split_runs: Vec<(usize, usize, bool)> = Vec::new();
    crate::inplace::split_block_runs_by_views_annotated(&raw_block_runs, &mut split_runs);

    // Phase 3: build per-view sub-runs ordered for batch VirtualProtect.
    let mut multi_runs: Vec<(usize, usize, bool)> = Vec::new();
    let mut single_runs: Vec<(usize, usize, bool)> = Vec::new();
    let mut sr_idx = 0usize;
    for &(run_lo, run_base, run_end) in &raw_runs {
        let mut covered = run_base;
        while covered < run_end {
            let (sub_from, sub_to, in_view) = split_runs[sr_idx];
            sr_idx += 1;
            debug_assert_eq!(sub_from, covered);
            let lo = run_lo + (sub_from - run_base);
            let hi = run_lo + (sub_to - run_base);
            if hi - lo >= 2 {
                multi_runs.push((lo, hi, in_view));
            } else {
                single_runs.push((lo, hi, in_view));
            }
            covered = sub_to;
        }
    }
    debug_assert_eq!(sr_idx, split_runs.len());
    multi_runs.sort_unstable_by_key(|&(lo, hi, _)| hi - lo);
    let mut stack: Vec<(usize, usize, bool, bool)> = Vec::with_capacity(single_runs.len() + multi_runs.len());
    stack.extend(single_runs.into_iter().rev().map(|(lo, hi, iv)| (lo, hi, iv, false)));
    stack.extend(multi_runs.into_iter().map(|(lo, hi, iv)| (lo, hi, iv, false)));

    let release_slice = |sub_vp: &[(usize, bool)], range: std::ops::Range<usize>, claims: &mut Option<&mut Claims>| {
        if let Some(c) = claims.as_deref_mut() {
            for &(pos, claimed_here) in &sub_vp[range] {
                if claimed_here {
                    c.release_block(blocks[pos]);
                }
            }
        }
    };
    let protect_one = |pos: usize, results: &mut [(bool, bool)]| -> bool {
        let block = blocks[pos];
        let mut old = 0;
        let started = std::time::Instant::now();
        // SAFETY: title view memory; only its protection changes.
        let done = unsafe { VirtualProtect((block * BLOCK) as *const _, BLOCK, PAGE_READONLY, &mut old) } != 0;
        let vp_ns = started.elapsed().as_nanos() as u64;
        record_vp_stat(vp_ns, true, done);
        guard_class(block, 1);
        #[cfg(feature = "diagnostics")]
        {
            tally(5, 1);
            tally(8, vp_ns);
        }
        if done && matches!(old, PAGE_READWRITE | PAGE_READONLY) {
            #[cfg(test)]
            in_flight(Step::AliasReadOnly);
            g.protected.insert(block);
            #[cfg(feature = "diagnostics")]
            crate::faultbook::note(crate::faultbook::What::Alias, block, 0, 0);
            results[pos] = (true, false);
            return false;
        }
        if done {
            // SAFETY: as above; restore unexpected protection.
            unsafe { VirtualProtect((block * BLOCK) as *const _, BLOCK, old, &mut old) };
            g.aliased.remove(block);
            g.foreign.insert(block);
            PROTECTED.clear(block);
            return false;
        }
        PROTECTED.clear(block);
        true
    };
    let mark_absent = |block: usize, ph: bool| {
        g.aliased.remove(block);
        g.absent.insert(block);
        if holes && ph {
            g.insert_held(block);
        }
        PROTECTED.clear(block);
    };
    let skip_uncommitted = |sub_vp: &[(usize, bool)],
                            lo: &mut usize,
                            hi: usize,
                            uncommitted: &mut (usize, usize, bool),
                            force_probe: bool|
     -> usize {
        let before = *lo;
        while *lo < hi {
            let block = blocks[sub_vp[*lo].0];
            if block >= uncommitted.0 && block < uncommitted.1 {
                mark_absent(block, uncommitted.2);
                *lo += 1;
                continue;
            }
            if !force_probe && !(block == uncommitted.1 && uncommitted.1 > uncommitted.0) {
                break;
            }
            let (start, end, ph) = query_uncommitted(block);
            #[cfg(feature = "diagnostics")]
            tally(9, 1);
            if end <= block {
                if !(block == uncommitted.1 && uncommitted.1 > uncommitted.0) {
                    *uncommitted = (0, 0, false);
                }
                break;
            }
            if block == uncommitted.1 && uncommitted.1 > uncommitted.0 && uncommitted.2 == ph {
                uncommitted.0 = uncommitted.0.min(start);
                uncommitted.1 = end;
            } else {
                *uncommitted = (start, end, ph);
            }
            while *lo < hi {
                let b = blocks[sub_vp[*lo].0];
                if b < uncommitted.0 || b >= uncommitted.1 {
                    break;
                }
                mark_absent(b, uncommitted.2);
                *lo += 1;
            }
        }
        *lo - before
    };

    // Phase 4: claim, mark `PROTECTED`, and VirtualProtect one view sub-run at
    // a time so no `Claims` or `PROTECTED` bits outlive each sub-run or wait across `VIEWS`.
    const MAX_SUB_VP_BLOCKS: usize = 256;
    let _vp_guard = (!stack.is_empty()).then(VpActiveGuard::enter);
    let mut sub_vp: Vec<(usize, bool)> = Vec::new();
    let mut sub_stack: Vec<(usize, usize)> = Vec::new();
    while let Some((sub_lo, sub_hi, in_view, mut run_charged)) = stack.pop() {
        let split_tail = if sub_hi - sub_lo > MAX_SUB_VP_BLOCKS {
            let split = sub_lo + MAX_SUB_VP_BLOCKS;
            stack.push((split, sub_hi, in_view, run_charged));
            Some(split)
        } else {
            None
        };
        let sub_hi = split_tail.unwrap_or(sub_hi);
        sub_vp.clear();
        for &pos in &cand[sub_lo..sub_hi] {
            let block = blocks[pos];
            let mut claimed_here = false;
            if let Some(ref mut c) = claims
                && (!check_holds || !c.holds(block))
            {
                if !c.try_one(block) {
                    continue;
                }
                claimed_here = true;
            }
            if crate::soft::any(block * BLOCK, (block + 1) * BLOCK) {
                if claimed_here && let Some(ref mut c) = claims {
                    c.release_last(block);
                }
                results[pos] = (true, true);
                continue;
            }
            if g.absent.contains(block)
                || g.foreign.contains(block)
                || crate::soft::leaving(block * BLOCK, (block + 1) * BLOCK)
            {
                if claimed_here && let Some(ref mut c) = claims {
                    c.release_last(block);
                }
                continue;
            }
            g.aliased.insert(block);
            if g.protected.contains(block) {
                if claimed_here && let Some(ref mut c) = claims {
                    c.release_last(block);
                }
                results[pos] = (true, true);
                continue;
            }
            if g.left_alone(block) || g.rests_alias(block, rest_dur) {
                if claimed_here && let Some(ref mut c) = claims {
                    c.release_last(block);
                }
                continue;
            }
            #[cfg(test)]
            in_flight(Step::AliasFound);
            PROTECTED.set(block);
            #[cfg(test)]
            in_flight(Step::AliasNoted);
            if left_alone_now(block) {
                PROTECTED.clear(block);
                if claimed_here && let Some(ref mut c) = claims {
                    c.release_last(block);
                }
                continue;
            }
            sub_vp.push((pos, claimed_here));
        }
        if sub_vp.is_empty() {
            continue;
        }
        sub_stack.clear();
        let mut s = 0usize;
        while s < sub_vp.len() {
            let mut e = s + 1;
            while e < sub_vp.len() && blocks[sub_vp[e].0] == blocks[sub_vp[e - 1].0] + 1 {
                e += 1;
            }
            sub_stack.push((s, e));
            s = e;
        }
        sub_stack.reverse();
        let mut budget_exhausted = false;
        while let Some((mut lo, hi)) = sub_stack.pop() {
            let before_skip = lo;
            skip_uncommitted(&sub_vp, &mut lo, hi, uncommitted, !in_view);
            if lo > before_skip {
                release_slice(&sub_vp, before_skip..lo, &mut claims);
            }
            if lo >= hi {
                continue;
            }
            let run_len = hi - lo;
            let has_budget = if !run_charged {
                let ok = vp_budget_take();
                if ok {
                    run_charged = true;
                }
                ok
            } else {
                vp_budget_has_room()
            };
            if !has_budget {
                for &(pos, _) in &sub_vp[lo..hi] {
                    let b = blocks[pos];
                    PROTECTED.clear(b);
                    g.aliased.remove(b);
                }
                release_slice(&sub_vp, lo..hi, &mut claims);
                while let Some((s_lo, s_hi)) = sub_stack.pop() {
                    for &(pos, _) in &sub_vp[s_lo..s_hi] {
                        let b = blocks[pos];
                        PROTECTED.clear(b);
                        g.aliased.remove(b);
                    }
                    release_slice(&sub_vp, s_lo..s_hi, &mut claims);
                }
                budget_exhausted = true;
                break;
            }
            if run_len == 1 {
                if protect_one(sub_vp[lo].0, &mut results) {
                    let block = blocks[sub_vp[lo].0];
                    let (start, end, ph) = query_uncommitted(block);
                    #[cfg(feature = "diagnostics")]
                    tally(9, 1);
                    if end > block {
                        mark_absent(block, ph);
                        *uncommitted = if block == uncommitted.1 && uncommitted.1 > uncommitted.0 && uncommitted.2 == ph
                        {
                            (uncommitted.0.min(start), end, ph)
                        } else {
                            (start, end, ph)
                        };
                    } else {
                        g.opened_with_alias(block, true);
                        g.aliased.remove(block);
                    }
                }
                release_slice(&sub_vp, lo..lo + 1, &mut claims);
                continue;
            }
            let from = blocks[sub_vp[lo].0];
            let mut old = 0;
            let started = std::time::Instant::now();
            // SAFETY: title view memory; only its protection changes.
            let done = unsafe {
                VirtualProtect(
                    (from * BLOCK) as *const _,
                    run_len * BLOCK,
                    PAGE_READONLY,
                    &mut old,
                ) != 0
            };
            let vp_ns = started.elapsed().as_nanos() as u64;
            record_vp_stat(vp_ns, true, done);
            #[cfg(feature = "diagnostics")]
            tally(8, vp_ns);
            if done && matches!(old, PAGE_READWRITE | PAGE_READONLY) {
                guard_class(from, run_len);
                #[cfg(feature = "diagnostics")]
                tally(5, run_len as u64);
                for &(pos, _) in &sub_vp[lo..hi] {
                    let block = blocks[pos];
                    #[cfg(test)]
                    in_flight(Step::AliasReadOnly);
                    g.protected.insert(block);
                    #[cfg(feature = "diagnostics")]
                    crate::faultbook::note(crate::faultbook::What::Alias, block, 0, 0);
                    results[pos] = (true, false);
                }
                release_slice(&sub_vp, lo..hi, &mut claims);
            } else if done {
                // SAFETY: restore unexpected protection before bisecting.
                unsafe {
                    VirtualProtect((from * BLOCK) as *const _, run_len * BLOCK, old, &mut old);
                }
                let mid = lo + run_len / 2;
                sub_stack.push((mid, hi));
                sub_stack.push((lo, mid));
            } else {
                let before_skip = lo;
                let skipped = skip_uncommitted(&sub_vp, &mut lo, hi, uncommitted, true);
                if skipped > 0 {
                    release_slice(&sub_vp, before_skip..lo, &mut claims);
                }
                if lo >= hi {
                    continue;
                }
                if skipped > 0 {
                    sub_stack.push((lo, hi));
                    continue;
                }
                debug_assert_eq!(blocks[sub_vp[hi - 1].0] - blocks[sub_vp[lo].0], (hi - lo) - 1);
                let from = blocks[sub_vp[lo].0];
                match query_guardable_run(from) {
                    GuardableRun::CommittedGuardable(end) if end > from && lo + (end - from) < hi => {
                        if end == from + 1 {
                            FAULT_VAD.set(from);
                            for idx in (lo..hi).rev() {
                                sub_stack.push((idx, idx + 1));
                            }
                        } else {
                            let split = lo + (end - from);
                            sub_stack.push((split, hi));
                            sub_stack.push((lo, split));
                        }
                    }
                    GuardableRun::CommittedOther(end) => {
                        let split = (lo + (end - from)).min(hi);
                        for &(pos, _) in &sub_vp[lo..split] {
                            let b = blocks[pos];
                            g.aliased.remove(b);
                            g.foreign.insert(b);
                            PROTECTED.clear(b);
                        }
                        release_slice(&sub_vp, lo..split, &mut claims);
                        if split < hi {
                            sub_stack.push((split, hi));
                        }
                    }
                    GuardableRun::MixedBlock => {
                        PROTECTED.clear(from);
                        release_slice(&sub_vp, lo..lo + 1, &mut claims);
                        if lo + 1 < hi {
                            sub_stack.push((lo + 1, hi));
                        }
                    }
                    _ => {
                        let mid = lo + (hi - lo) / 2;
                        sub_stack.push((mid, hi));
                        sub_stack.push((lo, mid));
                    }
                }
            }
            if !budget_exhausted
                && run_charged
                && let (Some(split), Some(top)) = (split_tail, stack.last_mut())
                && top.0 == split
            {
                top.3 = true;
            }
        }
        if budget_exhausted {
            break;
        }
    }
    results
}

/// The pages of `[start, end)` the runtime's table shows (`crate::soft`)
/// are never guarded (nothing is mapped there), so [`cover`] never makes
/// their other views read-only: the title's page pool, a view of the same
/// physical pages, which the title (or a read into it) writes. Here those
/// views are guarded on the table pages' behalf, noted aliased, so that a
/// write through one opens it ([`open_given`]) and stamps the table's page.
///
/// Returns the table pages (addresses) to take as written now: those a view
/// of which could not be guarded (so at each asking until it can be), and
/// those a view of which was not guarded until now. A view is open after a
/// write to it faulted, and stays open while it rests ([`Guards::rests`])
/// or the kernel writes it: what the title wrote there meanwhile faulted on
/// nothing, and only the first write stamped the table's page. As [`guard`]
/// tells a block it makes read-only as written, so is the table's page whose
/// view is made read-only again. Each with whether a view of it was open
/// until now, and whether all of its views are guarded now (not: one rests
/// open, the kernel writes it, or another holds its claim). With view
/// guarding off (`VICTORY_VIEW_GUARD=0`), nothing.
pub(crate) fn guard_soft_aliases(start: usize, end: usize) -> Vec<(usize, bool, bool)> {
    if !view_guard() || end <= start {
        return Vec::new();
    }
    if !soft_guard_quick() {
        return guard_soft_aliases_as_before(start, end);
    }
    // The buffers of this thread's last call (nothing here runs another).
    thread_local! {
        static BUFFERS: std::cell::RefCell<(Vec<(usize, usize, usize)>, Vec<usize>)> = const { std::cell::RefCell::new((Vec::new(), Vec::new())) };
    }
    BUFFERS.with(|buffers| match buffers.try_borrow_mut() {
        Ok(mut buffers) => {
            let (pages, others) = &mut *buffers;
            guard_soft_aliases_in(start, end, pages, others)
        }
        Err(_) => guard_soft_aliases_in(start, end, &mut Vec::new(), &mut Vec::new()),
    })
}

/// Whether [`guard_soft_aliases`] goes the quick way (`VICTORY_SOFT_GUARD_QUICK=0`:
/// as before; A/B-able by that name). The same answers and the same guards
/// set, with less work for each page:
/// - only the table's pages are looked up in the runtime's census, into
///   buffers kept by the thread (before: a vector for every page of the range
///   shown twice, the table's or not, and an ordered map looked up for each);
/// - a table page all of whose other views are read-only by our hand, noted
///   aliased already and claimed by nobody (or are the table's pages
///   themselves) takes no claims: [`protect_alias`] would change nothing of
///   them and say covered. Who opens such a view (a fault, a kernel write,
///   [`open_given`]) holds its claim or the lock alone, and clears its aliased
///   and read-only bits before the view can be written, telling the table's
///   pages first ([`crate::soft::view_opened`]); who guards one stamps the
///   table's pages before it lets go of the claim ([`stamp_soft_written`]).
///   Bits read set with no claim held are a look made before such an opening
///   and after such a guarding, as a claim taken first would be.
///
/// What it was (profile of play-20261128-012521, driving at 20-22 fps):
/// these askings were 46 s of the refreshes' 90 s of wall time on the seven
/// threads that refresh, and the refresh flushes the submitting thread waits
/// for 16.8 ms a frame (101.7 ms of the threads' time).
pub(crate) fn soft_guard_quick() -> bool {
    #[cfg(test)]
    if SOFT_QUICK_OFF_IN_TEST.get() {
        return false;
    }
    true
}

/// Since the last frame line: [`guard_soft_aliases`] calls the quick way,
/// the table's pages they looked at that are shown elsewhere too, and of
/// those the pages all of whose other views were guarded already.
static SOFT_ALIAS_LOOKS: Counts<4> = Counts::new();

/// Whether [`guard_soft_aliases`] looks first with no lock
/// (`VICTORY_SOFT_GUARD_FREE=0`: under the guards' lock and the census's, as
/// [`soft_guard_quick`] alone; A/B-able by that name). Each table page's
/// other address comes from what the census said of it last
/// (`crate::inplace::alias_of`, forgotten when a view of its physical page is
/// mapped or unmapped), and a page whose other view is read-only, noted
/// aliased and claimed by nobody is left out with no lock taken, if nobody
/// held the guards alone meanwhile ([`GUARDS_ALONE`]). The rest go the quick way,
/// under the lock. (The same look as [`soft_guard_quick`]'s, the same
/// answers: what opens a view clears its bits holding its claim or the lock
/// alone before it can be written, and tells the table's pages first.)
///
/// What it was (release profile of play-20261128-023003): the quick way's
/// askings were 35% of the refresh flushes' 41 ms a frame of the threads'
/// time, ~50,000 table pages a frame of which 98.7% were left out, a quarter
/// of that time waiting for the guards' or the census's lock shared.
pub(crate) fn soft_guard_free() -> bool {
    #[cfg(test)]
    if SOFT_FREE_OFF_IN_TEST.get() {
        return false;
    }
    true
}

/// Whether the table pages found guarded at every other view are remembered
/// as quiet ([`crate::soft::QUIET`]'s bits) and the next askings skip them a
/// word at a time (`VICTORY_SOFT_QUIET=0`: each looked at again, as
/// [`soft_guard_free`] alone; A/B-able by that name).
///
/// What it was (profile of play-20261128-124847, driving at 25 fps): looking
/// at the ~63,000 table pages a frame of which 99% had nothing to do, each
/// with five reads of memory far apart (the table's bit, the remembered
/// address, the other view's three bits), was 17 ms of the 64 ms a frame of
/// the refreshing threads' time (the submitting thread and six others wait
/// 10.5 ms a frame for the flushes of refreshes). A quiet page is a bit of a
/// word; what opens or changes a view clears it.
pub(crate) fn soft_quiet() -> bool {
    #[cfg(test)]
    if SOFT_QUIET_OFF_IN_TEST.get() {
        return false;
    }
    true
}

/// Since the last frame line: table pages skipped as quiet, pages noted
/// quiet, and (diagnostic, [`quiet_check`]) pages found skipped wrongly.
static SOFT_QUIET_COUNTS: Counts<3> = Counts::new();
/// [`quiet_check`]'s, for what is said of it.
static QUIET_WRONG: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Diagnostic (`VICTORY_SOFT_QUIET_CHECK=1`; off by default): every page an
/// asking skips as quiet is looked at as without [`soft_quiet`], and said if
/// it is not guarded (and not a moment later either: an opening beside it
/// is seen between its steps). The count stays 0 if the bits are right.
fn quiet_check() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_SOFT_QUIET_CHECK").is_some_and(|v| v == "1"))
}

/// The other view at `other` of a table page's physical page: read-only by
/// our hand, aliased, claimed by nobody, or a page of the table itself. (In
/// this order, the claim last: who guards a view stamps its table pages
/// before letting go of the claim, `stamp_soft_written`.)
fn guarded_for_table(other: usize) -> bool {
    let block = other / BLOCK;
    if crate::soft::any(block * BLOCK, (block + 1) * BLOCK) {
        return true;
    }
    let set = PROTECTED_BLOCKS.contains(block) && ALIASED_BLOCKS.contains(block);
    std::sync::atomic::fence(std::sync::atomic::Ordering::Acquire);
    set && !BUSY.any(block, block + 1)
}

/// [`quiet_check`] of the table pages `skipped` (a bit each) of word `word`.
fn check_quiet(word: usize, skipped: u64) {
    let guarded = |page: usize| crate::inplace::pages_of(page * BLOCK).into_iter().filter(|&at| at != page * BLOCK).all(guarded_for_table);
    for bit in BitsOf(skipped) {
        let page = word * 64 + bit;
        let mut quiet = true;
        for _ in 0..4 {
            if guarded(page) {
                quiet = false;
                break;
            }
            std::thread::sleep(std::time::Duration::from_micros(200));
            if crate::soft::quiet_word(word) >> bit & 1 == 0 || !crate::soft::any(page * BLOCK, page * BLOCK + 1) {
                quiet = false;
                break;
            }
        }
        if quiet {
            SOFT_QUIET_COUNTS.add(2, 1);
            let n = QUIET_WRONG.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            if n < 16 || n.is_power_of_two() {
                tracing::warn!(
                    page = format_args!("{:#x}", page * BLOCK),
                    views = ?crate::inplace::pages_of(page * BLOCK).into_iter().map(|at| format!("{at:#x}:{}", block_state(at))).collect::<Vec<_>>(),
                    "a table page was skipped as quiet though a view of its physical page is not guarded (VICTORY_SOFT_QUIET_CHECK=1)"
                );
            }
        }
    }
}

const QUIET_OVERFLOW_FALLBACK_MAX: usize = 256;

#[derive(Clone, Copy)]
enum CandidatePeer {
    One(usize),
    Two(usize, usize),
    Many,
}

#[derive(Clone, Copy)]
enum QuietFast {
    Alone(usize),
    One(usize, usize),
    Two(usize, usize, usize),
    Many {
        page: usize,
        views_gen: u64,
        soft_epoch: u64,
        non_soft: [usize; 16],
        non_soft_len: u8,
    },
}

fn flush_quiet_fast(items: &[(usize, QuietFast)]) {
    if items.is_empty() {
        return;
    }
    crate::soft::note_quiet_batch(items, |check| match *check {
        QuietFast::Alone(page) => {
            crate::inplace::alias_known(page) == Some(crate::inplace::Alias::Alone)
        }
        QuietFast::One(page, other) => {
            crate::inplace::alias_known(page) == Some(crate::inplace::Alias::One(other))
                && guarded_for_table(other)
        }
        QuietFast::Two(page, a, b) => {
            crate::inplace::alias_known(page) == Some(crate::inplace::Alias::Two(a, b))
                && guarded_for_table(a)
                && guarded_for_table(b)
        }
        QuietFast::Many {
            page,
            views_gen,
            soft_epoch,
            non_soft,
            non_soft_len,
        } => {
            crate::inplace::views_gen_unchanged(views_gen)
                && crate::soft::soft_clear_unchanged(soft_epoch)
                && non_soft[..usize::from(non_soft_len)]
                    .iter()
                    .copied()
                    .filter(|&p| p != page)
                    .all(guarded_for_table)
        }
    });
}

/// [`soft_guard_free`]'s look at the table pages of `[start, end)` (whole
/// blocks): those whose other views may need guarding (or telling) go into
/// `pages` and `others` as [`crate::inplace::shown_elsewhere_into`] gives
/// them, for the look under the lock; how many were left out.
/// Inner scan of `[start, end)` for unguarded soft-table pages; caller handles
/// the surrounding `GUARDS_ALONE` load + trailing `SeqCst` fence so multi-range
/// scans (`guard_soft_aliases_ranges`) do one fence instead of hundreds.
/// Accumulates quiet-bit candidates into `quiet_fast` across ranges for a single
/// batched `flush_quiet_fast` outside any `VIEWS` lock.
#[allow(clippy::too_many_arguments)]
fn table_pages_unguarded_in(
    start: usize,
    end: usize,
    free: bool,
    pages: &mut Vec<(usize, usize, usize)>,
    others: &mut Vec<usize>,
    candidates: &mut Vec<(usize, CandidatePeer)>,
    quiet_fast: &mut Vec<(usize, QuietFast)>,
    many_pages: &mut Vec<usize>,
    peer_pool: &mut Vec<usize>,
) -> (u64, u64, u64) {
    let guarded_already = guarded_for_table;
    let by_bits = soft_quiet();
    let (first, last) = (start / BLOCK, end.div_ceil(BLOCK));
    let (mut quiet, mut noted, mut skipped) = (0u64, 0u64, 0u64);
    candidates.clear();
    many_pages.clear();
    peer_pool.clear();
    for word in first / 64..last.div_ceil(64) {
        let table = crate::soft::table_word(word) & in_word(word * 64, first, last);
        if table == 0 {
            continue;
        }
        // (Set and cleared by who holds the page's lock, a moment each:
        // a page found set here was guarded at that moment. The bits
        // before anything else is read.)
        let skip = if by_bits { table & crate::soft::quiet_word(word) } else { 0 };
        if skip != 0 {
            quiet += u64::from(skip.count_ones());
            skipped += u64::from(skip.count_ones());
            if quiet_check() {
                check_quiet(word, skip);
            }
        }
        for bit in BitsOf(table & !skip) {
            let page = (word * 64 + bit) * BLOCK;
            match crate::inplace::alias_of(page) {
                crate::inplace::Alias::Alone => {
                    if by_bits {
                        quiet_fast.push((page / BLOCK, QuietFast::Alone(page)));
                    }
                }
                crate::inplace::Alias::One(other) => {
                    if free && guarded_already(other) {
                        quiet += 1;
                        if by_bits {
                            noted += 1;
                            quiet_fast.push((page / BLOCK, QuietFast::One(page, other)));
                        }
                    } else {
                        candidates.push((page, CandidatePeer::One(other)));
                    }
                }
                crate::inplace::Alias::Two(a, b) => {
                    if free && guarded_already(a) && guarded_already(b) {
                        quiet += 1;
                        if by_bits {
                            noted += 1;
                            quiet_fast.push((page / BLOCK, QuietFast::Two(page, a, b)));
                        }
                    } else {
                        candidates.push((page, CandidatePeer::Two(a, b)));
                    }
                }
                crate::inplace::Alias::Many => {
                    candidates.push((page, CandidatePeer::Many));
                }
            }
        }
    }
    // Phase 2: resolve `CandidatePeer::One` and `CandidatePeer::Two` without taking
    // `VIEWS.read()`, and process `CandidatePeer::Many` in 8-page chunks with
    // `VIEWS_GEN`-validated `(section, phys)` key caching so waiting `VIEWS.write()`
    // writers never stall behind long `Alias::Many` scans.
    for &(page, peer) in candidates.iter() {
        let at = others.len();
        match peer {
            CandidatePeer::One(other) => {
                others.push(other);
                pages.push((page, at, 1));
            }
            CandidatePeer::Two(a, b) => {
                others.push(a);
                others.push(b);
                pages.push((page, at, 2));
            }
            CandidatePeer::Many => {
                many_pages.push(page);
            }
        }
    }
    if !many_pages.is_empty() {
        #[derive(Clone, Copy)]
        struct ChunkKey {
            key: (usize, u64),
            scan: crate::inplace::KeyPeerScan,
            soft_epoch: u64,
            peers_cached: Option<(usize, usize)>,
        }
        let mut seen: [Option<ChunkKey>; 16] = [None; 16];
        let mut cached_gen = u64::MAX;
        for chunk in many_pages.chunks(8) {
            let mut cursor = crate::inplace::ViewsCursor::open();
            let cur_gen = cursor.views_gen();
            if cur_gen != cached_gen {
                peer_pool.clear();
                seen.fill(None);
                cached_gen = cur_gen;
            }
            for &page in chunk {
                let Some(key) = cursor.phys_key(page) else {
                    continue;
                };
                let slot_idx = ((key.0 >> 6).wrapping_mul(0x9e37_79b9)
                    ^ ((key.1 as usize) >> 16).wrapping_mul(0x517c_c1b7))
                    & 15;
                if !seen[slot_idx].as_ref().is_some_and(|e| e.key == key) {
                    let soft_epoch = crate::soft::soft_clear_epoch();
                    let scan = cursor.scan_key_peers_detailed(key, guarded_already);
                    seen[slot_idx] = Some(ChunkKey {
                        key,
                        scan,
                        soft_epoch,
                        peers_cached: None,
                    });
                }
                let (scan, soft_epoch, cached) = {
                    let entry = seen[slot_idx].as_ref().expect("populated cache slot");
                    (entry.scan, entry.soft_epoch, entry.peers_cached)
                };
                let all_others_guarded = scan.all_guarded || scan.only_unguarded == Some(page);
                if scan.peer_count == 0 || (scan.peer_count == 1 && scan.first_addr == page) {
                    continue;
                }
                if free && all_others_guarded {
                    if by_bits {
                        if !scan.non_soft_overflow {
                            noted += 1;
                            quiet_fast.push((
                                page / BLOCK,
                                QuietFast::Many {
                                    page,
                                    views_gen: cur_gen,
                                    soft_epoch,
                                    non_soft: scan.non_soft,
                                    non_soft_len: scan.non_soft_len,
                                },
                            ));
                        } else if scan.peer_count <= QUIET_OVERFLOW_FALLBACK_MAX {
                            noted += 1;
                            crate::soft::note_quiet(page / BLOCK, || {
                                cursor.all_other_peers_match(key, page, guarded_already)
                            });
                        }
                    }
                    quiet += 1;
                    continue;
                }
                let at = others.len();
                if !scan.non_soft_overflow && crate::soft::soft_clear_unchanged(soft_epoch) {
                    others.extend(
                        scan.non_soft[..usize::from(scan.non_soft_len)]
                            .iter()
                            .copied()
                            .filter(|&o| o != page),
                    );
                } else {
                    let (p_start, p_len) = match cached {
                        Some(c) => c,
                        None => {
                            let start = peer_pool.len();
                            cursor.peers_for_key(key, peer_pool);
                            let c = (start, peer_pool.len() - start);
                            if let Some(entry) = seen[slot_idx].as_mut() {
                                entry.peers_cached = Some(c);
                            }
                            c
                        }
                    };
                    let slice = &peer_pool[p_start..p_start + p_len];
                    others.extend(slice.iter().copied().filter(|&o| o != page));
                }
                if others.len() > at {
                    pages.push((page, at, others.len() - at));
                }
            }
        }
    }
    (quiet, noted, skipped)
}

fn table_pages_unguarded(start: usize, end: usize, pages: &mut Vec<(usize, usize, usize)>, others: &mut Vec<usize>) -> u64 {
    use std::sync::atomic::Ordering::SeqCst;
    let mut candidates = Vec::new();
    let mut quiet_fast = Vec::new();
    let mut many_pages = Vec::new();
    let mut peer_pool = Vec::new();
    for try_free in [true, false] {
        pages.clear();
        others.clear();
        quiet_fast.clear();
        let before = GUARDS_ALONE.load(SeqCst);
        let free = try_free && before.is_multiple_of(2);
        let (quiet, noted, skipped) = table_pages_unguarded_in(
            start,
            end,
            free,
            pages,
            others,
            &mut candidates,
            &mut quiet_fast,
            &mut many_pages,
            &mut peer_pool,
        );
        std::sync::atomic::fence(SeqCst);
        if !free || GUARDS_ALONE.load(SeqCst) == before {
            flush_quiet_fast(&quiet_fast);
            if noted != 0 {
                SOFT_QUIET_COUNTS.add(1, noted);
            }
            if skipped != 0 {
                SOFT_QUIET_COUNTS.add(0, skipped);
            }
            return quiet;
        }
        // Someone held the guards alone meanwhile: all of it under the lock.
    }
    0
}

/// [`guard_soft_aliases`] the quick way ([`soft_guard_quick`]).
fn guard_soft_aliases_in(start: usize, end: usize, pages: &mut Vec<(usize, usize, usize)>, others: &mut Vec<usize>) -> Vec<(usize, bool, bool)> {
    // (However many views show the page: a page the title maps at many
    // addresses at once is still one page its pool writes.)
    let mut quiet = 0u64;
    if soft_guard_free() {
        quiet = table_pages_unguarded(start / BLOCK * BLOCK, end, pages, others);
    } else {
        crate::inplace::shown_elsewhere_into(start / BLOCK * BLOCK, end, |page| crate::soft::any(page, page + BLOCK), pages, others);
    }
    SOFT_ALIAS_LOOKS.add(0, 1);
    SOFT_ALIAS_LOOKS.add(1, pages.len() as u64 + quiet);
    SOFT_ALIAS_LOOKS.add(3, quiet);
    if pages.is_empty() {
        SOFT_ALIAS_LOOKS.add(2, quiet);
        return Vec::new();
    }
    guard_soft_aliases_collected(pages, others, quiet)
}

/// Bulk version of [`guard_soft_aliases`] over many `(start, end)` ranges at
/// once (used by `soft::look_again` and `Batch::refresh_spans` pre-guarding):
/// gathers all unguarded soft-table pages across every range and issues ONE
/// coalesced [`protect_aliases_batch`] call so contiguous 64 KiB pool blocks
/// across the whole submission share a single `VirtualProtect` TLB shootdown.
pub(crate) fn guard_soft_aliases_ranges(ranges: &[(usize, usize)]) -> Vec<(usize, bool, bool)> {
    guard_soft_aliases_ranges_with(ranges, true)
}

#[derive(Default)]
struct SoftAliasGatherScratch {
    pages: Vec<(usize, usize, usize)>,
    others: Vec<usize>,
    tmp_pages: Vec<(usize, usize, usize)>,
    tmp_others: Vec<usize>,
    candidates: Vec<(usize, CandidatePeer)>,
    quiet_fast: Vec<(usize, QuietFast)>,
    many_pages: Vec<usize>,
    peer_pool: Vec<usize>,
}

impl SoftAliasGatherScratch {
    fn clear(&mut self) {
        self.pages.clear();
        self.others.clear();
        self.tmp_pages.clear();
        self.tmp_others.clear();
        self.candidates.clear();
        self.quiet_fast.clear();
        self.many_pages.clear();
        self.peer_pool.clear();
        if self.pages.capacity() > 65536 {
            self.pages.shrink_to(4096);
        }
        if self.others.capacity() > 65536 {
            self.others.shrink_to(4096);
        }
        if self.tmp_pages.capacity() > 65536 {
            self.tmp_pages.shrink_to(4096);
        }
        if self.tmp_others.capacity() > 65536 {
            self.tmp_others.shrink_to(4096);
        }
        if self.candidates.capacity() > 65536 {
            self.candidates.shrink_to(4096);
        }
        if self.quiet_fast.capacity() > 65536 {
            self.quiet_fast.shrink_to(4096);
        }
        if self.many_pages.capacity() > 65536 {
            self.many_pages.shrink_to(4096);
        }
        if self.peer_pool.capacity() > 65536 {
            self.peer_pool.shrink_to(4096);
        }
    }
}

#[derive(Default)]
struct SoftAliasCollectScratch {
    newly_covered: Vec<(usize, usize, usize)>,
    pending_pages: Vec<usize>,
    keyed: Vec<(usize, usize)>,
    multi_runs: Vec<(usize, usize)>,
    single_runs: Vec<(usize, usize)>,
    ordered_pages: Vec<usize>,
    runs: Vec<(usize, usize)>,
    newly_protected: Vec<usize>,
    chunk_to_protect: Vec<usize>,
    chunk_opened: Vec<(usize, bool, bool)>,
    deferred_open: Vec<(usize, bool, bool)>,
    multi_alias: Vec<usize>,
    quiet_covered: Vec<(usize, QuietFast)>,
}

impl SoftAliasCollectScratch {
    fn clear(&mut self) {
        self.newly_covered.clear();
        self.pending_pages.clear();
        self.keyed.clear();
        self.multi_runs.clear();
        self.single_runs.clear();
        self.ordered_pages.clear();
        self.runs.clear();
        self.newly_protected.clear();
        self.chunk_to_protect.clear();
        self.chunk_opened.clear();
        self.deferred_open.clear();
        self.multi_alias.clear();
        self.quiet_covered.clear();
        if self.newly_covered.capacity() > 65536 {
            self.newly_covered.shrink_to(4096);
        }
        if self.ordered_pages.capacity() > 65536 {
            self.ordered_pages.shrink_to(4096);
        }
        if self.newly_protected.capacity() > 65536 {
            self.newly_protected.shrink_to(4096);
        }
        if self.quiet_covered.capacity() > 65536 {
            self.quiet_covered.shrink_to(4096);
        }
    }
}

thread_local! {
    static SOFT_ALIAS_MERGED_SCRATCH: std::cell::RefCell<Vec<(usize, usize)>> =
        const { std::cell::RefCell::new(Vec::new()) };
    static SOFT_ALIAS_GATHER_SCRATCH: std::cell::RefCell<SoftAliasGatherScratch> =
        std::cell::RefCell::new(SoftAliasGatherScratch::default());
    static SOFT_ALIAS_COLLECT_SCRATCH: std::cell::RefCell<SoftAliasCollectScratch> =
        std::cell::RefCell::new(SoftAliasCollectScratch::default());
}

/// [`guard_soft_aliases_ranges`] with control over whether the initial
/// unguarded-page scan fans out onto `victory-wide-*` (`parallel = false` is
/// used when the worker pool is already running ready refreshes concurrently).
pub(crate) fn guard_soft_aliases_ranges_with(ranges: &[(usize, usize)], parallel: bool) -> Vec<(usize, bool, bool)> {
    if !view_guard() || ranges.is_empty() {
        return Vec::new();
    }
    if !soft_guard_quick() {
        let mut all = Vec::new();
        for &(start, end) in ranges {
            if start < end {
                all.extend(guard_soft_aliases_as_before(start, end));
            }
        }
        return all;
    }
    SOFT_ALIAS_MERGED_SCRATCH.with(|cell| {
        let mut borrowed = cell.try_borrow_mut().ok();
        let mut fallback = if borrowed.is_none() { Some(Vec::new()) } else { None };
        let merged = borrowed.as_deref_mut().unwrap_or_else(|| fallback.as_mut().expect("fallback present"));
        merged.clear();
        merged.extend(
            ranges
                .iter()
                .filter(|&&(s, e)| s < e)
                .map(|&(s, e)| (s / BLOCK * BLOCK, e.div_ceil(BLOCK) * BLOCK)),
        );
        if merged.is_empty() {
            return Vec::new();
        }
        merged.sort_unstable();
        let mut w = 0usize;
        for r in 1..merged.len() {
            if merged[r].0 <= merged[w].1 {
                merged[w].1 = merged[w].1.max(merged[r].1);
            } else {
                w += 1;
                merged[w] = merged[r];
            }
        }
        merged.truncate(w + 1);
        let out = guard_soft_aliases_merged_ranges_with(merged, parallel);
        merged.clear();
        if merged.capacity() > 65536 {
            merged.shrink_to(4096);
        }
        out
    })
}

/// Variant of [`guard_soft_aliases_ranges_with`] accepting pre-sorted,
/// non-overlapping block-aligned byte ranges to avoid duplicate sort/merge work.
pub(crate) fn guard_soft_aliases_merged_ranges_with(
    merged: &[(usize, usize)],
    parallel: bool,
) -> Vec<(usize, bool, bool)> {
    if !view_guard() || merged.is_empty() {
        return Vec::new();
    }
    if !soft_guard_quick() {
        let mut all = Vec::new();
        for &(start, end) in merged {
            if start < end {
                all.extend(guard_soft_aliases_as_before(start, end));
            }
        }
        return all;
    }
    if port_guard() && !vp_budget_has_room() {
        install();
        let by_bits = soft_quiet();
        let mut written: Vec<(usize, bool, bool)> = Vec::new();
        for &(s, e) in merged {
            let (first, last) = (s / BLOCK, e.div_ceil(BLOCK));
            for word in first / 64..last.div_ceil(64) {
                let table = crate::soft::table_word(word) & in_word(word * 64, first, last);
                if table == 0 {
                    continue;
                }
                let skip = if by_bits { table & crate::soft::quiet_word(word) } else { 0 };
                let todo = table & !skip;
                if todo == 0 {
                    continue;
                }
                for bit in BitsOf(todo) {
                    let page = (word * 64 + bit) * BLOCK;
                    if crate::inplace::alias_known(page) == Some(crate::inplace::Alias::Alone) {
                        continue;
                    }
                    written.push((page, false, false));
                }
            }
        }
        SOFT_ALIAS_LOOKS.add(0, 1);
        stamp_soft_written(&written);
        return written;
    }

    SOFT_ALIAS_GATHER_SCRATCH.with(|cell| {
        let mut borrowed = cell.try_borrow_mut().ok();
        let mut fallback = if borrowed.is_none() {
            Some(SoftAliasGatherScratch::default())
        } else {
            None
        };
        let gather = borrowed.as_deref_mut().unwrap_or_else(|| fallback.as_mut().expect("fallback present"));
        gather.clear();
        let mut quiet = 0u64;
        let free = soft_guard_free();
        if free {
            use std::sync::atomic::Ordering::SeqCst;
            for try_free in [true, false] {
                gather.pages.clear();
                gather.others.clear();
                gather.quiet_fast.clear();
                quiet = 0;
                let mut noted = 0u64;
                let mut skipped = 0u64;
                let before = GUARDS_ALONE.load(SeqCst);
                let run_free = try_free && before.is_multiple_of(2);
                let total_blocks: usize = merged.iter().map(|&(s, e)| (e - s) / BLOCK).sum();
                if parallel && (merged.len() >= 32 || total_blocks >= 1024) {
                    const SLICE_BYTES: usize = 4 << 20;
                    let mut pieces: Vec<(usize, usize)> = Vec::with_capacity(merged.len());
                    for &(mut s, e) in merged {
                        while e - s > SLICE_BYTES {
                            pieces.push((s, s + SLICE_BYTES));
                            s += SLICE_BYTES;
                        }
                        if s < e {
                            pieces.push((s, e));
                        }
                    }
                    let chunks = (crate::shadow::wide_threads_count() + 1).min(pieces.len()).max(1);
                    let pieces_arc = std::sync::Arc::new(pieces);
                    let out: std::sync::Arc<Vec<Mutex<Option<(Vec<(usize, usize, usize)>, Vec<usize>, u64, u64, u64)>>>> =
                        std::sync::Arc::new((0..chunks).map(|_| Mutex::new(None)).collect());
                    let out_w = out.clone();
                    let chunk_len = pieces_arc.len().div_ceil(chunks);
                    crate::shadow::wide_each(chunks, move |c| {
                        let lo = c * chunk_len;
                        let hi = (lo + chunk_len).min(pieces_arc.len());
                        if lo >= hi {
                            return;
                        }
                        let (mut lp, mut lo_vec) = (Vec::new(), Vec::new());
                        let (mut l_cand, mut l_qf, mut l_many, mut l_pool) =
                            (Vec::new(), Vec::new(), Vec::new(), Vec::new());
                        let (mut lq, mut ln, mut ls) = (0u64, 0u64, 0u64);
                        for &(start, end) in &pieces_arc[lo..hi] {
                            let (q, n, s) = table_pages_unguarded_in(
                                start,
                                end,
                                run_free,
                                &mut lp,
                                &mut lo_vec,
                                &mut l_cand,
                                &mut l_qf,
                                &mut l_many,
                                &mut l_pool,
                            );
                            lq += q;
                            ln += n;
                            ls += s;
                        }
                        flush_quiet_fast(&l_qf);
                        *out_w[c].lock().unwrap_or_else(|e| e.into_inner()) = Some((lp, lo_vec, lq, ln, ls));
                    });
                    for slot in out.iter() {
                        if let Some((lp, lo_vec, lq, ln, ls)) = slot.lock().unwrap_or_else(|e| e.into_inner()).take() {
                            quiet += lq;
                            noted += ln;
                            skipped += ls;
                            if !lp.is_empty() {
                                let base = gather.others.len();
                                gather.others.extend_from_slice(&lo_vec);
                                gather
                                    .pages
                                    .extend(lp.into_iter().map(|(page, first, count)| (page, base + first, count)));
                            }
                        }
                    }
                } else {
                    for &(start, end) in merged {
                        let (q, n, s) = table_pages_unguarded_in(
                            start,
                            end,
                            run_free,
                            &mut gather.pages,
                            &mut gather.others,
                            &mut gather.candidates,
                            &mut gather.quiet_fast,
                            &mut gather.many_pages,
                            &mut gather.peer_pool,
                        );
                        quiet += q;
                        noted += n;
                        skipped += s;
                    }
                }
                std::sync::atomic::fence(SeqCst);
                if !run_free || GUARDS_ALONE.load(SeqCst) == before {
                    flush_quiet_fast(&gather.quiet_fast);
                    if noted != 0 {
                        SOFT_QUIET_COUNTS.add(1, noted);
                    }
                    if skipped != 0 {
                        SOFT_QUIET_COUNTS.add(0, skipped);
                    }
                    break;
                }
            }
        } else {
            for &(start, end) in merged {
                crate::inplace::shown_elsewhere_into(
                    start,
                    end,
                    |page| crate::soft::any(page, page + BLOCK),
                    &mut gather.tmp_pages,
                    &mut gather.tmp_others,
                );
                if !gather.tmp_pages.is_empty() {
                    let base = gather.others.len();
                    gather.others.extend_from_slice(&gather.tmp_others);
                    gather
                        .pages
                        .extend(gather.tmp_pages.iter().map(|&(page, first, count)| (page, base + first, count)));
                }
            }
        }
        SOFT_ALIAS_LOOKS.add(0, 1);
        SOFT_ALIAS_LOOKS.add(1, gather.pages.len() as u64 + quiet);
        SOFT_ALIAS_LOOKS.add(3, quiet);
        let result = if gather.pages.is_empty() {
            SOFT_ALIAS_LOOKS.add(2, quiet);
            Vec::new()
        } else {
            guard_soft_aliases_collected(&gather.pages, &gather.others, quiet)
        };
        gather.clear();
        result
    })
}

fn guard_soft_aliases_collected(
    pages: &[(usize, usize, usize)],
    others: &[usize],
    mut quiet: u64,
) -> Vec<(usize, bool, bool)> {
    install();
    SOFT_ALIAS_COLLECT_SCRATCH.with(|cell| {
        let mut borrowed = cell.try_borrow_mut().ok();
        let mut fallback = if borrowed.is_none() {
            Some(SoftAliasCollectScratch::default())
        } else {
            None
        };
        let sc = borrowed.as_deref_mut().unwrap_or_else(|| fallback.as_mut().expect("fallback present"));
        sc.clear();
        let mut written = Vec::new();
        let by_bits = soft_quiet();
        let collect_pending =
            |g: &Guards,
             newly_covered: &mut Vec<(usize, usize, usize)>,
             pending_pages: &mut Vec<usize>,
             quiet: &mut u64| {
                pending_pages.clear();
                for (idx, &(page, first, count)) in pages.iter().enumerate() {
                    let page_others = &others[first..first + count];
                    // Every other view guarded for the table's pages already: nothing
                    // to change, nothing to tell (see [`soft_guard_quick`]).
                    let guarded_already = |other: usize| {
                        let block = other / BLOCK;
                        (g.protected.contains(block) && g.aliased.contains(block) && !BUSY.any(block, block + 1))
                            || crate::soft::any(block * BLOCK, (block + 1) * BLOCK)
                    };
                    if page_others.iter().all(|&other| guarded_already(other)) {
                        *quiet += 1;
                        if by_bits {
                            newly_covered.push((page, first, count));
                        }
                        continue;
                    }
                    pending_pages.push(idx);
                }
            };
        if port_guard() {
            let g = guards_timed_shared();
            collect_pending(&g, &mut sc.newly_covered, &mut sc.pending_pages, &mut quiet);
            if !sc.pending_pages.is_empty() && !vp_budget_has_room() {
                sc.deferred_open.clear();
                sc.deferred_open.reserve(sc.pending_pages.len());
                for &idx in &sc.pending_pages {
                    let (page, _, _) = pages[idx];
                    sc.deferred_open.push((page, false, false));
                }
                stamp_soft_written(&sc.deferred_open);
                written.extend_from_slice(&sc.deferred_open);
            } else if !sc.pending_pages.is_empty() {
                let primary_block = |idx: usize| -> usize {
                    let (_, first, count) = pages[idx];
                    let slice = &others[first..first + count];
                    slice
                        .iter()
                        .copied()
                        .find(|&other| !FAULT_VAD.has(other / BLOCK))
                        .or_else(|| slice.first().copied())
                        .map_or(0, |other| other / BLOCK)
                };
                sc.keyed.clear();
                sc.keyed.extend(sc.pending_pages.iter().map(|&idx| (primary_block(idx), idx)));
                sc.keyed.sort_unstable_by_key(|&(b, _)| b);
                sc.multi_runs.clear();
                sc.single_runs.clear();
                let mut run_i = 0usize;
                while run_i < sc.keyed.len() {
                    let mut run_j = run_i + 1;
                    while run_j < sc.keyed.len() && sc.keyed[run_j].0 <= sc.keyed[run_j - 1].0 + 1 {
                        run_j += 1;
                    }
                    if run_j - run_i >= 2 && sc.keyed[run_j - 1].0 > sc.keyed[run_i].0 {
                        sc.multi_runs.push((run_i, run_j));
                    } else {
                        sc.single_runs.push((run_i, run_j));
                    }
                    run_i = run_j;
                }
                sc.multi_runs.sort_unstable_by_key(|&(a, b)| std::cmp::Reverse(b - a));
                sc.ordered_pages.clear();
                sc.ordered_pages.reserve(sc.keyed.len());
                sc.runs.clear();
                sc.runs.reserve(sc.multi_runs.len() + sc.single_runs.len());
                for &(a, b) in sc.multi_runs.iter().chain(sc.single_runs.iter()) {
                    let mut s = a;
                    while s < b {
                        let e = (s + 1024).min(b);
                        let start = sc.ordered_pages.len();
                        sc.ordered_pages.extend(sc.keyed[s..e].iter().map(|&(_, idx)| idx));
                        sc.runs.push((start, sc.ordered_pages.len()));
                        s = e;
                    }
                }
                // Keep track of blocks newly transitioned RW -> RO earlier in this
                // call so subsequent chunks sharing the same physical alias block
                // still record `opened = true` and stamp their own soft pages.
                sc.newly_protected.clear();
                sc.deferred_open.clear();
                let mut uncommitted: (usize, usize, bool) = (0, 0, false);
                let mut run_pos = 0usize;
                while run_pos < sc.runs.len() {
                    let pos = sc.runs[run_pos].0;
                    if !vp_budget_has_room() {
                        sc.chunk_opened.clear();
                        for &idx in &sc.ordered_pages[pos..] {
                            let (page, first, count) = pages[idx];
                            let page_others = &others[first..first + count];
                            let (mut covered, mut opened) = (true, false);
                            for &other in page_others {
                                let block = other / BLOCK;
                                let is_guarded = (g.protected.contains(block)
                                    && g.aliased.contains(block)
                                    && !BUSY.any(block, block + 1))
                                    || crate::soft::any(block * BLOCK, (block + 1) * BLOCK);
                                let newly = !sc.newly_protected.is_empty()
                                    && sc.newly_protected.binary_search(&block).is_ok();
                                covered &= is_guarded;
                                opened |= is_guarded && newly;
                            }
                            if covered && by_bits {
                                sc.newly_covered.push((page, first, count));
                            }
                            if opened {
                                sc.chunk_opened.push((page, true, covered));
                            } else if !covered {
                                sc.deferred_open.push((page, false, false));
                            }
                        }
                        if !sc.chunk_opened.is_empty() {
                            stamp_soft_written(&sc.chunk_opened);
                            written.extend_from_slice(&sc.chunk_opened);
                        }
                        break;
                    }
                    let mut pages_in_chunk = sc.runs[run_pos].1 - sc.runs[run_pos].0;
                    let mut end_run = run_pos + 1;
                    while end_run < sc.runs.len() && end_run - run_pos < 128 {
                        let next_len = sc.runs[end_run].1 - sc.runs[end_run].0;
                        if pages_in_chunk + next_len > 1024 {
                            break;
                        }
                        pages_in_chunk += next_len;
                        end_run += 1;
                    }
                    let chunk = &sc.ordered_pages[pos..sc.runs[end_run - 1].1];
                    run_pos = end_run;
                    sc.chunk_to_protect.clear();
                    for &idx in chunk {
                        let (_, first, count) = pages[idx];
                        for &other in &others[first..first + count] {
                            sc.chunk_to_protect.push(other / BLOCK);
                        }
                    }
                    sc.chunk_to_protect.sort_unstable();
                    sc.chunk_to_protect.dedup();
                    let mut claims = Claims::none();
                    let results =
                        protect_aliases_batch_with_hint(&g, &sc.chunk_to_protect, Some(&mut claims), &mut uncommitted);
                    let prev_new_len = sc.newly_protected.len();
                    for (r_idx, &(now, guarded)) in results.iter().enumerate() {
                        if now && !guarded {
                            sc.newly_protected.push(sc.chunk_to_protect[r_idx]);
                        }
                    }
                    if sc.newly_protected.len() != prev_new_len {
                        sc.newly_protected.sort_unstable();
                        sc.newly_protected.dedup();
                    }
                    sc.chunk_opened.clear();
                    for &idx in chunk {
                        let (page, first, count) = pages[idx];
                        let page_others = &others[first..first + count];
                        let (mut covered, mut opened) = (true, false);
                        for &other in page_others {
                            let block = other / BLOCK;
                            let (now, guarded) = sc
                                .chunk_to_protect
                                .binary_search(&block)
                                .map_or((false, false), |p| results[p]);
                            let newly = !sc.newly_protected.is_empty()
                                && sc.newly_protected.binary_search(&block).is_ok();
                            covered &= now;
                            opened |= now && (!guarded || newly);
                        }
                        if covered && by_bits {
                            sc.newly_covered.push((page, first, count));
                        }
                        if opened {
                            sc.chunk_opened.push((page, true, covered));
                        } else if !covered {
                            sc.deferred_open.push((page, false, false));
                        }
                    }
                    if !sc.chunk_opened.is_empty() {
                        stamp_soft_written(&sc.chunk_opened);
                        written.extend_from_slice(&sc.chunk_opened);
                    }
                }
                if !sc.deferred_open.is_empty() {
                    stamp_soft_written(&sc.deferred_open);
                    written.extend_from_slice(&sc.deferred_open);
                }
            }
        } else {
            let g = guards_timed();
            collect_pending(&g, &mut sc.newly_covered, &mut sc.pending_pages, &mut quiet);
            if !sc.pending_pages.is_empty() {
                sc.chunk_to_protect.clear();
                for &idx in &sc.pending_pages {
                    let (_, first, count) = pages[idx];
                    for &other in &others[first..first + count] {
                        sc.chunk_to_protect.push(other / BLOCK);
                    }
                }
                sc.chunk_to_protect.sort_unstable();
                sc.chunk_to_protect.dedup();
                let results = protect_aliases_batch(&g, &sc.chunk_to_protect, None);
                for &idx in &sc.pending_pages {
                    let (page, first, count) = pages[idx];
                    let page_others = &others[first..first + count];
                    let (mut covered, mut opened) = (true, false);
                    for &other in page_others {
                        let block = other / BLOCK;
                        let (now, guarded) = sc
                            .chunk_to_protect
                            .binary_search(&block)
                            .map_or((false, false), |pos| results[pos]);
                        covered &= now;
                        opened |= now && !guarded;
                    }
                    if covered && by_bits {
                        sc.newly_covered.push((page, first, count));
                    }
                    if !covered || opened {
                        written.push((page, opened, covered));
                    }
                }
                stamp_soft_written(&written);
            }
        }
        if by_bits && !sc.newly_covered.is_empty() {
            let mut noted = 0u64;
            sc.quiet_covered.clear();
            sc.multi_alias.clear();
            for &(page, first, count) in &sc.newly_covered {
                let slice = &others[first..first + count];
                if count == 1
                    && crate::inplace::alias_known(page) == Some(crate::inplace::Alias::One(slice[0]))
                {
                    sc.quiet_covered.push((page / BLOCK, QuietFast::One(page, slice[0])));
                    noted += 1;
                } else if count == 2
                    && let Some(crate::inplace::Alias::Two(a, b)) = crate::inplace::alias_known(page)
                    && ((a == slice[0] && b == slice[1]) || (a == slice[1] && b == slice[0]))
                {
                    sc.quiet_covered.push((page / BLOCK, QuietFast::Two(page, a, b)));
                    noted += 1;
                } else {
                    sc.multi_alias.push(page);
                }
            }
            if !sc.multi_alias.is_empty() {
                // Keep lock order identical to `table_pages_unguarded`: open `ViewsCursor` (census read)
                // when scanning `Alias::Many`, then flush non-overflow `QuietFast::Many` outside `VIEWS.read()`.
                let mut seen: [Option<((usize, u64), crate::inplace::KeyPeerScan, u64)>; 16] = [None; 16];
                let mut cached_gen = u64::MAX;
                for chunk in sc.multi_alias.chunks(8) {
                    let mut cursor = crate::inplace::ViewsCursor::open();
                    let cur_gen = cursor.views_gen();
                    if cur_gen != cached_gen {
                        seen.fill(None);
                        cached_gen = cur_gen;
                    }
                    for &page in chunk {
                        let Some(key) = cursor.phys_key(page) else {
                            continue;
                        };
                        let slot_idx = ((key.0 >> 6).wrapping_mul(0x9e37_79b9)
                            ^ ((key.1 as usize) >> 16).wrapping_mul(0x517c_c1b7))
                            & 15;
                        let (scan, soft_epoch) =
                            if let Some((k, s, ep)) = seen[slot_idx]
                                && k == key
                            {
                                (s, ep)
                            } else {
                                let soft_epoch = crate::soft::soft_clear_epoch();
                                let scan = cursor.scan_key_peers_detailed(key, guarded_for_table);
                                seen[slot_idx] = Some((key, scan, soft_epoch));
                                (scan, soft_epoch)
                            };
                        if scan.peer_count == 0 || (scan.peer_count == 1 && scan.first_addr == page) {
                            continue;
                        }
                        if scan.all_guarded || scan.only_unguarded == Some(page) {
                            if !scan.non_soft_overflow {
                                sc.quiet_covered.push((
                                    page / BLOCK,
                                    QuietFast::Many {
                                        page,
                                        views_gen: cur_gen,
                                        soft_epoch,
                                        non_soft: scan.non_soft,
                                        non_soft_len: scan.non_soft_len,
                                    },
                                ));
                                noted += 1;
                            } else if scan.peer_count <= QUIET_OVERFLOW_FALLBACK_MAX {
                                crate::soft::note_quiet(page / BLOCK, || {
                                    cursor.all_other_peers_match(key, page, guarded_for_table)
                                });
                                noted += 1;
                            }
                        }
                    }
                }
            }
            flush_quiet_fast(&sc.quiet_covered);
            if noted != 0 {
                SOFT_QUIET_COUNTS.add(1, noted);
            }
        }
        SOFT_ALIAS_LOOKS.add(2, quiet);
        written.sort_unstable_by_key(|w| w.0);
        sc.clear();
        written
    })
}

/// The table's pages [`guard_soft_aliases`] answers (a view of theirs
/// opened until now, or one that cannot be guarded now) stamped, before the
/// guards' lock and the claims of their views are let go: from the moment a
/// view is read-only and noted so, another asking finds nothing to do for
/// its table page (with renderer port #6, once the claim is let go) and
/// answers from the stamps, so the stamp of what came through it while it
/// was open must be there by then. (Stamped after, by the caller, an asking
/// beside could miss a write made before it: the test
/// `no_write_through_the_pool_is_lost_between_askers`.) A leaf lock.
fn stamp_soft_written(written: &[(usize, bool, bool)]) {
    if written.is_empty() {
        return;
    }
    let pages: Vec<usize> = written.iter().map(|w| w.0 / BLOCK).collect();
    crate::soft::stamp_now(&pages);
}

/// [`guard_soft_aliases`] as it was before [`soft_guard_quick`].
fn guard_soft_aliases_as_before(start: usize, end: usize) -> Vec<(usize, bool, bool)> {
    // (However many views show the page: a page the title maps at many
    // addresses at once is still one page its pool writes.)
    let pairs: Vec<(usize, Vec<usize>)> = crate::inplace::shown_elsewhere_up_to(start / BLOCK * BLOCK, end, usize::MAX)
        .into_iter()
        .filter(|(page, _)| crate::soft::any(*page, page + BLOCK))
        .collect();
    if pairs.is_empty() {
        return Vec::new();
    }
    install();
    let mut written = Vec::new();
    let mut each = |g: &Guards, mut claims: Option<&mut Claims>| {
        for (page, others) in &pairs {
            let (mut covered, mut opened) = (true, false);
            for &other in others {
                // Read-only since before (or a page of the table itself,
                // which faults): nothing came through it unseen. (As found
                // under the block's claim.)
                let (now, guarded) = protect_alias_was(g, other / BLOCK, claims.as_deref_mut());
                covered &= now;
                opened |= now && !guarded;
            }
            if !covered || opened {
                written.push((*page, opened, covered));
            }
        }
    };
    if port_guard() {
        let g = guards_timed_shared();
        let mut claims = Claims::none();
        each(&g, Some(&mut claims));
        stamp_soft_written(&written);
    } else {
        let g = guards_timed();
        each(&g, None);
        stamp_soft_written(&written);
    }
    written
}

/// The runtime mapped `[at, at + len)`, a page its table showed, at a
/// fault (`crate::soft::title_memory_soft_mapped`): a view from now on.
/// What the guards noted while nothing was mapped there (absent, a known
/// hole, its bits) is forgotten, so that it is guarded and asked about as
/// any view.
#[cfg(test)]
pub(crate) fn soft_page_mapped(at: usize, len: usize) {
    soft_page_mapped_access(at, len, false);
}

fn apply_soft_page_mapped_port(g: &Guards, first: usize, last: usize, len: usize, write: bool) {
    guards_settled(g, first, last);
    let absent: Vec<usize> = g.absent.range(first..last).collect();
    for block in absent {
        g.absent.remove(block);
        g.remove_held(block);
    }
    for block in first..last {
        PUBLISHED.clear(block);
        if write && len > 0 {
            g.opened_with_alias(block, true);
        }
    }
}

pub(crate) fn soft_page_mapped_access(at: usize, len: usize, write: bool) {
    let (first, last) = (at / BLOCK, at.saturating_add(len).div_ceil(BLOCK));
    if len == BLOCK {
        FAULT_VAD.set(at / BLOCK);
    }
    if port_guard() {
        let g = guards_shared();
        apply_soft_page_mapped_port(&g, first, last, len, write);
        return;
    }
    let absent = {
        let g = guards_shared();
        guards_settled(&g, first, last);
        g.absent.range(first..last).next().is_some()
    };
    if absent {
        let g = guards();
        let absent: Vec<usize> = g.absent.range(first..last).collect();
        for block in absent {
            g.absent.remove(block);
            g.remove_held(block);
        }
    }
    for block in first..last {
        PUBLISHED.clear(block);
    }
    if write && len > 0 {
        let g = guards_shared();
        for block in first..last {
            g.opened_with_alias(block, true);
        }
    }
}

/// Diagnostics (`VICTORY_REFRESH_CHECK`): what the guards hold of the 64 KiB
/// block at `at`, in letters: P read-only by our hand (and p: its bit),
/// C clean, A absent, H a known hole, L aliased, R resting after a write,
/// K left alone (the kernel writes it or a mapping changes), B written
/// beside, U its bit says all of its writes are in the journal, W its 4 KiB
/// pages can be written now, T the runtime's table shows it.
pub(crate) fn block_state(at: usize) -> String {
    let block = at / BLOCK;
    let g = guards_shared();
    let mut s = String::new();
    for (on, letter) in [
        (g.protected.contains(block), 'P'),
        (PROTECTED.any(block, block + 1), 'p'),
        (g.clean.contains(block), 'C'),
        (g.absent.contains(block), 'A'),
        (g.held.contains(block), 'H'),
        (g.aliased.contains(block), 'L'),
        (g.rests(block, rest()), 'R'),
        (g.left_alone(block), 'K'),
        (BESIDE.any(block, block + 1), 'B'),
        (PUBLISHED.any(block, block + 1), 'U'),
        (writable(block * BLOCK), 'W'),
        (crate::soft::any(block * BLOCK, (block + 1) * BLOCK), 'T'),
    ] {
        if on {
            s.push(letter);
        }
    }
    if s.is_empty() {
        s.push('-');
    }
    s
}

/// Uncommitted VA span `[from, until)` cached across runs in [`protect_here_with_hint`].
#[derive(Default)]
struct UncommittedHint {
    from: usize,
    until: usize,
    is_placeholder: bool,
}

/// [`protect`] for one range, without the other views of its pages.
fn protect_here(g: &Guards, from: usize, to: usize) {
    let mut hint = UncommittedHint::default();
    protect_here_with_hint(g, from, to, &mut hint);
}

/// [`protect_here`] carrying an [`UncommittedHint`] across disjoint block runs.
fn protect_here_with_hint(g: &Guards, from: usize, to: usize, hint: &mut UncommittedHint) {
    use windows_sys::Win32::System::Memory::{PAGE_READONLY, PAGE_READWRITE, VirtualProtect};
    let set = |from: usize, to: usize| {
        let mut old = 0;
        let _vp_guard = VpActiveGuard::enter();
        let started = std::time::Instant::now();
        // SAFETY: title view memory; only its protection changes.
        let mut done = unsafe {
            VirtualProtect(
                (from * BLOCK) as *const _,
                (to - from) * BLOCK,
                PAGE_READONLY,
                &mut old,
            ) != 0
        };
        if done && !matches!(old, PAGE_READWRITE | PAGE_READONLY) {
            // What is there is not for us to guard (code, or memory the
            // title protects itself): as it was.
            // SAFETY: as above.
            unsafe { VirtualProtect((from * BLOCK) as *const _, (to - from) * BLOCK, old, &mut old) };
            done = false;
        }
        let vp_ns = started.elapsed().as_nanos() as u64;
        record_vp_stat(vp_ns, false, done);
        if done || to - from == 1 {
            guard_class(from, to - from);
            #[cfg(feature = "diagnostics")]
            tally(5, (to - from) as u64);
        }
        #[cfg(feature = "diagnostics")]
        tally(8, vp_ns);
        done
    };
    let note = |g: &Guards, from: usize, to: usize| {
        g.protected.insert_all(from..to);
        g.clean.insert_all(from..to);
    };
    let holes = known_holes();
    let run_range = |from: usize, to: usize, hint: &mut UncommittedHint| {
        let single_here;
        let multi_here;
        let sub_ranges: &[(usize, usize, bool)] = if to - from <= 1 {
            single_here = [(from, to, crate::inplace::is_block_shown(from))];
            &single_here
        } else {
            multi_here = crate::inplace::split_block_range_by_views_annotated(from, to);
            &multi_here
        };
        for &(mut sub_from, sub_to, in_view) in sub_ranges {
            skip_uncommitted_here(g, holes, &mut sub_from, sub_to, hint, !in_view);
            if sub_from >= sub_to {
                continue;
            }
            if !vp_budget_take() {
                for b in sub_from..sub_to {
                    PROTECTED.clear(b);
                }
                continue;
            }
            if set(sub_from, sub_to) {
                #[cfg(test)]
                in_flight(Step::ReadOnly);
                note(g, sub_from, sub_to);
            } else {
                protect_each(g, sub_from, sub_to, &set, &note, hint);
            }
        }
    };
    let run = |from: usize, to: usize, hint: &mut UncommittedHint| {
        if !crate::soft::any(from * BLOCK, to * BLOCK) {
            run_range(from, to, hint);
            return;
        }
        let mut sub_from = from;
        let mut block = from;
        while block < to {
            if crate::soft::any(block * BLOCK, (block + 1) * BLOCK) {
                if sub_from < block {
                    run_range(sub_from, block, hint);
                }
                #[cfg(test)]
                in_flight(Step::Absent);
                g.absent.insert(block);
                if holes {
                    g.insert_held(block);
                }
                PROTECTED.clear(block);
                // Re-check against concurrent SeqCst `SOFT.set(page, false)` on
                // a soft-page fault (`title_memory_soft_clear_bit` / `title_memory_soft_mapped`).
                if !crate::soft::any(block * BLOCK, (block + 1) * BLOCK) {
                    g.absent.remove(block);
                    if holes {
                        g.remove_held(block);
                    }
                    PROTECTED.set(block);
                    sub_from = block;
                } else {
                    sub_from = block + 1;
                }
            }
            block += 1;
        }
        if sub_from < to {
            run_range(sub_from, to, hint);
        }
    };
    // Ahead of the protection (`PROTECTED`).
    (from..to).for_each(|block| PROTECTED.set(block));
    #[cfg(test)]
    in_flight(Step::Noted);
    // What the kernel has begun to write or the runtime is remapping since the
    // caller looked is left open ([`left_alone_now`]: looked at with the bits set).
    let mut at = from;
    for (first, last) in left_alone_in(from, to) {
        if at < first {
            run(at, first, hint);
        }
        for block in first.max(at)..last {
            // (Unless it is read-only by now: guarded as another view's block
            // between the caller's look at it and its claim. It is not ours
            // to take the bit of; the write finds it, and opens the block.)
            if !g.protected.contains(block) {
                PROTECTED.clear(block);
            }
        }
        at = at.max(last);
    }
    if at < to {
        run(at, to, hint);
    }
}

/// Skips known uncommitted or placeholder blocks at `[lo, hi)`, querying Windows
/// across `hint.until` boundaries when `force_probe` is set or `lo`
/// reaches an adjacent region boundary (`lo == hint.until`).
fn skip_uncommitted_here(
    g: &Guards,
    holes: bool,
    lo: &mut usize,
    hi: usize,
    hint: &mut UncommittedHint,
    force_probe: bool,
) -> usize {
    skip_uncommitted_here_opt(g, holes, lo, hi, hint, force_probe, true, false)
}

#[allow(clippy::too_many_arguments)]
fn skip_uncommitted_here_opt(
    g: &Guards,
    holes: bool,
    lo: &mut usize,
    hi: usize,
    hint: &mut UncommittedHint,
    force_probe: bool,
    clear_protected: bool,
    vad_only: bool,
) -> usize {
    let mark_absent = |block: usize, ph: bool| {
        #[cfg(test)]
        in_flight(Step::Absent);
        g.absent.insert(block);
        if holes && ph {
            g.insert_held(block);
        }
        if clear_protected {
            PROTECTED.clear(block);
        }
    };
    let before = *lo;
    while *lo < hi {
        if *lo >= hint.from && *lo < hint.until {
            let skip_to = hi.min(hint.until);
            for block in *lo..skip_to {
                mark_absent(block, hint.is_placeholder);
            }
            *lo = skip_to;
            continue;
        }
        if !force_probe && !(*lo == hint.until && hint.until > hint.from) {
            break;
        }
        let (start, end, ph) = query_uncommitted_opt(*lo, vad_only);
        #[cfg(feature = "diagnostics")]
        tally(9, 1);
        if end <= *lo {
            *hint = UncommittedHint::default();
            break;
        }
        if *lo == hint.until && hint.until > hint.from && hint.is_placeholder == ph {
            hint.from = hint.from.min(start);
            hint.until = end;
        } else {
            *hint = UncommittedHint {
                from: start,
                until: end,
                is_placeholder: ph,
            };
        }
        let skip_to = hi.min(end);
        for block in *lo..skip_to {
            mark_absent(block, hint.is_placeholder);
        }
        *lo = skip_to;
    }
    *lo - before
}

fn log_vp_each_burst(from: usize, to: usize, fails: u32) {
    if fails >= 6 && crate::host::panel::log_hitches_on() {
        let (region_type, region_size) = query_region(from)
            .map_or((0, 0), |r| (r.region_type, r.region_size));
        tracing::warn!(
            frame = crate::frame::current(),
            from,
            to,
            fails,
            region_type,
            region_size,
            "VP_EACH_BURST"
        );
    }
}

/// [`protect_here`] by binary bisection when a contiguous run fails to be made
/// read-only as one; the blocks' bits are set.
fn protect_each(
    g: &Guards,
    from: usize,
    to: usize,
    set: &impl Fn(usize, usize) -> bool,
    note: &impl Fn(&Guards, usize, usize),
    hint: &mut UncommittedHint,
) {
    if from >= to {
        return;
    }
    let mut fails = 1u32;
    let holes = known_holes();
    let mut stack: Vec<(usize, usize)> = Vec::new();
    let mut start = from;
    skip_uncommitted_here(g, holes, &mut start, to, hint, true);
    if start >= to {
        return;
    }
    if start > from {
        // Skipped leading holes; the remaining suffix hasn't been attempted yet.
        stack.push((start, to));
    } else if to - from == 1 {
        // `protect_here` already tried `set(from, from + 1)` and `lo` is committed.
        PROTECTED.clear(from);
        g.opened(from);
        return;
    } else {
        // `protect_here` already tried `set(from, to)` and failed; query
        // protection/region boundaries once before falling back to bisection.
        match query_guardable_run(from) {
            GuardableRun::CommittedGuardable(end) if end > from && end < to => {
                stack.push((end, to));
                stack.push((from, end));
            }
            GuardableRun::CommittedOther(end) => {
                let skip_to = end.min(to);
                for b in from..skip_to {
                    PROTECTED.clear(b);
                    g.foreign.insert(b);
                }
                if skip_to < to {
                    stack.push((skip_to, to));
                }
            }
            GuardableRun::MixedBlock => {
                PROTECTED.clear(from);
                g.opened(from);
                if from + 1 < to {
                    stack.push((from + 1, to));
                }
            }
            _ => {
                let mid = from + (to - from) / 2;
                stack.push((mid, to));
                stack.push((from, mid));
            }
        }
    }
    while let Some((mut lo, hi)) = stack.pop() {
        skip_uncommitted_here(g, holes, &mut lo, hi, hint, false);
        if lo >= hi {
            continue;
        }
        if !vp_budget_take() {
            for b in lo..hi {
                PROTECTED.clear(b);
            }
            while let Some((s_lo, s_hi)) = stack.pop() {
                for b in s_lo..s_hi {
                    PROTECTED.clear(b);
                }
            }
            log_vp_each_burst(from, to, fails);
            return;
        }
        if set(lo, hi) {
            #[cfg(test)]
            in_flight(Step::ReadOnly);
            note(g, lo, hi);
            continue;
        }
        fails += 1;
        let skipped = skip_uncommitted_here(g, holes, &mut lo, hi, hint, true);
        if lo >= hi {
            continue;
        }
        if skipped > 0 {
            // Skipped one or more uncommitted blocks at `lo`; retry the remaining suffix as one run.
            stack.push((lo, hi));
            continue;
        }
        if hi - lo == 1 {
            // (After what was found is noted: [`guards_settled`].)
            PROTECTED.clear(lo);
            g.opened(lo);
        } else {
            match query_guardable_run(lo) {
                GuardableRun::CommittedGuardable(end) if end > lo && end < hi => {
                    stack.push((end, hi));
                    stack.push((lo, end));
                }
                GuardableRun::CommittedOther(end) => {
                    let skip_to = end.min(hi);
                    for b in lo..skip_to {
                        PROTECTED.clear(b);
                        g.foreign.insert(b);
                    }
                    if skip_to < hi {
                        stack.push((skip_to, hi));
                    }
                }
                GuardableRun::MixedBlock => {
                    PROTECTED.clear(lo);
                    g.opened(lo);
                    if lo + 1 < hi {
                        stack.push((lo + 1, hi));
                    }
                }
                _ => {
                    let mid = lo + (hi - lo) / 2;
                    stack.push((mid, hi));
                    stack.push((lo, mid));
                }
            }
        }
    }
    log_vp_each_burst(from, to, fails);
}

/// The `[start, end)` block range (with `end` exclusive) of whole uncommitted blocks
/// containing `block`, paired with whether the region is a Windows placeholder reservation.
///
/// Uses [`query_region`] (`NtQueryVirtualMemory(MemoryRegionInformationEx)`,
/// ~1 us VAD lookup) to answer placeholders, wholly-reserved private VADs, and
/// mapped views (`REGION_MAPPED_PAGEFILE`) without calling `VirtualQuery` (which
/// walks every 4 KiB PTE to the region's end and costs 1-2 ms per call in the
/// title's 24 GiB graphics pools).
fn query_uncommitted(block: usize) -> (usize, usize, bool) {
    query_uncommitted_opt(block, false)
}

fn query_uncommitted_opt(block: usize, vad_only: bool) -> (usize, usize, bool) {
    if let Some(region) = query_region(block) {
        let is_placeholder = region.region_type & REGION_PLACEHOLDER != 0;
        let start = (region.allocation_base / BLOCK).min(block);
        let end = region.allocation_base.saturating_add(region.region_size) / BLOCK;
        if is_placeholder {
            return (start, end.max(block), true);
        }
        if region.region_type & REGION_PRIVATE != 0 {
            if region.commit_size == 0 {
                return (start, end.max(block), false);
            }
            if region.commit_size >= region.region_size {
                return (block, block, false);
            }
        }
        if region.region_type & REGION_MAPPED_PAGEFILE != 0
            && (region.commit_size >= region.region_size || region.region_size > 16 * 1024 * 1024)
        {
            return (block, block, false);
        }
    }
    if vad_only {
        return (block, block, false);
    }
    let vq_end = uncommitted_end_vq(block);
    if vq_end > block
        && let Some(now) = query_region(block)
        && now.region_type & REGION_PLACEHOLDER != 0
    {
        let start = (now.allocation_base / BLOCK).min(block);
        let end = now.allocation_base.saturating_add(now.region_size) / BLOCK;
        return (start, end.max(block), true);
    }
    (block, vq_end, false)
}

/// The end (exclusive) of the whole uncommitted blocks starting at `block`.
fn uncommitted_end(block: usize) -> usize {
    query_uncommitted(block).1
}

#[derive(Debug, PartialEq, Eq)]
enum GuardableRun {
    /// Committed `PAGE_READWRITE | PAGE_READONLY` run covering whole blocks ending at `end` (`end > block`).
    CommittedGuardable(usize),
    /// Committed non-guardable protection (e.g., `PAGE_NOACCESS`, `PAGE_EXECUTE_READ`, `PAGE_GUARD`)
    /// covering whole blocks ending at `end` (`end > block`).
    CommittedOther(usize),
    /// Wholly uncommitted (`MEM_RESERVE | MEM_FREE`) run covering whole blocks ending at `end` (`end > block`).
    Uncommitted(usize),
    /// Sub-64 KiB protection or commit boundary inside `block` (never marked absent).
    MixedBlock,
    /// Query failed or state unrecognized.
    Unknown,
}

/// Queries the uniform committed/reserved run starting at `block` via `VirtualQuery`
/// so failed multi-block `VirtualProtect` calls split directly at protection or
/// allocation boundaries instead of bisecting every non-guardable block individually.
fn query_guardable_run(block: usize) -> GuardableRun {
    use windows_sys::Win32::System::Memory::{
        MEM_COMMIT, MEM_FREE, MEM_RESERVE, MEMORY_BASIC_INFORMATION, PAGE_READONLY, PAGE_READWRITE, VirtualQuery,
    };
    if let Some(region) = query_region(block)
        && region.region_type & REGION_MAPPED_PAGEFILE != 0
        && region.region_size > 16 * 1024 * 1024
    {
        return GuardableRun::Unknown;
    }
    // SAFETY: plain data filled in by the query.
    let mut info: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: a valid out pointer of the right size.
    let n = unsafe { VirtualQuery((block * BLOCK) as *const _, &mut info, size_of_val(&info)) };
    if n == 0 {
        return GuardableRun::Unknown;
    }
    let end = (info.BaseAddress as usize).saturating_add(info.RegionSize) / BLOCK;
    if matches!(info.State, MEM_RESERVE | MEM_FREE) {
        return if end > block {
            GuardableRun::Uncommitted(end)
        } else {
            GuardableRun::MixedBlock
        };
    }
    if info.State == MEM_COMMIT {
        if matches!(info.Protect, PAGE_READWRITE | PAGE_READONLY) {
            return if end > block {
                GuardableRun::CommittedGuardable(end)
            } else {
                GuardableRun::MixedBlock
            };
        }
        return if end > block {
            GuardableRun::CommittedOther(end)
        } else {
            GuardableRun::MixedBlock
        };
    }
    GuardableRun::Unknown
}

/// `VirtualQuery` fallback for [`query_uncommitted`] (partially committed
/// private VADs, mapped views, or `MEM_FREE` gaps).
fn uncommitted_end_vq(block: usize) -> usize {
    match query_guardable_run(block) {
        GuardableRun::Uncommitted(end) => end,
        _ => block,
    }
}

/// Gives write access back to the guarded blocks of `[start, end)` and
/// notes them written; how many there were. The same physical pages at
/// every other view of them are written by that too (the write that faulted,
/// or is ours, `crate::host::copy_mapped`, goes through one view): they are
/// clean no longer, whether they are opened as well ([`open_one_view`]) or
/// not.
fn open(g: &Guards, start: usize, end: usize) -> usize {
    open_given(g, start, end, None)
}

/// [`open`]; `given`: the blocks of the page's views, for a fault opening one
/// block with the lock shared, which holds their claims ([`open_faulted`]).
fn open_given(g: &Guards, start: usize, end: usize, given: Option<&[usize]>) -> usize {
    let (first, last) = (start / BLOCK, end.div_ceil(BLOCK));
    if first >= last {
        return 0;
    }
    let mut blocks: Vec<usize> = g.protected.range(first..last).collect();
    let here = blocks.len();
    let aliased: Vec<usize> = g.aliased.range(first..last).collect();
    if !aliased.is_empty() {
        let one = open_one_view();
        for block in aliased {
            g.aliased.remove(block);
            // A view the runtime's table's pages of this physical page are
            // guarded through (`crate::soft`, [`guard_soft_aliases`]) is
            // opened for writing: those pages are looked at again once it is
            // guarded again.
            match given {
                Some(given) => crate::soft::view_opened_blocks(given),
                None => crate::soft::view_opened(block * BLOCK, BLOCK),
            }
            let fetched;
            let others: &[usize] = match given {
                Some(given) => given,
                None => {
                    fetched = crate::inplace::pages_of(block * BLOCK)
                        .into_iter()
                        .map(|p| p / BLOCK)
                        .collect::<Vec<_>>();
                    &fetched
                }
            };
            for &other in others {
                if one {
                    // Before the first can be written.
                    g.clean.remove(other);
                    PUBLISHED.clear(other);
                    continue;
                }
                g.aliased.remove(other);
                if !(first..last).contains(&other) && g.protected.contains(other) {
                    blocks.push(other);
                }
            }
        }
        #[cfg(feature = "diagnostics")]
        ALIASES[1].fetch_add((blocks.len() - here) as u64, std::sync::atomic::Ordering::Relaxed);
    }
    unguard(g, &blocks);
    here
}

/// Gives write access back to `blocks`, guarded ones.
fn unguard(g: &Guards, blocks: &[usize]) {
    use windows_sys::Win32::System::Memory::{PAGE_READONLY, PAGE_READWRITE, VirtualProtect};
    #[cfg(feature = "diagnostics")]
    let started = std::time::Instant::now();
    let _vp = VpActiveGuard::enter();
    // All of them before the first can be written: a write through one is a
    // write of the others' bytes.
    for &block in blocks {
        g.protected.remove(block);
        g.clean.remove(block);
        PUBLISHED.clear(block);
        // (What opened it through `open_given` told the table's pages of the
        // view it took out of `aliased`.)
        if g.aliased.contains(block) {
            crate::soft::guard_opened(block);
        }
    }
    #[cfg(test)]
    in_flight(Step::Opening);
    let unguard_one = |block: usize| {
        let mut old = 0;
        // SAFETY: a block we made read-only.
        unsafe {
            if VirtualProtect((block * BLOCK) as *const _, BLOCK, PAGE_READWRITE, &mut old) != 0
                && !matches!(old, PAGE_READONLY | PAGE_READWRITE)
            {
                // Not what we left there: the address is other memory's
                // (code's, say), which keeps its protection.
                VirtualProtect((block * BLOCK) as *const _, BLOCK, old, &mut old);
            }
        }
        PROTECTED.clear(block);
    };
    if blocks.len() <= 1 {
        for &block in blocks {
            unguard_one(block);
        }
    } else {
        // Coalesce contiguous 64 KiB blocks into one VirtualProtect call per run
        // (with single-block fallback across view boundaries).
        let sorted_buf;
        let ordered: &[usize] = if blocks.windows(2).all(|w| w[0] < w[1]) {
            blocks
        } else {
            let mut v = blocks.to_vec();
            v.sort_unstable();
            v.dedup();
            sorted_buf = v;
            &sorted_buf
        };
        let mut i = 0;
        while i < ordered.len() {
            let mut j = i + 1;
            while j < ordered.len() && ordered[j] == ordered[j - 1] + 1 {
                j += 1;
            }
            let run_len = j - i;
            if run_len == 1 {
                unguard_one(ordered[i]);
            } else {
                let from = ordered[i];
                let mut old = 0;
                // SAFETY: blocks we made read-only.
                let done = unsafe {
                    VirtualProtect((from * BLOCK) as *const _, run_len * BLOCK, PAGE_READWRITE, &mut old) != 0
                };
                if done && matches!(old, PAGE_READONLY | PAGE_READWRITE) {
                    for block in from..from + run_len {
                        PROTECTED.clear(block);
                    }
                } else {
                    if done {
                        // SAFETY: restore unexpected protection before single-block fallback.
                        unsafe {
                            VirtualProtect((from * BLOCK) as *const _, run_len * BLOCK, old, &mut old);
                        }
                    }
                    for &block in &ordered[i..j] {
                        unguard_one(block);
                    }
                }
            }
            i = j;
        }
    }
    #[cfg(feature = "diagnostics")]
    if !blocks.is_empty() {
        tally(8, started.elapsed().as_nanos() as u64);
    }
}

/// Before our own write into title memory `[at, at + len)` through the
/// kernel (which does not fault into our handler): opens its guarded blocks.
/// The runtime calls it (as `kernel_will_write`) before the title's kernel
/// reads into its own memory.
pub fn writing(at: usize, len: usize) {
    crate::finals::written(at, len);
    crate::soft::bytes_changed(at, len);
    // The length is the title's (`fread`'s size times count, saturated).
    let end = at.saturating_add(len);
    let last = end.div_ceil(BLOCK);
    if !light() || PROTECTED.any(at / BLOCK, last) {
        let opened = if port_guard() {
            let g = guards_timed_shared();
            open_range_shared(&g, at, end)
        } else {
            let g = guards_timed();
            open(&g, at, end)
        };
        #[cfg(feature = "diagnostics")]
        {
            tally(6, opened as u64);
            crate::faultbook::note(crate::faultbook::What::Ours, at / BLOCK, last, opened as u64);
        }
        let _ = opened;
    }
    // A placed texture there changes with no descriptor written.
    crate::descriptor::host::remapped(at, len);
}

/// Completion notice for writes that landed into title memory `[at, at + len)`
/// via an external section view (DirectStorage page-pool writes) or after
/// releasing a `KernelWrite` span: updates `JOURNAL.notes`, `soft::bytes_changed`,
/// `finals`, `recomp_mem`, and descriptor remapping while keeping guarded blocks
/// `PAGE_READONLY` (mirroring [`landed_beside`], zero `VirtualProtect` syscalls).
pub fn pages_written_beside(at: usize, len: usize) {
    if len == 0 {
        return;
    }
    let end = at.saturating_add(len);
    crate::recomp_mem::invalidate_synced(at as u64, len as u64);
    let elsewhere = elsewhere(at, len);
    let first_kpage = at / KERNEL_PAGE;
    let last_kpage = end.div_ceil(KERNEL_PAGE);
    let mut blocks: Vec<(usize, u16)> = Vec::with_capacity((end.div_ceil(BLOCK)).saturating_sub(at / BLOCK));
    for page in first_kpage..last_kpage {
        let (block, part) = (page / PARTS, 1u16 << (page % PARTS));
        match blocks.last_mut() {
            Some((last, parts)) if *last == block => *parts |= part,
            _ => blocks.push((block, part)),
        }
    }
    if !blocks.is_empty() {
        let others = || elsewhere.iter().flat_map(|(_, peers)| peers.iter().map(|other| other / PAGE));
        if port_journal() {
            let j = journal();
            let mut held = j.notes.hold(shards_of_pages(blocks.iter().map(|b| b.0).chain(others())), true);
            let now = next_asking();
            for (block, parts) in blocks {
                held.note(block, parts, now);
            }
            for other in others() {
                held.note(other, WHOLE, now);
            }
            port7_count(P7_SHARED_NOTES, 1);
        } else {
            let mut j = journal_mut();
            let now = next_asking();
            for (block, parts) in blocks {
                j.notes.note(block, parts, now);
            }
            for other in others() {
                j.notes.note(other, WHOLE, now);
            }
        }
    }
    crate::soft::bytes_changed(at, len);
    note_beside_write(&[(at, len)], &elsewhere);
    crate::descriptor::host::remapped(at, len);
    for other in elsewhere.into_iter().flat_map(|(_, peers)| peers) {
        crate::finals::written(other, BLOCK);
        crate::recomp_mem::invalidate_synced(other as u64, BLOCK as u64);
        crate::descriptor::host::remapped(other, BLOCK);
    }
}

/// The kernel writes title memory `[at, at + len)` until what this returns
/// is dropped ([`kernel_writing`]).
pub struct KernelWrite(usize, usize);

/// The runtime is about to have the kernel write title memory
/// `[at, at + len)` (a file read): its guarded blocks are opened, as by
/// [`writing`], and no refresh guards them again before what this returns is
/// dropped, at the end of that call. One that did would make the kernel's
/// write fail (the kernel does not fault into our handler): a read cut
/// short, which the title takes for what the file holds.
pub fn kernel_writing(at: usize, len: usize) -> KernelWrite {
    let end = at.saturating_add(len);
    let (first, last) = (at / BLOCK, end.div_ceil(BLOCK));
    if len != 0 {
        // Record the range BEFORE looking for protected blocks: a refresh
        // that looks whether the kernel writes a block after this finds that
        // it does and leaves it open; one that looked before this had set the
        // block's bit of `PROTECTED` before that ([`kernel_left_alone`]), and
        // the opening below finds the bit, waits for the claim the refresh
        // holds until the block is read-only and noted so, and opens it. (The
        // refresh's first look, as it walks its range, is made with neither
        // bit nor claim, and is only to spare it the second.)
        KERNEL_WRITES.write().unwrap_or_else(|e| e.into_inner()).push((first, last));
        KERNEL_ACTIVE.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if our_writes_noted() {
            OUR_WRITES_ACTIVE.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
        #[cfg(test)]
        in_flight(Step::WriteNoted);
    }
    if port_guard() {
        let g = guards_timed_shared();
        if PROTECTED.any(first, last) {
            open_range_shared(&g, at, end);
        }
        if len != 0 {
            let absent: Vec<usize> = g.absent.range(first..last).collect();
            for block in absent {
                g.absent.remove(block);
                if g.remove_held(block) {
                    PUBLISHED.clear(block);
                }
            }
        }
    } else {
        let g = guards_timed();
        open(&g, at, end);
        if len != 0 {
            // Nothing known of them stands while they are left alone.
            let absent: Vec<usize> = g.absent.range(first..last).collect();
            for block in absent {
                g.absent.remove(block);
                if g.remove_held(block) {
                    PUBLISHED.clear(block);
                }
            }
        }
    }
    crate::descriptor::host::remapped(at, len);
    KernelWrite(first, if len == 0 { first } else { last })
}

impl Drop for KernelWrite {
    fn drop(&mut self) {
        if self.0 == self.1 {
            return;
        }
        note_our_write(self.0 * BLOCK, (self.1 - self.0) * BLOCK);
        let mut kernel = KERNEL_WRITES.write().unwrap_or_else(|e| e.into_inner());
        if let Some(i) = kernel.iter().position(|&r| r == (self.0, self.1)) {
            kernel.swap_remove(i);
            KERNEL_ACTIVE.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
        }
        if our_writes_noted() {
            OUR_WRITES_ACTIVE.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
        }
    }
}

/// What `VICTORY_PAGE_WRITES` asks to be done with a write the guards do
/// not see once its bytes are there ([`title_memory_written`]), as bits:
/// 1, the guarded blocks under it are opened and count as written (host
/// copies of buffers and textures read through tables take them again);
/// 2, the placed textures picked by index that lie under it are due again;
/// 4, both also for reads to plain addresses when they have finished.
/// Unset or `guards`: bit 1 alone. `0`: nothing, counted only (the default
/// until run 199). `1`: bits 1 and 2. `slots`: bit 2 alone. `all`:
/// everything.
/// (Bit 1 by default: in every run 10,000 to 50,000 guarded blocks of host
/// copies lay under such writes and kept the bytes from before; runs 197
/// and 198 opened them, 9,766 and 10,796 blocks, with nothing worse for
/// it. Bit 2 makes texture slots due and is the one that flooded the
/// queue in an earlier form: still asked for by name.)
pub(crate) fn page_writes() -> u8 {
    static MODE: std::sync::OnceLock<u8> = std::sync::OnceLock::new();
    *MODE.get_or_init(|| match std::env::var("VICTORY_PAGE_WRITES").as_deref().map(str::trim) {
        Ok("0") => 0,
        Ok("guards") => 1,
        Ok("1") => 3,
        Ok("slots") => 2,
        Ok("all") => 7,
        _ => 3,
    })
}

/// Since the start: writes into physical pages through the runtime's own
/// views that landed at addresses the title has mapped (one for each run
/// of addresses); their bytes; guarded blocks that lay under them (host
/// copies that would otherwise keep the bytes from before); reads to
/// plain addresses that finished.
pub(crate) static WRITTEN: [std::sync::atomic::AtomicU64; 4] = [const { std::sync::atomic::AtomicU64::new(0) }; 4];

/// The bytes of a write the guards do not see are there: title memory
/// `[at, at + len)`. `pages`: DirectStorage wrote them into physical pages
/// through a view of the runtime's own, and this is an address where the
/// title has those pages mapped (no title address faulted, nothing was
/// mapped or unmapped; the shortcut this file's header names). Otherwise a
/// read to a plain address has finished, of which [`writing`] was told
/// before it began.
///
/// Upstream's c75fdba does the same for its trackers (its `Writing` marks
/// the pages once more when dropped; page destinations are reported at
/// each address showing them). Here it is counted always and acted on as
/// [`page_writes`] says. Called without the runtime's page-table lock;
/// takes the guards' lock, then, alone, the lock of the ranges kept for
/// the texture pass.
pub fn title_memory_written(at: usize, len: usize, pages: bool) {
    use std::sync::atomic::Ordering::Relaxed;
    if len == 0 {
        return;
    }
    note_our_write(at, len);
    crate::recomp_mem::invalidate_synced(at as u64, len as u64);
    let mode = page_writes();
    let end = at.saturating_add(len);
    // The runtime's table's pages there and at other addresses of the same
    // physical pages (`crate::soft`).
    crate::soft::bytes_changed(at, len);
    if pages {
        WRITTEN[0].fetch_add(1, Relaxed);
        WRITTEN[1].fetch_add(len as u64, Relaxed);
    } else {
        WRITTEN[3].fetch_add(1, Relaxed);
        if mode & 4 == 0 {
            return;
        }
    }
    if port_guard() {
        let g = guards_shared();
        let guarded = g.protected.range(at / BLOCK..end.div_ceil(BLOCK)).count() as u64;
        if pages {
            WRITTEN[2].fetch_add(guarded, Relaxed);
        }
        if mode & 1 != 0 && guarded != 0 {
            open_range_shared(&g, at, end);
        }
    } else {
        let g = guards();
        let guarded = g.protected.range(at / BLOCK..end.div_ceil(BLOCK)).count() as u64;
        if pages {
            WRITTEN[2].fetch_add(guarded, Relaxed);
        }
        if mode & 1 != 0 && guarded != 0 {
            open(&g, at, end);
        }
    }
    // A placed texture there changed with no descriptor written.
    crate::descriptor::host::page_written(at, len);
}

/// The runtime mapped a view of the physical bytes `[offset, offset + len)`
/// of `section` (`crate::inplace::title_memory_view`): the view is
/// writable, so the same bytes guarded at another view must be checked
/// again - and are, the pages noted written, which also has the next check
/// guard the new view ([`cover`]).
pub(crate) fn views_mapped(at: usize, len: usize, section: usize, offset: u64) {
    let _ = views_mapped_checked(at, len, section, offset);
}

/// Like [`views_mapped`], returning `true` when `view_guard()` is off, `len == 0`,
/// or any physical page in `[offset, offset + len)` has `> MANY_VIEWS` peer views
/// so the caller must fall back to full `shown_with` + `view_opened`.
pub(crate) fn views_mapped_checked(at: usize, len: usize, section: usize, offset: u64) -> bool {
    if !view_guard() {
        return true;
    }
    let (ranges, exceeded) = if len == BLOCK && at.is_multiple_of(BLOCK) {
        crate::inplace::views_of_page_checked(at, section, offset)
    } else {
        crate::inplace::views_of_section_checked(section, offset, len)
    };
    let new_ranges = if len != 0 { &[(at, len)][..] } else { &[][..] };
    views_mapped_ranges(ranges, new_ranges);
    exceeded || len == 0
}

/// Combines [`soft_page_mapped_access`] and [`views_mapped_checked`] into a
/// single `guards_shared()` pass under [`port_guard`], eliminating a redundant
/// lock round-trip on every soft-table fault.
pub(crate) fn soft_page_mapped_and_views_checked(
    at: usize,
    len: usize,
    section: usize,
    offset: u64,
    write: bool,
) -> bool {
    let (first, last) = (at / BLOCK, at.saturating_add(len).div_ceil(BLOCK));
    if len == BLOCK {
        FAULT_VAD.set(first);
    }
    if !view_guard() {
        soft_page_mapped_access(at, len, write);
        return true;
    }
    let (ranges, exceeded) = if len == BLOCK && at.is_multiple_of(BLOCK) {
        crate::inplace::views_of_page_checked(at, section, offset)
    } else {
        crate::inplace::views_of_section_checked(section, offset, len)
    };
    let new_ranges = if len != 0 { &[(at, len)][..] } else { &[][..] };
    views_mapped_ranges_inner(ranges, new_ranges, Some((first, last, len, write)));
    exceeded || len == 0
}

/// Coalesced [`views_mapped`] operating on pre-collected `(at, bytes)` ranges
/// alongside newly mapped `new_ranges` (`(at, bytes)`) so peer views stay
/// read-only under [`open_one_view`] while any stale guard on `new_ranges`
/// (from prior VA reuse) is cleared before soft pages are notified.
pub(crate) fn views_mapped_ranges(ranges: Vec<(usize, usize)>, new_ranges: &[(usize, usize)]) {
    views_mapped_ranges_inner(ranges, new_ranges, None);
}

fn views_mapped_ranges_inner(
    ranges: Vec<(usize, usize)>,
    new_ranges: &[(usize, usize)],
    soft: Option<(usize, usize, usize, bool)>,
) {
    if !view_guard() {
        if let Some((first, last, len, write)) = soft {
            if port_guard() {
                let g = guards_shared();
                apply_soft_page_mapped_port(&g, first, last, len, write);
            } else {
                soft_page_mapped_access(first * BLOCK, len, write);
            }
        }
        return;
    }
    let mut new_blocks_spans: Vec<(usize, usize)> = new_ranges
        .iter()
        .filter(|&&(_, n)| n != 0)
        .map(|&(at, n)| (at / BLOCK, at.saturating_add(n).div_ceil(BLOCK)))
        .filter(|&(first, last)| first < last)
        .collect();
    if ranges.is_empty() && new_blocks_spans.is_empty() {
        if let Some((first, last, len, write)) = soft {
            if port_guard() {
                let g = guards_shared();
                apply_soft_page_mapped_port(&g, first, last, len, write);
            } else {
                soft_page_mapped_access(first * BLOCK, len, write);
            }
        }
        return;
    }
    new_blocks_spans.sort_unstable();
    if !new_blocks_spans.is_empty() {
        let mut w = 0usize;
        for r in 1..new_blocks_spans.len() {
            if new_blocks_spans[r].0 <= new_blocks_spans[w].1 {
                new_blocks_spans[w].1 = new_blocks_spans[w].1.max(new_blocks_spans[r].1);
            } else {
                w += 1;
                new_blocks_spans[w] = new_blocks_spans[r];
            }
        }
        new_blocks_spans.truncate(w + 1);
    }
    let is_new_block = |b: usize| -> bool {
        let idx = new_blocks_spans.partition_point(|&(s, _)| s <= b);
        idx > 0 && b < new_blocks_spans[idx - 1].1
    };
    let clear_new_stale = |g: &Guards| {
        for &(first, last) in &new_blocks_spans {
            let absent: Vec<usize> = g.absent.range(first..last).collect();
            for b in absent {
                g.absent.remove(b);
                if g.remove_held(b) {
                    PUBLISHED.clear(b);
                }
            }
            let foreign: Vec<usize> = g.foreign.range(first..last).collect();
            for b in foreign {
                g.foreign.remove(b);
            }
        }
    };
    // (A block is noted in `PROTECTED` ahead of the look at its page's views
    // that did not find this one yet.)
    let has_protected = ranges.iter().any(|&(at, n)| PROTECTED.any(at / BLOCK, (at + n).div_ceil(BLOCK)))
        || new_blocks_spans.iter().any(|&(first, last)| PROTECTED.any(first, last));
    if !has_protected {
        if port_guard() {
            if !new_blocks_spans.is_empty() || soft.is_some() {
                let g = guards_shared();
                if !new_blocks_spans.is_empty() {
                    clear_new_stale(&g);
                }
                if let Some((first, last, len, write)) = soft {
                    apply_soft_page_mapped_port(&g, first, last, len, write);
                }
            }
        } else {
            if !new_blocks_spans.is_empty() {
                let g = guards_shared();
                clear_new_stale(&g);
            }
            if let Some((first, _, len, write)) = soft {
                soft_page_mapped_access(first * BLOCK, len, write);
            }
        }
        crate::soft::view_opened_ranges(&ranges);
        return;
    }
    // All of them, once one is guarded: another may have been made clean
    // since that look, relying on those that are opened here. And all
    // together: none may be writable while another is clean (who asks about
    // that one by its bits takes no lock).
    if port_guard() {
        let g = guards_shared();
        // `PROTECTED` is set ahead of `cover`'s view lookup, so claiming every
        // `PROTECTED` block in `ranges` and `new_blocks_spans` in sorted order
        // waits out any in-flight guard and updates/opens them together without
        // taking `GUARDS` exclusively.
        let guarded = || {
            let mut blocks: Vec<usize> = ranges
                .iter()
                .flat_map(|&(at, n)| PROTECTED.set_in(at / BLOCK, (at + n).div_ceil(BLOCK)))
                .chain(new_blocks_spans.iter().flat_map(|&(first, last)| PROTECTED.set_in(first, last)))
                .collect();
            blocks.sort_unstable();
            blocks.dedup();
            blocks
        };
        let mut wanted = guarded();
        let _claims = loop {
            if wanted.is_empty() {
                clear_new_stale(&g);
                if let Some((first, last, len, write)) = soft {
                    apply_soft_page_mapped_port(&g, first, last, len, write);
                }
                crate::soft::view_opened_ranges(&ranges);
                return;
            }
            #[cfg(test)]
            in_flight(Step::ViewsFound);
            let claims = Claims::wait_for(&wanted);
            // Another view may have been guarded since the look, and made
            // clean relying on one of these before it was claimed: that one
            // is to be opened with them (they are not told as written, and it
            // would be taken for unwritten beside them, writable). A guard
            // that comes after this look does not get these claims, and its
            // block is not clean.
            let now = guarded();
            if now.iter().all(|block| wanted.binary_search(block).is_ok()) {
                break claims;
            }
            drop(claims);
            wanted = now;
        };
        clear_new_stale(&g);
        if let Some((first, last, len, write)) = soft {
            apply_soft_page_mapped_port(&g, first, last, len, write);
        }
        let blocks: Vec<usize> = wanted.into_iter().filter(|&b| g.protected.contains(b)).collect();
        if !blocks.is_empty() {
            if open_one_view() {
                let mut new_blocks = Vec::new();
                for &b in &blocks {
                    if is_new_block(b) {
                        new_blocks.push(b);
                    } else {
                        g.clean.remove(b);
                        PUBLISHED.clear(b);
                        g.aliased.insert(b);
                    }
                }
                if !new_blocks.is_empty() {
                    unguard(&g, &new_blocks);
                    for &b in &new_blocks {
                        g.aliased.remove(b);
                    }
                }
            } else {
                #[cfg(feature = "diagnostics")]
                ALIASES[2].fetch_add(blocks.len() as u64, std::sync::atomic::Ordering::Relaxed);
                unguard(&g, &blocks);
            }
        }
        // Any soft-table page sharing these physical pages now has a new writable
        // view and must enter `PENDING`/`WAITING` (`Seen::Opening`) after any
        // stale guard on `new_ranges` is cleared and while `_claims` are held.
        crate::soft::view_opened_ranges(&ranges);
        return;
    }
    if let Some((first, _, len, write)) = soft {
        soft_page_mapped_access(first * BLOCK, len, write);
    }
    let g = guards();
    clear_new_stale(&g);
    let mut blocks: Vec<usize> = ranges
        .iter()
        .flat_map(|&(at, n)| g.protected.range(at / BLOCK..(at + n).div_ceil(BLOCK)).collect::<Vec<_>>())
        .chain(new_blocks_spans.iter().flat_map(|&(first, last)| g.protected.range(first..last).collect::<Vec<_>>()))
        .collect();
    blocks.sort_unstable();
    blocks.dedup();
    if !blocks.is_empty() {
        #[cfg(feature = "diagnostics")]
        ALIASES[2].fetch_add(blocks.len() as u64, std::sync::atomic::Ordering::Relaxed);
        unguard(&g, &blocks);
    }
    crate::soft::view_opened_ranges(&ranges);
}

/// Marks already-`PROTECTED` peer views in `ranges` as `aliased` for unmapped
/// soft-table registrations (`mapped: false`, no writable OS view at the new
/// address yet) without calling `unguard` / `VirtualProtect(PAGE_READWRITE)`.
/// Whenever a soft page later faults into a writable OS view, `map_now()` calls
/// `title_memory_soft_mapped` -> `views_mapped`.
pub(crate) fn views_soft_aliased_ranges(ranges: Vec<(usize, usize)>) {
    if !view_guard() || ranges.is_empty() {
        return;
    }
    if !ranges.iter().any(|&(at, n)| PROTECTED.any(at / BLOCK, (at + n).div_ceil(BLOCK))) {
        return;
    }
    if port_guard() {
        mark_peers_aliased(&guards_shared(), &ranges, true);
    } else {
        mark_peers_aliased(&guards(), &ranges, false);
    }
}

/// Marks surviving `g.protected` peer blocks in `ranges` as `aliased` after
/// unmapped soft views register their section pages, claiming blocks first when
/// holding [`GUARDS`] shared (`claim = true`).
fn mark_peers_aliased(g: &Guards, ranges: &[(usize, usize)], claim: bool) {
    let mut peers: Vec<usize> = ranges
        .iter()
        .filter(|&&(at, n)| PROTECTED.any(at / BLOCK, (at + n).div_ceil(BLOCK)))
        .flat_map(|&(at, n)| PROTECTED.set_in(at / BLOCK, (at + n).div_ceil(BLOCK)))
        .filter(|&b| !g.aliased.contains(b))
        .collect();
    if peers.is_empty() {
        return;
    }
    let _claims = claim.then(|| {
        peers.sort_unstable();
        peers.dedup();
        Claims::wait_for(&peers)
    });
    for block in peers {
        if g.protected.contains(block) {
            g.aliased.insert(block);
        }
    }
}

/// The runtime is about to unmap a view of which it maps a part again at
/// once ([`title_memory_unmapping`] of all of it comes next): the title's
/// threads may write through that part before we are told of it
/// ([`views_mapped`]). What is guarded of its pages at other views is opened,
/// and not guarded again before the change is done ([`Remapping`]).
pub fn title_memory_splitting(at: usize, len: usize) {
    forget_watch_reservations(at, len);
    let others: Vec<usize> = elsewhere(at, len).into_iter().flat_map(|(_, others)| others).collect();
    if others.is_empty() {
        return;
    }
    // Note changing ranges FIRST (SeqCst) so no concurrent shared guard starts
    // protecting them while we open.
    for &other in &others {
        note_changing_range(other / BLOCK, other / BLOCK + 1);
    }
    if port_guard() {
        let g = guards_shared();
        for &other in &others {
            g.clean.remove(other / BLOCK);
            PUBLISHED.clear(other / BLOCK);
        }
        open_range_shared(&g, at, at.saturating_add(len));
        for other in others {
            open_range_shared(&g, other, other + BLOCK);
        }
        return;
    }
    let g = guards();
    // (The view itself too: the part that stays is read-only until then. And
    // all of them told as written before the first is writable.)
    for &other in &others {
        g.clean.remove(other / BLOCK);
        PUBLISHED.clear(other / BLOCK);
    }
    open(&g, at, at.saturating_add(len));
    for other in others {
        open(&g, other, other + BLOCK);
    }
}

/// Reads of title memory in place under way, and changes of its mapping, by
/// the bytes they touch ([`Spans`]).
///
/// The runtime does not change a mapping in one step. To unmap one page of
/// a view it unmaps the whole view and maps what stays again
/// (`xmem.rs` `unmap`), and a view it maps is a reservation until the next
/// call commits it (`map`, then `commit`). For that moment pages the title
/// never gave up are "reserved, never committed", and a thread reading
/// them in place takes an access violation: run 71 in `Layout::detile`,
/// run 74 in the hash before it, both under `Staging::refresh_now`, which
/// had asked whether the texture was all mapped and been told yes. Asking
/// cannot help; not changing the mapping while such a read is under way
/// does, and holding only the bytes touched keeps unrelated reads and
/// changes going.
///
/// With one lock over all of title memory each texture refresh waited for
/// every change of mapping anywhere, and each change for the refresh under
/// way. While the world streams in the title changes mappings 650-1,100
/// times a frame, many a page at a time (`XMemMapPhysicalPagesScatter`
/// maps each page on its own). With the one lock the refreshes waited 203
/// ms of an 801 ms frame for title memory to hold still; holding only the
/// bytes touched, 0 ms of a 486 ms frame (medians, a pair of runs).
///
/// A whole-address-space read or change is the one range `(0, usize::MAX)`
/// ([`title_memory_reading`], [`title_memory_remapping`]): kept for tests
/// and for a caller that truly holds all of title memory; the runtime's
/// paths narrow what they touch ([`title_memory_remapping_of`]).
///
/// A read registers its one range; a change of mapping the ranges of the
/// bytes it changes (a page-mapping copy may change many pages at once). A
/// read waits while a change's bytes meet its own; a change waits while a
/// read's bytes meet its own, or a change already under way does. A change
/// that is only waiting still keeps reads out of its bytes, so that one read
/// after another cannot keep it waiting.
///
/// The cost is by the readers and changes there are at once, not by the
/// bytes: a read is 24 bytes (its number and two ends) and a change 40 and
/// 16 a range. They leave on drop; the two vectors keep the room they grew
/// to, so this is the most there ever were, a few hundred bytes in game.
/// Waiting is on [`SPANS`] and [`SPANS_LEFT`], a mutex and a condition
/// variable taken for a few pushes and comparisons, not for the read or the
/// change, so reads of bytes that do not meet still go on in parallel.
struct Spans {
    /// To tell them apart.
    next: u64,
    /// Reads under way: number, start and end.
    reads: Vec<(u64, usize, usize)>,
    /// Changes: number, the ranges they change, and whether under way (else
    /// waiting for the reads over those bytes to end; no read begins over
    /// them meanwhile).
    changes: Vec<Change>,
    /// Threads waiting on [`SPANS_LEFT`].
    waiting: usize,
}

/// A change of mapping in [`Spans`]: its number, the ranges of title memory
/// whose mapping it changes, and whether it is under way.
struct Change {
    id: u64,
    ranges: Vec<(usize, usize)>,
    under_way: bool,
}

impl Change {
    /// Whether the change touches a byte of `[at, end)`.
    fn meets(&self, at: usize, end: usize) -> bool {
        if at >= end || self.ranges.is_empty() {
            return false;
        }
        let idx = self.ranges.partition_point(|&(_, stop)| stop <= at);
        self.ranges.get(idx).is_some_and(|&(start, _)| start < end)
    }
}

fn intersects_sorted(a: &[(usize, usize)], b: &[(usize, usize)]) -> bool {
    let (mut i, mut j) = (0usize, 0usize);
    while i < a.len() && j < b.len() {
        let (a0, a1) = a[i];
        let (b0, b1) = b[j];
        if meet(a0, a1, b0, b1) {
            return true;
        }
        if a1 <= b1 {
            i += 1;
        } else {
            j += 1;
        }
    }
    false
}

static SPANS: Mutex<Spans> = Mutex::new(Spans { next: 0, reads: Vec::new(), changes: Vec::new(), waiting: 0 });

/// Told when a read or a change ends while a thread waits.
static SPANS_LEFT: Condvar = Condvar::new();

fn spans() -> std::sync::MutexGuard<'static, Spans> {
    SPANS.lock().unwrap_or_else(|e| e.into_inner())
}

/// Waits until a read or a change ends.
fn spans_wait(mut s: std::sync::MutexGuard<'static, Spans>) -> std::sync::MutexGuard<'static, Spans> {
    s.waiting += 1;
    let mut s = SPANS_LEFT.wait(s).unwrap_or_else(|e| e.into_inner());
    s.waiting -= 1;
    s
}

/// Whether `[a, b)` and `[c, d)` share a byte.
fn meet(a: usize, b: usize, c: usize, d: usize) -> bool {
    a < d && c < b
}

/// The ranges of `ranges` that are not empty, sorted and with those that
/// meet or touch joined, so that a change holds each stretch once.
fn merged(ranges: &[(usize, usize)]) -> Vec<(usize, usize)> {
    let mut sorted: Vec<(usize, usize)> = ranges.iter().copied().filter(|&(start, stop)| start < stop).collect();
    sorted.sort_unstable();
    let mut out: Vec<(usize, usize)> = Vec::with_capacity(sorted.len());
    for (start, stop) in sorted {
        match out.last_mut() {
            Some(last) if start <= last.1 => last.1 = last.1.max(stop),
            _ => out.push((start, stop)),
        }
    }
    out
}

/// A read of `[at, end)` under way in [`SPANS`]: waits for no change of
/// mapping to touch those bytes, then notes the read.
fn begin_read(at: usize, end: usize) -> Span {
    let mut s = spans();
    while s.changes.iter().any(|c| c.meets(at, end)) {
        s = spans_wait(s);
    }
    s.next += 1;
    let id = s.next;
    s.reads.push((id, at, end));
    Span(id, false)
}

/// [`begin_read`] if no change of mapping touches `[at, end)` now: `None`
/// while one does (or waits to).
fn begin_read_now(at: usize, end: usize) -> Option<Span> {
    let mut s = spans();
    if s.changes.iter().any(|c| c.meets(at, end)) {
        return None;
    }
    s.next += 1;
    let id = s.next;
    s.reads.push((id, at, end));
    Some(Span(id, false))
}

/// A change of the mapping of `ranges` under way in [`SPANS`]: waits for no
/// read to be under way over those bytes, and for no change already under
/// way to touch them, then notes the change.
fn begin_change(ranges: &[(usize, usize)]) -> Span {
    let ranges = merged(ranges);
    let mut s = spans();
    s.next += 1;
    let id = s.next;
    let target = Change { id, ranges, under_way: false };
    s.changes.push(target);
    loop {
        let busy = {
            let cur = s.changes.iter().find(|c| c.id == id);
            cur.is_some_and(|me| {
                s.reads.iter().any(|r| me.meets(r.1, r.2))
                    || s.changes
                        .iter()
                        .any(|c| c.id != id && c.under_way && intersects_sorted(&c.ranges, &me.ranges))
            })
        };
        if !busy {
            break;
        }
        s = spans_wait(s);
    }
    if let Some(c) = s.changes.iter_mut().find(|c| c.id == id) {
        c.under_way = true;
    }
    Span(id, true)
}

/// A read's or a change's place in [`SPANS`] (its number, and whether a
/// change), given up when dropped.
struct Span(u64, bool);

impl Drop for Span {
    fn drop(&mut self) {
        let mut s = spans();
        if self.1 {
            s.changes.retain(|c| c.id != self.0);
        } else if let Some(i) = s.reads.iter().position(|r| r.0 == self.0) {
            s.reads.swap_remove(i);
        }
        if s.waiting > 0 {
            SPANS_LEFT.notify_all();
        }
    }
}

/// What the runtime holds while it changes what title memory shows
/// ([`title_memory_remapping`]).
pub struct Remapping {
    /// Its place in [`SPANS`] while the change is under way.
    #[allow(dead_code)]
    span: Span,
    /// Which change this is: its blocks in [`CHANGING_RANGES`], and what
    /// [`came_back`] waits for ([`ACTIVE_REMAPS`]).
    change: u64,
    /// A change is held on the thread that unmaps beside it ([`CHANGING`])
    /// and ends there: one that moved threads would leave the note of where
    /// its blocks are behind. (Not the `Send` [`Span`] it is otherwise made
    /// of.)
    _thread: std::marker::PhantomData<std::rc::Rc<()>>,
}

thread_local! {
    /// The change of mapping ([`Remapping`]) this thread holds, and whether
    /// [`note_changing_range`] noted blocks for it.
    static CHANGING: std::cell::Cell<Option<(u64, bool)>> = const { std::cell::Cell::new(None) };
}

/// Batched [`note_changing_range`] converting byte `(at, len)` runs into merged
/// block ranges under a single `CHANGING_RANGES` write lock.
pub fn title_memory_note_changing(ranges: &[(usize, usize)]) {
    if ranges.is_empty() {
        return;
    }
    let mut block_runs: Vec<(usize, usize)> = ranges
        .iter()
        .filter(|&&(_, len)| len > 0)
        .map(|&(at, len)| (at / BLOCK, at.saturating_add(len).div_ceil(BLOCK)))
        .collect();
    if block_runs.is_empty() {
        return;
    }
    block_runs.sort_unstable();
    let mut w = 0usize;
    for i in 0..block_runs.len() {
        let (s, e) = block_runs[i];
        if w > 0 && s <= block_runs[w - 1].1 {
            block_runs[w - 1].1 = block_runs[w - 1].1.max(e);
        } else {
            block_runs[w] = (s, e);
            w += 1;
        }
    }
    block_runs.truncate(w);
    note_changing_ranges_batch(&block_runs);
}

fn note_changing_ranges_batch(block_runs: &[(usize, usize)]) {
    if block_runs.is_empty() {
        return;
    }
    let Some((change, _)) = CHANGING.with(|changing| changing.get()) else {
        return;
    };
    CHANGING.with(|changing| changing.set(Some((change, true))));
    add_changing_ranges_batch(change, block_runs);
}

/// Blocks `[first, last)` of the change this thread holds are being
/// unmapped: a guard that finds one waits for the change
/// ([`left_alone_now`]). Nothing outside a change ([`Remapping`]) has any.
fn note_changing_range(first: usize, last: usize) {
    let Some((change, _)) = CHANGING.with(|changing| changing.get()) else {
        return;
    };
    CHANGING.with(|changing| changing.set(Some((change, true))));
    add_changing_range(change, first, last);
}

impl Drop for Remapping {
    fn drop(&mut self) {
        // The change is done: what is there now may be guarded, and only this
        // change's blocks are its own to give up ([`remove_changing_ranges`]).
        let noted = CHANGING.with(|changing| match changing.get() {
            Some((change, noted)) if change == self.change => {
                changing.set(None);
                noted
            }
            // (A guard moved off its thread: give its blocks up too.)
            _ => true,
        });
        if noted {
            remove_changing_ranges(self.change);
        }
        // Last, so that one that sees no change under way sees the end of
        // every change that was: the number of changes moves on and only then
        // the count falls ([`change_done`]).
        CHANGES.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        ACTIVE_REMAPS.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
    }
}

/// Changes of what title memory shows under way now. More than one may be, of
/// ranges that do not meet (a page copier's threads): what matters to
/// [`came_back`] is that this is not 0, not its parity.
static ACTIVE_REMAPS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// How often the runtime began or ended a change of what title memory shows:
/// [`changes`], for [`again_after_change`]. `u64` with `fetch_add`, so a
/// value comes again only after 2^64 changes (no fault is that old).
static CHANGES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Changes of the mapping of title memory under way now: a page away with
/// this above 0 may be away only for the moment of one.
pub(crate) fn active_remaps() -> usize {
    ACTIVE_REMAPS.load(std::sync::atomic::Ordering::SeqCst)
}

/// Whether a change of the mapping of title memory is under way now
/// ([`active_remaps`]).
pub(crate) fn remapping_now() -> bool {
    active_remaps() != 0
}

/// For [`again_after_change`]: to be asked before what may fail.
pub(crate) fn changes() -> u64 {
    CHANGES.load(std::sync::atomic::Ordering::SeqCst)
}

/// `f` failed to read or write title memory, at some time since [`changes`]
/// said `since`. If the runtime changed a mapping in that time, the pages
/// may have been away for that moment only ([`active_remaps`]): again, when
/// the change is done. Whether `f` did it.
pub(crate) fn again_after_change(since: u64, mut f: impl FnMut() -> bool) -> bool {
    let mut since = since;
    for _ in 0..4 {
        let now = change_done();
        if now == since {
            return false;
        }
        since = now;
        if f() {
            return true;
        }
    }
    false
}

/// Returns when the changes of a mapping that are under way, if any, are
/// over (or have been going on for 2 ms): pages they took away for their
/// moment are back. Others may have begun.
pub(crate) fn change_over() {
    if !remapping_now() {
        return;
    }
    let started = std::time::Instant::now();
    while remapping_now() && started.elapsed().as_millis() < 2 {
        for _ in 0..50 {
            std::hint::spin_loop();
        }
    }
}

/// [`changes`], when no change is under way (or one has been for a second).
///
/// The number is looked at again after the count, so that a change that began
/// between the two is not missed: its count comes before its number, and the
/// number comes before its count falls ([`Remapping`]).
fn change_done() -> u64 {
    let mut tries = 0;
    let mut started = None;
    loop {
        let now = changes();
        // The number looked at again after the count, so that a change that
        // began between the two is not missed: its count comes before its
        // number, and the number comes before its count falls ([`Remapping`]).
        if !remapping_now() && changes() == now {
            return now;
        }
        tries += 1;
        if tries < 100 {
            std::hint::spin_loop();
            continue;
        }
        if started.get_or_insert_with(std::time::Instant::now).elapsed().as_secs() >= 1 {
            return changes();
        }
        // SAFETY: gives the processor to another thread.
        unsafe { windows_sys::Win32::System::Threading::Sleep(u32::from(tries > 200)) };
    }
}

/// Faults of title threads that met a change of mapping and went on after
/// it ([`came_back`]).
static MET: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// A title thread's access to `at` (`write`: a write) faulted. Whether it
/// can be made now: if a change of mapping is under way, after it.
///
/// The console changes one page's mapping and no other's. Here the rest of
/// a view is unmapped and mapped again ([`Spans`]), and a title thread that
/// uses a page of it just then, which the title never gave up, faulted
/// ("reserved, never committed", or read-only for the moment between our
/// forgetting a guarded block and its unmapping). It waits here instead.
/// Memory that is not there with no change under way is not waited for.
///
/// Several changes of disjoint ranges may be under way at once ([`Remapping`],
/// a page copier's threads): the count says one is ([`active_remaps`]), and
/// [`change_done`] waits for them all before the access is tried again.
/// (Their parity said even for two, and a title thread was not recovered from
/// a fault of a page one of them had away.)
fn came_back(at: usize, write: bool) -> bool {
    let there = || {
        if !write {
            return readable_view(at);
        }
        // (A refresh may have guarded the page that came back.)
        open_faulted(at).0 != 0 || writable(at)
    };
    let before = changes();
    if there() || again_after_change(before, there) {
        MET.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        return true;
    }
    false
}

/// Whether `at` is in a committed page of a view that can be read.
fn readable_view(at: usize) -> bool {
    use windows_sys::Win32::System::Memory::{
        MEM_COMMIT, MEM_MAPPED, MEMORY_BASIC_INFORMATION, PAGE_READONLY, PAGE_READWRITE, VirtualQuery,
    };
    // SAFETY: plain data filled in by the query.
    let mut info: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: a valid out pointer of the right size.
    let n = unsafe { VirtualQuery(at as *const _, &mut info, size_of_val(&info)) };
    n != 0
        && info.State == MEM_COMMIT
        && info.Type == MEM_MAPPED
        && matches!(info.Protect, PAGE_READONLY | PAGE_READWRITE)
}

/// Title memory that could not be written with what was to go there (what a
/// shader wrote, a title's copy): counted, and said at the 1st, 2nd, 4th, 8th
/// and so on. A page the title unmapped loses nothing by it; a page that is
/// there does.
pub(crate) fn lost(what: &'static str, at: usize, len: usize) {
    static LOST: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = LOST.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
    if n.is_power_of_two() {
        let there = writable(at);
        tracing::warn!(n, what, at = format_args!("{at:#x}"), len, there, "title memory not written");
    }
}


/// The runtime is about to map, unmap or move physical pages of title
/// memory: until what it returns is dropped, no read of title memory in
/// place is under way and none begins ([`title_memory_reading`]). Taken
/// around the whole change, the unmapping and the mapping again.
///
/// Holds all of title memory: for tests and a caller that truly touches all
/// of it. A change whose bytes are known takes
/// [`title_memory_remapping_of`] or [`title_memory_remapping_of_ranges`].
pub fn title_memory_remapping() -> Remapping {
    remapping(&[(0, usize::MAX)])
}

/// [`title_memory_remapping`] of a change of the mapping of `[at, at + len)`
/// only: reads of other bytes go on, and it waits only for reads of these.
/// `len` 0 changes nothing.
///
/// `at..at + len` must be all the bytes whose mapping the change touches:
/// `unmap` takes a view away whole and maps again the parts of it outside
/// the range, so a caller gives the views reaching out of it too
/// (`victory_hle`'s xmem `reach`).
pub fn title_memory_remapping_of(at: usize, len: usize) -> Remapping {
    remapping(&[(at, at.saturating_add(len))])
}

/// [`title_memory_remapping`] of a change of the mapping of many ranges at
/// once: one view of the runtime's table may map or unmap pages far apart
/// (a copy of a batch), and all of them change before any read of any may
/// begin.
pub fn title_memory_remapping_of_ranges(ranges: &[(usize, usize)]) -> Remapping {
    remapping(ranges)
}

/// [`title_memory_remapping`], holding `ranges` by the bytes they touch.
fn remapping(ranges: &[(usize, usize)]) -> Remapping {
    // For the title's own threads ([`came_back`]).
    install();
    let met = MET.load(std::sync::atomic::Ordering::Relaxed);
    if met != 0 {
        static SAID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        if met >= 2 * SAID.load(std::sync::atomic::Ordering::Relaxed) {
            SAID.store(met, std::sync::atomic::Ordering::Relaxed);
            tracing::info!(met, "accesses of title threads that waited for a change of mapping");
        }
    }
    // Acquire the per-range change span first so a blocked remapper never
    // publishes ACTIVE_REMAPS while waiting for an active reader on the same
    // range (which would deadlock if that reader hits change_done).
    let span = begin_change(ranges);
    // The count comes first and the number after it, and at the end the number
    // first and the count after it: [`change_done`] relies on that.
    ACTIVE_REMAPS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let change = CHANGES.fetch_add(1, std::sync::atomic::Ordering::SeqCst).wrapping_add(1);
    CHANGING.set(Some((change, false)));
    Remapping { span, change, _thread: std::marker::PhantomData }
}

/// What a read of title memory in place holds ([`title_memory_reading`]).
pub struct Reading(#[allow(dead_code)] Span);

/// For reading title memory in place: until what it returns is dropped,
/// the runtime changes no mapping, so memory found mapped stays mapped.
/// (Found so by `crate::texture::committed`, or by the record of the views:
/// what the title has unmapped and a thread of ours is still to unmap, the
/// system alone says is there, `crate::soft::title_memory_leaving`.)
/// Not to be taken twice by one thread, nor held across anything that
/// maps title memory.
pub fn title_memory_reading() -> Reading {
    reading(0, usize::MAX)
}

/// [`title_memory_reading`] for `[at, at + len)` only: reads of other bytes
/// go on, and the runtime changes no mapping of these
/// ([`title_memory_remapping_of`]). A caller gives the bytes it reads and no
/// others.
pub fn title_memory_reading_of(at: usize, len: usize) -> Reading {
    reading(at, at.saturating_add(len))
}

/// [`title_memory_reading`], holding `[at, end)` by the bytes it touches.
fn reading(at: usize, end: usize) -> Reading {
    Reading(begin_read(at, end))
}

/// [`title_memory_reading`] if it can be had at once: `None` while the
/// runtime changes a mapping (or waits to), for a caller that has another
/// way to read and would rather not wait. (Whole-space: for tests only; the
/// runtime's callers give the bytes they read.)
#[cfg(test)]
pub fn title_memory_reading_now() -> Option<Reading> {
    reading_now(0, usize::MAX)
}

/// [`title_memory_reading_of`] if it can be had at once: `None` while the
/// runtime changes a mapping of those bytes (or waits to).
pub fn title_memory_reading_now_of(at: usize, len: usize) -> Option<Reading> {
    reading_now(at, at.saturating_add(len))
}

/// [`title_memory_reading_now`], holding `[at, end)` by the bytes it
/// touches.
fn reading_now(at: usize, end: usize) -> Option<Reading> {
    begin_read_now(at, end).map(Reading)
}

/// The runtime mapped title memory `[at, at + len)`: what it shows is new,
/// so it is no longer guarded (nor known unmapped), and read-write.
///
/// The view is there before we are told of it, and a copy's refresh on
/// another thread may have guarded its blocks in between (it finds blocks
/// it knew absent committed, and holds [`GUARDS`], which we wait for).
/// Forgetting such a block and leaving it read-only would make the title's
/// next write to it an access violation nobody takes (`on_write` finds it
/// neither guarded nor writable) and a kernel read into it fail, so the
/// write access is given back.
pub fn title_memory_remapped(at: usize, len: usize) {
    FAULT_VAD.clear_range(at / BLOCK, at.saturating_add(len).div_ceil(BLOCK));
    forget_watch_reservations(at, len);
    forget_refused_watch(at, len);
    note_our_write(at, len);
    crate::recomp_mem::invalidate_synced(at as u64, len as u64);
    crate::texback::remapped(at, len);
    if port_guard() {
        let g = title_memory_changed_shared(at, len);
        open_range_shared(&g, at, at.saturating_add(len));
        return;
    }
    open(&title_memory_changed(at, len), at, at.saturating_add(len));
}

/// The runtime is about to unmap title memory `[at, at + len)`: it is
/// nothing of ours any more. Its protection goes with it. Until the change
/// is done ([`Remapping`]) no refresh guards what is there: one that did
/// before the unmapping would leave the address guarded, clean and known by
/// its bits ([`PUBLISHED`]) with no view behind it.
pub fn title_memory_unmapping(at: usize, len: usize) {
    forget_watch_reservations(at, len);
    forget_refused_watch(at, len);
    note_our_write(at, len);
    crate::recomp_mem::invalidate_synced(at as u64, len as u64);
    crate::texback::remapped(at, len);
    // (Host ray-tracing structures there go, `VICTORY_HW_RT=1` only.)
    #[cfg(windows)]
    crate::hwrt::title_memory_freed(at, len);
    #[cfg(windows)]
    crate::resource::note_title_memory_unmapped(at, len);
    let (first, last) = (at / BLOCK, at.saturating_add(len).div_ceil(BLOCK));
    forget_views(first, last);
    if len != 0 {
        note_changing_range(first, last);
    }
    if port_guard() {
        let g = title_memory_changed_shared(at, len);
        let mut blocks: Vec<usize> = PROTECTED.set_in(first, last).collect();
        blocks.extend(g.protected.range(first..last));
        blocks.sort_unstable();
        blocks.dedup();
        if !blocks.is_empty() {
            let _claims = Claims::wait_for(&blocks);
            for block in blocks {
                g.protected.remove(block);
                g.clean.remove(block);
                PUBLISHED.clear(block);
                PROTECTED.clear(block);
            }
        }
        return;
    }
    let g = title_memory_changed(at, len);
    let blocks: Vec<usize> = g.protected.range(first..last).collect();
    for block in blocks {
        g.protected.remove(block);
        g.clean.remove(block);
        PUBLISHED.clear(block);
        PROTECTED.clear(block);
    }
}

/// Updates `g.absent`/`g.held`/`PUBLISHED` across `[first, last)` after a
/// soft-table remap batch: under `known_holes()`, unmapped non-soft
/// placeholder blocks (`!in_views && !soft::any`) are preserved/marked as
/// absent holes so `protect_here` does not hammer them with failing
/// `VirtualProtect` calls, while newly mapped or soft-backed blocks clear `absent`.
fn update_soft_remapped_holes(
    g: &Guards,
    first: usize,
    last: usize,
    track_holes: bool,
    in_views: &impl Fn(usize) -> bool,
) -> bool {
    if first >= last {
        return false;
    }
    if track_holes {
        if !g.absent.any(first, last)
            && !g.held.any(first, last)
            && crate::soft::all(first * BLOCK, last * BLOCK)
        {
            return false;
        }
        let has_soft = crate::soft::any_soft();
        let has_leaves = crate::soft::leaving_any();
        let mut any_changed = false;
        for word in first / 64..last.div_ceil(64) {
            let word_base = word * 64;
            let word_mask = in_word(word_base, first, last);
            if word_mask == 0 {
                continue;
            }
            let soft_word = if has_soft { crate::soft::table_word(word) } else { 0 };
            let leaving_word = if has_leaves { crate::soft::leaving_word(word) } else { 0 };
            let mut set_mask = 0u64;
            let mut clear_mask = 0u64;
            for bit in BitsOf(word_mask) {
                let block = word_base + bit;
                let b = 1u64 << bit;
                if !in_views(block) && (soft_word & b) == 0 && (leaving_word & b) == 0 {
                    set_mask |= b;
                } else {
                    clear_mask |= b;
                }
            }
            if set_mask != 0 {
                any_changed |= g.absent.set_word_mask_release(word, set_mask);
                any_changed |= g.held.set_word_mask_release(word, set_mask);
                any_changed |= KNOWN_HOLES.set_word_mask_release(word, set_mask);
                any_changed |= PUBLISHED.set_word_mask_release(word, set_mask);
            }
            if clear_mask != 0 {
                any_changed |= g.absent.clear_word_mask_release(word, clear_mask);
                let held_cleared = g.held.clear_word_mask_prev_release(word, clear_mask);
                if held_cleared != 0 {
                    any_changed = true;
                    KNOWN_HOLES.clear_word_mask_release(word, held_cleared);
                    PUBLISHED.clear_word_mask_release(word, held_cleared);
                }
            }
        }
        any_changed
    } else {
        if !g.absent.any(first, last) {
            return false;
        }
        let mut any_changed = false;
        for word in first / 64..last.div_ceil(64) {
            let mask = in_word(word * 64, first, last);
            let absent_cleared = g.absent.clear_word_mask_prev_release(word, mask);
            if absent_cleared != 0 {
                any_changed = true;
                let held_cleared = g.held.clear_word_mask_prev_release(word, absent_cleared);
                if held_cleared != 0 {
                    KNOWN_HOLES.clear_word_mask_release(word, held_cleared);
                    PUBLISHED.clear_word_mask_release(word, held_cleared);
                }
            }
        }
        any_changed
    }
}

/// Marks placeholder block(s) `[at, at + len)` absent after `leave_now` unmaps
/// a soft-table view (before clearing `LEAVING`), avoiding a failing
/// `VirtualProtect` on the split 64 KiB placeholder on the next guard pass.
pub fn title_memory_left_absent(at: usize, len: usize) {
    if !known_holes() || len == 0 {
        return;
    }
    let first = at / BLOCK;
    let last = at.saturating_add(len).div_ceil(BLOCK);
    if first >= last {
        return;
    }
    if (first..last).all(crate::soft::is_soft_page) {
        return;
    }
    if port_guard() {
        let g = guards_shared();
        for block in first..last {
            let mut claims = Claims::none();
            if !claims.try_one(block) {
                continue;
            }
            if !g.protected.contains(block)
                && !crate::soft::any(block * BLOCK, (block + 1) * BLOCK)
                && !left_alone_now(block)
            {
                g.foreign.remove(block);
                g.absent.insert(block);
                g.insert_held(block);
                PUBLISHED.set(block);
            }
        }
        return;
    }
    let g = guards();
    for block in first..last {
        if !g.protected.contains(block)
            && !crate::soft::any(block * BLOCK, (block + 1) * BLOCK)
            && !left_alone_now(block)
        {
            g.foreign.remove(block);
            g.absent.insert(block);
            g.insert_held(block);
            PUBLISHED.set(block);
        }
    }
}

/// Coalesced GPU-side notification for a soft-table batch that unmaps/remaps
/// `unmapped_runs` and registers unmapped soft views `views` (`mapped: false`):
/// replaces per-run `title_memory_unmapping` + `title_memory_remapped` +
/// `title_memory_soft_views_batch` with one `VIEWS` lock, one `REMAPPED` lock,
/// one write-bucket epoch, and one `GUARDS` lock.
pub fn title_memory_soft_remapped_batch(
    unmapped_runs: &[(usize, usize)],
    views: &[(usize, usize, usize, u64)],
) {
    if unmapped_runs.is_empty() && views.is_empty() {
        return;
    }
    let _prio = crate::inplace::HighPriorityGuard::enter();
    let _stall = crate::StallProbe::begin("soft_remapped_batch", unmapped_runs.len(), views.len());
    let mut sub_t0 = crate::panel_log_enabled().then(std::time::Instant::now);
    let mut t_pre_us = 0u64;
    let mut t_freeing_us = 0u64;
    let mut t_views_us = 0u64;
    let mut t_settle_us = 0u64;
    let mut t_claims_us = 0u64;
    let mut wait_blocks_n = 0usize;
    let total_t0 = sub_t0;
    let mut merged_views: Vec<(usize, usize)> = views
        .iter()
        .filter(|&&(_, len, _, _)| len > 0)
        .map(|&(at, len, _, _)| (at / BLOCK, at.saturating_add(len).div_ceil(BLOCK)))
        .collect();
    merged_views.sort_unstable();
    let mut write_idx = 0usize;
    for i in 0..merged_views.len() {
        let (s, e) = merged_views[i];
        if write_idx > 0 && s <= merged_views[write_idx - 1].1 {
            merged_views[write_idx - 1].1 = merged_views[write_idx - 1].1.max(e);
        } else {
            merged_views[write_idx] = (s, e);
            write_idx += 1;
        }
    }
    merged_views.truncate(write_idx);
    let in_views = |block: usize| -> bool {
        let idx = merged_views.partition_point(|&(s, _)| s <= block);
        idx > 0 && block < merged_views[idx - 1].1
    };
    let track_holes = known_holes();
    forget_watch_reservations_batch(unmapped_runs);
    forget_refused_watch_batch(unmapped_runs);
    crate::texback::remapped_batch(unmapped_runs);
    #[cfg(windows)]
    crate::resource::note_title_memory_unmapped_batch(unmapped_runs);
    crate::inplace::title_memory_freeing_batch(unmapped_runs);
    if let Some(t) = sub_t0.as_mut() {
        t_pre_us = t.elapsed().as_micros() as u64;
        *t = std::time::Instant::now();
    }
    let need_note_changing = CHANGING.with(|changing| matches!(changing.get(), Some((_, false))));
    let mut block_runs: Vec<(usize, usize)> = if need_note_changing {
        Vec::with_capacity(unmapped_runs.len())
    } else {
        Vec::new()
    };
    for &(at, len) in unmapped_runs {
        if len == 0 {
            continue;
        }
        crate::recomp_mem::invalidate_synced(at as u64, len as u64);
        #[cfg(windows)]
        crate::hwrt::title_memory_freed(at, len);
        let (first, last) = (at / BLOCK, at.saturating_add(len).div_ceil(BLOCK));
        forget_views(first, last);
        if need_note_changing {
            match block_runs.last_mut() {
                Some(prev) if first <= prev.1 => prev.1 = prev.1.max(last),
                _ => block_runs.push((first, last)),
            }
        }
    }
    if need_note_changing {
        note_changing_ranges_batch(&block_runs);
    }
    if let Some(t) = sub_t0.as_mut() {
        t_freeing_us = t.elapsed().as_micros() as u64;
        *t = std::time::Instant::now();
    }
    let (_, peer_runs) = crate::inplace::replace_soft_views_batch_with(unmapped_runs, views, false);
    note_our_write_batch(unmapped_runs, &[]);
    crate::descriptor::host::remapped_batch(unmapped_runs);
    if let Some(t) = sub_t0.as_mut() {
        t_views_us = t.elapsed().as_micros() as u64;
        *t = std::time::Instant::now();
    }
    if port_guard() {
        let g = guards_shared();
        let mut aliased_to_clear: Vec<usize> = Vec::new();
        let mut prot_to_clear: Vec<usize> = Vec::new();
        let mut any_hole_changed = false;
        for &(at, len) in unmapped_runs {
            if len == 0 {
                continue;
            }
            let (first, last) = (at / BLOCK, at.saturating_add(len).div_ceil(BLOCK));
            guards_settled(&g, first, last);
            any_hole_changed |= update_soft_remapped_holes(&g, first, last, track_holes, &in_views);
            g.foreign.0.clear_range(first, last);
            if g.aliased.any(first, last) {
                aliased_to_clear.extend(g.aliased.range(first..last));
            }
            if PROTECTED.any(first, last) {
                prot_to_clear.extend(PROTECTED.set_in(first, last));
            }
            if g.protected.any(first, last) {
                prot_to_clear.extend(g.protected.range(first..last));
            }
        }
        if any_hole_changed {
            std::sync::atomic::fence(std::sync::atomic::Ordering::SeqCst);
        }
        if !aliased_to_clear.is_empty() || !prot_to_clear.is_empty() {
            aliased_to_clear.sort_unstable();
            aliased_to_clear.dedup();
            prot_to_clear.sort_unstable();
            prot_to_clear.dedup();
            let mut wait_blocks = Vec::with_capacity(aliased_to_clear.len() + prot_to_clear.len());
            wait_blocks.extend_from_slice(&aliased_to_clear);
            wait_blocks.extend_from_slice(&prot_to_clear);
            wait_blocks.sort_unstable();
            wait_blocks.dedup();
            wait_blocks_n = wait_blocks.len();
            if let Some(t) = sub_t0.as_ref() {
                t_settle_us = t.elapsed().as_micros() as u64;
            }
            let claims_t0 = sub_t0.map(|_| std::time::Instant::now());
            {
                let _claims = Claims::wait_for(&wait_blocks);
                for block in aliased_to_clear {
                    g.aliased.remove(block);
                }
                for block in prot_to_clear {
                    g.protected.remove(block);
                    g.clean.remove(block);
                    if !g.held.contains(block) {
                        PUBLISHED.clear(block);
                    }
                    PROTECTED.clear(block);
                }
            }
            if let Some(ct) = claims_t0 {
                t_claims_us = ct.elapsed().as_micros() as u64;
            }
        } else if let Some(t) = sub_t0.as_ref() {
            t_settle_us = t.elapsed().as_micros() as u64;
        }
        if let Some(t) = sub_t0.as_mut() {
            *t = std::time::Instant::now();
        }
        if view_guard() && !peer_runs.is_empty() {
            mark_peers_aliased(&g, &peer_runs, true);
        }
        if let (Some(total), Some(t)) = (total_t0, sub_t0) {
            let t_peers_us = t.elapsed().as_micros() as u64;
            let total_us = total.elapsed().as_micros() as u64;
            if total_us >= 2_000 {
                tracing::warn!(
                    frame = crate::frame::current(),
                    t_pre_us,
                    t_freeing_us,
                    t_views_us,
                    t_settle_us,
                    t_claims_us,
                    t_peers_us,
                    unmapped_n = unmapped_runs.len(),
                    views_n = views.len(),
                    wait_blocks_n,
                    total_us,
                    "SOFT_REMAPPED_SUB"
                );
            }
        }
        return;
    }
    let g = guards();
    let mut any_hole_changed = false;
    for &(at, len) in unmapped_runs {
        if len == 0 {
            continue;
        }
        let (first, last) = (at / BLOCK, at.saturating_add(len).div_ceil(BLOCK));
        any_hole_changed |= update_soft_remapped_holes(&g, first, last, track_holes, &in_views);
        let foreign: Vec<usize> = g.foreign.range(first..last).collect();
        for block in foreign {
            g.foreign.remove(block);
        }
        let aliased: Vec<usize> = g.aliased.range(first..last).collect();
        for block in aliased {
            g.aliased.remove(block);
        }
        let blocks: Vec<usize> = g.protected.range(first..last).collect();
        for block in blocks {
            g.protected.remove(block);
            g.clean.remove(block);
            if !g.held.contains(block) {
                PUBLISHED.clear(block);
            }
            PROTECTED.clear(block);
        }
    }
    if any_hole_changed {
        std::sync::atomic::fence(std::sync::atomic::Ordering::SeqCst);
    }
    if view_guard() && !peer_runs.is_empty() {
        mark_peers_aliased(&g, &peer_runs, false);
    }
}

/// The title is about to free or decommit memory of its own,
/// `[at, at + len)`, or with no length the whole allocation at `at`: what
/// was noted of its blocks (guarded, clean, absent) would be taken for true
/// of the next memory at the address.
pub fn title_memory_freed(at: usize, len: usize) {
    let _stall = crate::StallProbe::begin("title_memory_freed", len, 0);
    forget_watch_reservations(at, len);
    // (As at an unmapping; a free of a whole allocation, no length, is left
    // to the BLAS budget.)
    #[cfg(windows)]
    crate::hwrt::title_memory_freed(at, len);
    #[cfg(windows)]
    crate::resource::note_title_memory_unmapped(at, len);
    if len != 0 {
        forget_refused_watch(at, len);
        note_our_write(at, len);
        crate::recomp_mem::invalidate_synced(at as u64, len as u64);
    } else {
        let alloc_end = allocation_end(at, at);
        forget_refused_watch(at, alloc_end.saturating_sub(at));
        if alloc_end > at {
            crate::finals::written(at, alloc_end - at);
        }
        note_global_our_write();
    }
    gpu_only_freed(at, len);
    crate::shadow::gpu_readonly_freed(at, len);
    // Title memory in place there (`crate::inplace`): let go first, so the
    // heap on its pages does not refuse the call. (Asked of Windows only
    // with something in place.)
    crate::inplace::title_memory_released(at, || if len != 0 { at.saturating_add(len) } else { allocation_end(at, at) });
    if len != 0 {
        forget_views(at / BLOCK, at.saturating_add(len).div_ceil(BLOCK));
    } else if VIEWS.any(at / BLOCK, at / BLOCK + 1) {
        forget_views(at / BLOCK, allocation_end(at, at).div_ceil(BLOCK).max(at / BLOCK + 1));
    } else {
        FAULT_VAD.clear_range(at / BLOCK, allocation_end(at, at).div_ceil(BLOCK).max(at / BLOCK + 1));
    }
    let first = at / BLOCK;
    if port_guard() {
        let g = guards_shared();
        if len != 0 {
            guards_settled(&g, first, at.saturating_add(len).div_ceil(BLOCK));
        }
        let noted = [g.protected.range(first..).next(), g.absent.range(first..).next(), g.foreign.range(first..).next()];
        let Some(noted) = noted.into_iter().flatten().min() else {
            return;
        };
        let end = if len != 0 {
            at.saturating_add(len).div_ceil(BLOCK)
        } else {
            allocation_end(at, noted * BLOCK).div_ceil(BLOCK)
        };
        if noted >= end {
            return;
        }
        if len == 0 {
            guards_settled(&g, first, end);
        }
        let absent: Vec<usize> = g.absent.range(first..end).collect();
        for block in absent {
            g.absent.remove(block);
            if g.remove_held(block) {
                PUBLISHED.clear(block);
            }
        }
        let foreign: Vec<usize> = g.foreign.range(first..end).collect();
        for block in foreign {
            g.foreign.remove(block);
        }
        open_range_shared(&g, at, end * BLOCK);
        return;
    }
    {
        let g = guards_shared();
        if len != 0 {
            guards_settled(&g, first, at.saturating_add(len).div_ceil(BLOCK));
        }
        let noted = [g.protected.range(first..).next(), g.absent.range(first..).next(), g.foreign.range(first..).next()];
        let Some(noted) = noted.into_iter().flatten().min() else {
            return;
        };
        let end = if len != 0 {
            at.saturating_add(len).div_ceil(BLOCK)
        } else {
            allocation_end(at, noted * BLOCK).div_ceil(BLOCK)
        };
        if noted >= end {
            return;
        }
    }
    let g = guards();
    let noted = [g.protected.range(first..).next(), g.absent.range(first..).next(), g.foreign.range(first..).next()];
    let Some(noted) = noted.into_iter().flatten().min() else {
        return;
    };
    let end = if len != 0 {
        at.saturating_add(len).div_ceil(BLOCK)
    } else {
        allocation_end(at, noted * BLOCK).div_ceil(BLOCK)
    };
    if noted >= end {
        return;
    }
    let absent: Vec<usize> = g.absent.range(first..end).collect();
    for block in absent {
        g.absent.remove(block);
        if g.remove_held(block) {
            PUBLISHED.clear(block);
        }
    }
    let foreign: Vec<usize> = g.foreign.range(first..end).collect();
    for block in foreign {
        g.foreign.remove(block);
    }
    // (Memory that is still a view is not freed by that call, which fails:
    // it must not stay read-only.)
    open(&g, at, end * BLOCK);
}

/// The end of the allocation at `at`, if `inside` lies in it; else `at`.
fn allocation_end(at: usize, inside: usize) -> usize {
    use windows_sys::Win32::System::Memory::{MEMORY_BASIC_INFORMATION, VirtualQuery};
    let ask = |address: usize| {
        // SAFETY: plain data filled in by the query.
        let mut info: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
        // SAFETY: a valid out pointer of the right size.
        let n = unsafe { VirtualQuery(address as *const _, &mut info, size_of_val(&info)) };
        (n != 0 && info.AllocationBase as usize == at)
            .then(|| (info.BaseAddress as usize).saturating_add(info.RegionSize))
    };
    let mut end = at;
    let mut next = ask(inside.max(at));
    while let Some(to) = next {
        end = to;
        next = ask(to);
    }
    end
}

/// What is known of `[first, last)` as view memory ([`VIEWS`]) is forgotten.
fn forget_views(first: usize, last: usize) {
    FAULT_VAD.clear_range(first, last);
    VIEWS.clear_range(first, last);
}

/// Shared-lock version of [`title_memory_changed`] for renderer port #6:
/// clears atomic block bitsets under `guards_shared()` (claiming any aliased
/// blocks before clearing `g.aliased`) so streaming remaps never take
/// `GUARDS` exclusively.
fn title_memory_changed_shared(at: usize, len: usize) -> std::sync::RwLockReadGuard<'static, Guards> {
    crate::descriptor::host::remapped(at, len);
    crate::inplace::views_gone(at, len);
    crate::inplace::title_memory_freeing(at, len);
    let g = guards_shared();
    let range = at / BLOCK..at.saturating_add(len).div_ceil(BLOCK);
    guards_settled(&g, range.start, range.end);
    let absent: Vec<usize> = g.absent.range(range.clone()).collect();
    for block in absent {
        g.absent.remove(block);
        if g.remove_held(block) {
            PUBLISHED.clear(block);
        }
    }
    let foreign: Vec<usize> = g.foreign.range(range.clone()).collect();
    for block in foreign {
        g.foreign.remove(block);
    }
    let aliased: Vec<usize> = g.aliased.range(range).collect();
    if !aliased.is_empty() {
        let _claims = Claims::wait_for(&aliased);
        for block in aliased {
            g.aliased.remove(block);
        }
    }
    g
}

/// Tells what keeps track of what title memory shows; the guards, with no
/// block of the range known unmapped.
fn title_memory_changed(at: usize, len: usize) -> GuardsAlone {
    // A placed texture there arrives, goes or changes with no descriptor
    // written.
    crate::descriptor::host::remapped(at, len);
    // The views the runtime told us of there are no longer what it shows.
    crate::inplace::views_gone(at, len);
    // And nothing stays in place over it.
    crate::inplace::title_memory_freeing(at, len);
    let g = guards();
    let range = at / BLOCK..at.saturating_add(len).div_ceil(BLOCK);
    let absent: Vec<usize> = g.absent.range(range.clone()).collect();
    for block in absent {
        g.absent.remove(block);
        if g.remove_held(block) {
            PUBLISHED.clear(block);
        }
    }
    let foreign: Vec<usize> = g.foreign.range(range.clone()).collect();
    for block in foreign {
        g.foreign.remove(block);
    }
    let aliased: Vec<usize> = g.aliased.range(range).collect();
    for block in aliased {
        g.aliased.remove(block);
    }
    g
}

/// Registers the handler that takes writes to guarded blocks, once, ahead
/// of the crash reporter's.
pub(crate) fn install() {
    use windows_sys::Win32::Foundation::{
        EXCEPTION_ACCESS_VIOLATION, NTSTATUS, STATUS_GUARD_PAGE_VIOLATION,
    };
    use windows_sys::Win32::System::Diagnostics::Debug::{
        AddVectoredExceptionHandler, EXCEPTION_CONTINUE_EXECUTION, EXCEPTION_CONTINUE_SEARCH,
        EXCEPTION_POINTERS,
    };
    unsafe extern "system" fn on_write(info: *mut EXCEPTION_POINTERS) -> i32 {
        let _fault = crate::timeline::span("a fault looked at");
        // SAFETY: the system passes the exception being dispatched.
        let r = unsafe { &*(*info).ExceptionRecord };
        const READ: usize = 0;
        const WRITE: usize = 1;
        // Safe-copy reads (`read_plain` -> `safecopy::copy`) must never trigger
        // `soft::fault` / `map_now` (which maps placeholders under Windows'
        // address-space lock for up to 18 ms on GPU refresh threads); fail the
        // safe copy immediately so callers route through `soft::through` or abort.
        if r.ExceptionCode == EXCEPTION_ACCESS_VIOLATION as NTSTATUS
            && r.NumberParameters >= 2
            && r.ExceptionInformation[0] == READ
            && let Some(exit) = crate::safecopy::copy_failing_exit(r.ExceptionAddress as usize)
        {
            // SAFETY: the context the system passes, to go on from.
            unsafe { (*(*info).ContextRecord).Rip = exit as u64 };
            return EXCEPTION_CONTINUE_EXECUTION;
        }
        // A page the runtime's table shows and nothing maps yet
        // (`crate::soft`): mapped now, and the access made again.
        if r.ExceptionCode == EXCEPTION_ACCESS_VIOLATION as NTSTATUS
            && r.NumberParameters >= 2
            && r.ExceptionInformation[0] <= WRITE
        {
            let skip_soft = r.ExceptionInformation[0] == WRITE && {
                let block = r.ExceptionInformation[1] / BLOCK;
                PROTECTED.any(block, block + 1)
                    && !crate::soft::is_soft_page(block)
                    && active_remaps() == 0
            };
            if !skip_soft {
                let soft_began = crate::host::log_hitches_on().then(std::time::Instant::now);
                if crate::soft::fault(r.ExceptionInformation[1], r.ExceptionInformation[0] == WRITE, r.ExceptionAddress as usize) {
                    if let Some(began) = soft_began {
                        VEH_FAULT_STATS[0].fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        VEH_FAULT_STATS[1].fetch_add(began.elapsed().as_nanos() as u64, std::sync::atomic::Ordering::Relaxed);
                    }
                    return EXCEPTION_CONTINUE_EXECUTION;
                }
            }
        }
        // A fault of our own copies (`crate::safecopy`): whatever it is, if
        // it is not a block we guard, the copy fails and goes on from there.
        let ours = crate::safecopy::failing_exit(r.ExceptionAddress as usize);
        // SAFETY: as above.
        let context = unsafe { (*info).ContextRecord };
        let fail = move |exit: usize| {
            // SAFETY: the context the system passes, to go on from.
            unsafe { (*context).Rip = exit as u64 };
            EXCEPTION_CONTINUE_EXECUTION
        };
        if r.ExceptionCode != EXCEPTION_ACCESS_VIOLATION as NTSTATUS
            || r.NumberParameters < 2
            || r.ExceptionInformation[0] != WRITE
        {
            return match ours {
                Some(exit) => {
                    // A guard page of title memory fails the copy as the kernel's read would: the
                    // fault cleared its guard flag, so it is set again (or counted, if it cannot be).
                    if r.ExceptionCode == STATUS_GUARD_PAGE_VIOLATION {
                        rearm_guard((r.NumberParameters >= 2).then(|| r.ExceptionInformation[1]));
                    }
                    fail(exit)
                }
                None if r.ExceptionCode == EXCEPTION_ACCESS_VIOLATION as NTSTATUS
                    && r.NumberParameters >= 2
                    && r.ExceptionInformation[0] == READ
                    && came_back(r.ExceptionInformation[1], false) =>
                {
                    EXCEPTION_CONTINUE_EXECUTION
                }
                None => EXCEPTION_CONTINUE_SEARCH,
            };
        }
        let at = r.ExceptionInformation[1];
        let block = at / BLOCK;
        if ours.is_none()
            && PROTECTED.any(block, block + 1)
            // SAFETY: the context the system passes, to go on from.
            && crate::titlewrite::store(unsafe { &mut *context }, at)
        {
            return EXCEPTION_CONTINUE_EXECUTION;
        }
        // Another thread may have opened the block since this one faulted
        // (then nothing waits for the lock), and a copy may have guarded it
        // again since that (then it is ours again, not read-only for some
        // other reason).
        let guard_began = crate::host::log_hitches_on().then(std::time::Instant::now);
        let mut ours_seen = false;
        for _ in 0..3 {
            ours_seen |= PROTECTED.any(block, block + 1);
            if !PROTECTED.any(block, block + 1) && writable(at) {
                #[cfg(feature = "diagnostics")]
                crate::faultbook::note(crate::faultbook::What::Open, block, 0, 0);
                return EXCEPTION_CONTINUE_EXECUTION;
            }
            #[cfg(feature = "diagnostics")]
            let began = std::time::Instant::now();
            // (Let go again before the next look: the runtime wants the
            // guards to end a change.)
            let (opened, _waited) = open_faulted(at);
            #[cfg(feature = "diagnostics")]
            let waited = _waited;
            if opened != 0 {
                if let Some(began) = guard_began {
                    VEH_FAULT_STATS[2].fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    VEH_FAULT_STATS[3].fetch_add(began.elapsed().as_nanos() as u64, std::sync::atomic::Ordering::Relaxed);
                }
                // Renderer port #2's fallback says who wrote a block of the heap.
                crate::port_descriptors::faulted(at, r.ExceptionAddress as usize);
                #[cfg(feature = "diagnostics")]
                {
                    crate::copystat::add(crate::copystat::C::GuardFaults, 1);
                    let ns = waited.as_nanos().min(u128::from(u32::MAX)) as usize;
                    let held = began.elapsed().saturating_sub(waited).as_nanos() as u64;
                    crate::faultbook::note(crate::faultbook::What::Fault, block, opened << 32 | ns, held);
                    crate::faultbook::note(crate::faultbook::What::Site, r.ExceptionAddress as usize, block, 0);
                }
                return EXCEPTION_CONTINUE_EXECUTION;
            }
        }
        if writable(at) {
            return EXCEPTION_CONTINUE_EXECUTION;
        }
        // A block of ours each time opened by another between this look and
        // its claim, and guarded again before the next look (many threads
        // writing a page that askings guard again at once): the store made
        // again faults anew if the block is read-only again, and is looked at
        // then. (Before, the third such round was taken for an access
        // violation of the title's own: the test
        // `no_write_through_the_pool_is_lost_between_askers` crashed in some
        // runs of 40, as it was before any change to the askings.)
        if ours_seen && ours.is_none() {
            return EXCEPTION_CONTINUE_EXECUTION;
        }
        match ours {
            Some(exit) => fail(exit),
            None if came_back(at, true) => EXCEPTION_CONTINUE_EXECUTION,
            None => EXCEPTION_CONTINUE_SEARCH,
        }
    }
    static ONCE: std::sync::Once = std::sync::Once::new();
    // SAFETY: the handler only touches our guard state and protections.
    ONCE.call_once(|| unsafe {
        AddVectoredExceptionHandler(1, Some(on_write));
    });
}

/// Sets the guard flag again on the page holding `at` (the address the fault
/// reported, if it did), with the protection the page has now: the fault
/// cleared the flag. False, and counted by [`not_rearmed`], if the address is
/// not known, the page is not committed any more, or its protection cannot be
/// set.
fn rearm_guard(at: Option<usize>) -> bool {
    use windows_sys::Win32::System::Memory::{
        MEM_COMMIT, MEMORY_BASIC_INFORMATION, PAGE_GUARD, VirtualProtect, VirtualQuery,
    };
    let done = at.is_some_and(|at| {
        let page = at / KERNEL_PAGE * KERNEL_PAGE;
        // SAFETY: plain data filled in by the query.
        let mut info: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
        let mut old = 0;
        // SAFETY: valid out pointers of the right size; the protection change is of one page, and
        // only if that page is committed.
        unsafe {
            VirtualQuery(page as *const _, &mut info, size_of_val(&info)) != 0
                && info.State == MEM_COMMIT
                && VirtualProtect(page as *const _, KERNEL_PAGE, info.Protect | PAGE_GUARD, &mut old) != 0
        }
    });
    if !done {
        not_rearmed(at);
    }
    done
}

/// Guard pages that a copy stopped at and that could not be guarded again.
static NOT_REARMED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Counts a guard page that could not be guarded again; the first is said
/// (the title may then not grow its stack, or catch that guard, at the page).
fn not_rearmed(at: Option<usize>) {
    if NOT_REARMED.fetch_add(1, std::sync::atomic::Ordering::Relaxed) == 0 {
        tracing::warn!(
            at = format_args!("{:#x}", at.unwrap_or(0)),
            "guard not re-armed: a copy of title memory took a guard page and it could not be set again (0: no address)"
        );
    }
}

/// Whether `at` is committed read-write memory now.
fn writable(at: usize) -> bool {
    use windows_sys::Win32::System::Memory::{
        MEM_COMMIT, MEMORY_BASIC_INFORMATION, PAGE_READWRITE, VirtualQuery,
    };
    // SAFETY: plain data filled in by the query.
    let mut info: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: a valid out pointer of the right size.
    let n = unsafe { VirtualQuery(at as *const _, &mut info, size_of_val(&info)) };
    n != 0 && info.State == MEM_COMMIT && info.Protect == PAGE_READWRITE
}

/// The places of a guard being set (and of an opening) that a test has
/// something done at ([`IN_FLIGHT_IN_TEST`]).
#[cfg(test)]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Step {
    /// A run of blocks was found to be guarded: nothing claimed or noted yet.
    Found,
    /// The run is noted in [`PROTECTED`], not read-only yet.
    Noted,
    /// The run is read-only, not noted so in [`Guards::protected`] yet.
    ReadOnly,
    /// A block was found not there (and what kind of hole it is), and that is
    /// not noted yet.
    Absent,
    /// As `Found`, of another view's block ([`protect_alias_was`]).
    AliasFound,
    /// As `Noted`, of another view's block.
    AliasNoted,
    /// As `ReadOnly`, of another view's block.
    AliasReadOnly,
    /// Blocks being opened are not noted read-only any more, and are still.
    Opening,
    /// [`kernel_writing`] noted its range, and looked at no guard yet.
    WriteNoted,
    /// [`views_mapped`] looked what is guarded, and has claimed none of it.
    ViewsFound,
}

#[cfg(test)]
thread_local! {
    /// Called at each [`Step`] of what this thread guards and opens (itself
    /// not called again by what it does).
    #[allow(clippy::type_complexity)]
    static IN_FLIGHT_IN_TEST: std::cell::RefCell<Option<Box<dyn FnMut(Step)>>> = const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
fn in_flight(step: Step) {
    let hook = IN_FLIGHT_IN_TEST.take();
    if let Some(mut hook) = hook {
        hook(step);
        IN_FLIGHT_IN_TEST.set(Some(hook));
    }
}

/// What a test holds while it uses what the whole process shares here and
/// beside: the guards (their tables, their handler, the protections they
/// set), the journal and the submission's one standing asking, the views of
/// title memory (`crate::inplace`), the runtime's table (`crate::soft`) and
/// changes of mapping. Such tests run one at a time ([`one_test_at_a_time`]).
///
/// Run side by side they told each other's blocks as written (a block a
/// test had just guarded and found clean was told written at its next
/// asking), ended each other's standing asking, and one test's loop waited
/// for a guard or a read in place another test's work kept away. The test
/// switches of this thread (`REST_IN_TEST` and the others) are as they are
/// by default while this is taken and again when it is let go, whether the
/// test passed or not.
#[cfg(test)]
pub(crate) struct OneTest(#[allow(dead_code)] std::sync::MutexGuard<'static, ()>);

#[cfg(test)]
impl OneTest {
    fn switches_off() {
        REST_IN_TEST.set(std::time::Duration::ZERO);
        HOT_IN_TEST.set(0);
        FAULT_AHEAD_IN_TEST.set(0);
        fault_streak_clear();
        PORT_GUARD_IN_TEST.set(false);
        SOFT_QUICK_OFF_IN_TEST.set(false);
        SOFT_FREE_OFF_IN_TEST.set(false);
        SOFT_QUIET_OFF_IN_TEST.set(false);
        PORT_JOURNAL_IN_TEST.set(false);
        crate::titlewrite::ON_IN_TEST.set(false);
        IN_FLIGHT_IN_TEST.set(None);
        REFUSED_WATCH.write().unwrap_or_else(|e| e.into_inner()).clear();
        REFUSED_WATCH_NONEMPTY.store(false, std::sync::atomic::Ordering::Release);
    }
}

#[cfg(test)]
impl Drop for OneTest {
    fn drop(&mut self) {
        // (Before the lock is let go: the field is dropped after this.)
        OneTest::switches_off();
    }
}

/// Waits for the other tests of shared guard state to be done ([`OneTest`]).
/// Taken first thing in each such test, in any module, and held to its end;
/// never twice by one thread.
#[cfg(test)]
pub(crate) fn one_test_at_a_time() -> OneTest {
    static ONE: Mutex<()> = Mutex::new(());
    // (A test that failed holding it let it go: the next goes on.)
    let one = OneTest(ONE.lock().unwrap_or_else(|e| e.into_inner()));
    OneTest::switches_off();
    one
}

#[cfg(test)]
mod watch_reservation_tests {
    use super::*;

    #[test]
    fn watch_reservations_register_bound_and_forget() {
        let base_a = 0x6_1000_0000usize;
        let len_a = 2 << 20;
        let base_b = base_a + len_a; // immediately adjacent, well within AHEAD_GAP
        let len_b = 2 << 20;
        let outside = base_b + len_b + PAGE;

        title_memory_watched(base_a, len_a);
        title_memory_watched(base_b, len_b);

        assert_eq!(registered_watch_reservation(base_a), Some((base_a / PAGE, (base_a + len_a) / PAGE)));
        assert_eq!(
            registered_watch_reservation(base_a + len_a - 1),
            Some((base_a / PAGE, (base_a + len_a) / PAGE))
        );
        assert_eq!(registered_watch_reservation(base_b), Some((base_b / PAGE, (base_b + len_b) / PAGE)));
        assert_eq!(registered_watch_reservation(outside), None);

        // Adjacent reservations must not merge into the same run bound.
        let res_a = registered_watch_reservation(base_a);
        let piece_b = (base_b / PAGE, (base_b + PAGE) / PAGE);
        assert!(!same_watch_reservation(res_a, true, base_b / PAGE, piece_b));

        // Explicit range forget removes A without disturbing B.
        forget_watch_reservations(base_a, len_a);
        assert_eq!(registered_watch_reservation(base_a), None);
        assert_eq!(registered_watch_reservation(base_b), Some((base_b / PAGE, (base_b + len_b) / PAGE)));

        // Zero-length forget removes B by containing address.
        forget_watch_reservations(base_b + PAGE, 0);
        assert_eq!(registered_watch_reservation(base_b), None);
    }

    #[test]
    fn refused_watch_caches_merges_skips_watched_and_invalidates() {
        let _one = one_test_at_a_time();
        let p0 = 0x7_1000_0000usize / PAGE;

        // Caches singleton refusal and merges overlapping/adjacent intervals.
        note_refused_watch(p0, p0 + 2);
        note_refused_watch(p0 + 2, p0 + 5);
        assert!(is_refused_watch(p0, p0 + 5));
        assert!(is_refused_watch(p0 + 1, p0 + 4));
        assert!(!is_refused_watch(p0, p0 + 6));
        assert!(skipped_by_kernel(p0 * PAGE, (p0 + 5) * PAGE));

        // Refuses to cache ranges larger than 4096 pages (256 MiB).
        note_refused_watch(p0 + 20, p0 + 20 + 4097);
        assert!(!is_refused_watch(p0 + 20, p0 + 20 + 4097));

        // Skips caching when overlapping a registered WATCH_RESERVATIONS interval.
        let w_base = (p0 + 10) * PAGE;
        let w_len = 4 * PAGE;
        title_memory_watched(w_base, w_len);
        note_refused_watch(p0 + 10, p0 + 12);
        assert!(!is_refused_watch(p0 + 10, p0 + 12));
        forget_watch_reservations(w_base, w_len);

        // title_memory_watched invalidates overlapping cached refusals.
        title_memory_watched(p0 * PAGE, PAGE);
        assert!(!is_refused_watch(p0, p0 + 5));
        forget_watch_reservations(p0 * PAGE, PAGE);

        // title_memory_remapped and forget_refused_watch_batch invalidate intervals.
        note_refused_watch(p0 + 100, p0 + 104);
        note_refused_watch(p0 + 200, p0 + 204);
        assert!(is_refused_watch(p0 + 100, p0 + 104));
        assert!(is_refused_watch(p0 + 200, p0 + 204));
        title_memory_remapped((p0 + 101) * PAGE, PAGE);
        assert!(!is_refused_watch(p0 + 100, p0 + 104));
        assert!(is_refused_watch(p0 + 200, p0 + 204));
        forget_refused_watch_batch(&[((p0 + 202) * PAGE, PAGE)]);
        assert!(!is_refused_watch(p0 + 200, p0 + 204));
    }

    #[test]
    fn unchanged_by_bits_tracks_published_newest_and_beside() {
        let _one = one_test_at_a_time();
        let page = 0x5_4000_0000usize / PAGE;
        let start = page * PAGE;
        let end = start + PAGE;

        PUBLISHED.clear(page);
        BESIDE.clear(page);

        let before = next_asking();
        assert!(!unchanged_by_bits(start, start, before), "empty range is never clean");
        assert!(!unchanged_by_bits(start, end, 0), "asking == 0 is never clean");
        assert!(!unchanged_by_bits(start, end, before), "unpublished block is not clean");

        PUBLISHED.set(page);
        assert!(unchanged_by_bits(start, end, before), "published block with no newer write is clean");

        // A newer note in this bucket invalidates the earlier asking.
        let newer = next_asking();
        newest_raise(page, newer);
        assert!(!unchanged_by_bits(start, end, before), "write after asking invalidates");
        assert!(unchanged_by_bits(start, end, newer), "asking at or after write is clean again");

        // A write placed beside the guard clears cleanliness even while PUBLISHED is set.
        BESIDE.set(page);
        assert!(!unchanged_by_bits(start, end, newer), "BESIDE invalidates");

        BESIDE.clear(page);
        PUBLISHED.clear(page);
    }

    #[test]
    fn asking_hold_many_allows_disjoint_ranges_and_serializes_overlap() {
        let _one = one_test_at_a_time();
        let held_a = Asking::hold_many(vec![(100, 120), (200, 220)]);
        // A disjoint range (like the descriptor heap at a different VA) must acquire immediately.
        let held_b = Asking::hold(50, 60);
        drop(held_b);
        // An overlapping range must block until `held_a` drops.
        let (tx, rx) = std::sync::mpsc::channel();
        let t = std::thread::spawn(move || {
            let _held_c = Asking::hold(110, 130);
            let _ = tx.send(());
        });
        assert!(
            rx.recv_timeout(std::time::Duration::from_millis(30)).is_err(),
            "overlapping range should wait while held_a is active"
        );
        drop(held_a);
        rx.recv_timeout(std::time::Duration::from_secs(2))
            .expect("overlapping range should proceed once held_a drops");
        t.join().unwrap();
    }

    #[test]
    fn ahead_covers_checks_merged_64k_page_ranges() {
        let covered = vec![(10, 12), (20, 25)];
        assert!(ahead_covers(&covered, 10 * PAGE, 10 * PAGE));
        assert!(ahead_covers(&covered, 10 * PAGE, 12 * PAGE));
        assert!(ahead_covers(&covered, 10 * PAGE + 128, 12 * PAGE - 1));
        assert!(!ahead_covers(&covered, 10 * PAGE, 12 * PAGE + 1));
        assert!(!ahead_covers(&covered, 12 * PAGE, 20 * PAGE));
        assert!(ahead_covers(&covered, 20 * PAGE, 25 * PAGE));
        assert!(!ahead_covers(&covered, 24 * PAGE, 26 * PAGE));
    }
}

#[cfg(test)]
#[path = "watch_tests.rs"]
mod watch_tests;
