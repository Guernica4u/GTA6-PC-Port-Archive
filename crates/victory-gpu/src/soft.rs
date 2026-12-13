//! Title memory shown through the runtime's software page table
//! (`victory_hle`'s `xmem`, `VICTORY_SOFT_PAGES`): pages the title has the
//! GPU map with its page-mapping copies (`CopyPageMappingsBatchX`), which on
//! the console change the GPU's page tables and not the CPU's. The runtime
//! notes which physical page each such address shows and maps nothing; a
//! page is mapped in the address space only when a CPU access faults on it
//! ([`fault`]).
//!
//! What reads or writes those pages here goes through the runtime's table
//! instead of the address ([`through`]): the kernel's copies of title memory
//! (`crate::host`'s `read` and `write_mapped`) and the texture refreshes
//! that would read in place. What changes those pages reaches them through
//! one way in ([`note`]: the invariant it keeps is written above
//! [`STAMPS`], and in docs/xbox-api-notes.md); [`writes`] answers from the
//! stamps it leaves, and the texture pass is told of each.
//!
//! A bit per 64 KiB page: set while the page is shown by the table and not
//! mapped (once mapped by a fault it is ordinary view memory again, guarded
//! and asked about as such).

use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU64, AtomicUsize, Ordering};
use std::sync::{OnceLock, RwLock};

/// The page of the runtime's table and of the guards (`crate::watch`).
pub(crate) const PAGE: usize = 64 << 10;

/// What the runtime gives: `read_write(title, host, len, write)` copies
/// between title memory at `title` (within one page) and `host` through the
/// table (false if the page is not shown by it any more); `fault(at,
/// write)` maps the page an access to `at` faulted on, if the table shows
/// it (true: go on).
#[derive(Clone, Copy)]
pub struct SoftHooks {
    pub read_write: fn(usize, *mut u8, usize, bool) -> bool,
    pub fault: fn(usize, bool, usize) -> bool,
}

/// `VICTORY_SOFT_PAGES` as a number, read once: 0 (unset, `0` or not a
/// number) off, 1 the page-mapping copies go into the runtime's table, 2 also
/// the title's maps into its page pool. The runtime (`victory_hle`'s `xmem`)
/// reads it from here too, so both sides take the same path.
pub fn soft_pages_level() -> u8 {
    static LEVEL: OnceLock<u8> = OnceLock::new();
    *LEVEL.get_or_init(|| {
        std::env::var("VICTORY_SOFT_PAGES")
            .ok()
            .and_then(|v| v.trim().parse().ok())
            .unwrap_or(0u8)
            .min(2)
    })
}

/// Whether the streaming path of 2026-11-27 11:55 runs (docs/streaming-paths.md):
/// the table is off, the default. The runtime then maps and copies pages as
/// it did at 11:55, and this side's pieces that came with the page copier's
/// rework follow: textures copied back are tiled in as then
/// (`crate::texback`), read-back buffers are made for each read back
/// (`crate::host::Host::read_back_pooled`), and neither textures' mapped
/// bytes nor lists' maps of table entries are kept (`crate::texture`,
/// `crate::draw`).
pub(crate) fn streaming_1155() -> bool {
    soft_pages_level() == 0
}

static HOOKS: OnceLock<SoftHooks> = OnceLock::new();
/// Optional multi-page batched `read_write(at, host, len, write) -> bytes_done`.
static BATCH_RW: OnceLock<fn(usize, *mut u8, usize, bool) -> usize> = OnceLock::new();
/// Optional zero-copy multi-page read visitor: invokes `visit(offset, bytes_or_zero, len)`
/// directly on permanent section windows without bouncing through a staging buffer.
pub type SoftVisitFn = fn(usize, usize, &mut dyn FnMut(usize, Option<&[u8]>, usize)) -> usize;
static VISIT_READ: OnceLock<SoftVisitFn> = OnceLock::new();
/// Whether a page was ever shown by the table: the hot paths' way out.
static ANY: AtomicBool = AtomicBool::new(false);

/// The runtime shows streamed pages through its table from now on.
pub fn use_soft_pages(hooks: SoftHooks) {
    let _ = HOOKS.set(hooks);
    // Faults on such pages come to the guards' handler first.
    crate::watch::install();
}

/// Sentinel returned by [`use_soft_pages_batch`] when a read aborted due to an
/// in-flight DirectStorage write or remap race while the page is still shown by
/// the soft table (callers must NOT fall back to plain in-place memory reads,
/// which would fault-map the soft page).
pub const SOFT_BATCH_ABORTED: usize = usize::MAX;

thread_local! {
    /// Whether soft-table reads on this thread should abort when a physical
    /// slice is actively being written by DirectStorage (`COMING_SLICES`).
    /// True by default (protects texture detiling from half-written BC blocks);
    /// set to `false` for non-texture buffer refreshes (`Shadow`), where
    /// DirectStorage stamps the page upon completion.
    static ABORT_ON_COMING: std::cell::Cell<bool> = const { std::cell::Cell::new(true) };
    /// Set by [`through`] when a soft-table read aborted due to a concurrent
    /// DirectStorage write or remap race so callers (`copy_mapped`) skip
    /// redundant `read_sparse` / `read_pieces` retries.
    static LAST_READ_RACED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Whether soft-table reads on the current thread should abort on an in-flight
/// DirectStorage write (`COMING_SLICES`).
#[inline]
pub fn soft_abort_on_coming() -> bool {
    ABORT_ON_COMING.get()
}

/// Runs `f` with `soft_abort_on_coming()` temporarily disabled (for buffer
/// shadow refreshes that must not zero/sparse-fallback on unrelated in-flight
/// pages in a shared 256 KiB chunk).
#[inline]
pub(crate) fn with_allow_coming<R>(f: impl FnOnce() -> R) -> R {
    struct Reset(bool);
    impl Drop for Reset {
        fn drop(&mut self) {
            ABORT_ON_COMING.set(self.0);
        }
    }
    let prev = ABORT_ON_COMING.replace(false);
    let _reset = Reset(prev);
    f()
}

/// Returns and clears whether the most recent [`through`] read on this thread
/// aborted due to a concurrent DirectStorage write or remap race.
#[inline]
pub(crate) fn take_read_raced() -> bool {
    LAST_READ_RACED.replace(false)
}

/// Installs an optional multi-page batched `read_write` hook that processes a
/// contiguous run of soft pages under one table lock.
pub fn use_soft_pages_batch(read_write_run: fn(usize, *mut u8, usize, bool) -> usize) {
    let _ = BATCH_RW.set(read_write_run);
}

/// Installs an optional zero-copy multi-page soft-read visitor hook that hands
/// callers direct slices of committed section windows (or `None` for zero pages)
/// without an intermediate staging copy.
pub fn use_soft_pages_visit(visit_read_run: SoftVisitFn) {
    let _ = VISIT_READ.set(visit_read_run);
}

/// Bits per 64 KiB page, in pieces of 4 GiB made when first needed and
/// never let go.
struct Bits([AtomicPtr<Piece>; PIECES]);
type Piece = [AtomicU64; WORDS];
const WORDS: usize = 1 << 10;
/// 128 TiB of address space.
const PIECES: usize = 1 << 15;

impl Bits {
    const fn new() -> Bits {
        Bits([const { AtomicPtr::new(std::ptr::null_mut()) }; PIECES])
    }

    fn piece(&self, word: usize, make: bool) -> Option<&Piece> {
        let place = self.0.get(word / WORDS)?;
        if place.load(Ordering::Acquire).is_null() {
            if !make {
                return None;
            }
            let piece = Box::into_raw(Box::new([const { AtomicU64::new(0) }; WORDS]));
            if place
                .compare_exchange(
                    std::ptr::null_mut(),
                    piece,
                    Ordering::AcqRel,
                    Ordering::Acquire,
                )
                .is_err()
            {
                // SAFETY: made just now; another thread's is there.
                drop(unsafe { Box::from_raw(piece) });
            }
        }
        // SAFETY: a piece made above or by another thread, never freed.
        unsafe { place.load(Ordering::Acquire).as_ref() }
    }

    fn set(&self, page: usize, on: bool) {
        let word = page / 64;
        if let Some(piece) = self.piece(word, on) {
            let bit = 1u64 << (page % 64);
            if on {
                piece[word % WORDS].fetch_or(bit, Ordering::SeqCst);
            } else {
                piece[word % WORDS].fetch_and(!bit, Ordering::SeqCst);
            }
        }
    }

    fn clear_was_seq_cst(&self, page: usize) -> bool {
        let word = page / 64;
        let Some(piece) = self.piece(word, false) else {
            return false;
        };
        let slot = &piece[word % WORDS];
        let bit = 1u64 << (page % 64);
        (slot.load(Ordering::SeqCst) & bit) != 0 && (slot.fetch_and(!bit, Ordering::SeqCst) & bit) != 0
    }

    fn clear_bit_release(&self, page: usize) -> bool {
        let word = page / 64;
        let Some(piece) = self.piece(word, false) else {
            return false;
        };
        let slot = &piece[word % WORDS];
        let bit = 1u64 << (page % 64);
        if (slot.load(Ordering::Acquire) & bit) != 0 {
            slot.fetch_and(!bit, Ordering::Release);
            true
        } else {
            false
        }
    }

    fn set_sorted_pages(&self, pages: &[usize], on: bool) {
        self.set_sorted_iter(pages.iter().copied(), on);
    }

    fn set_sorted_iter(&self, pages: impl Iterator<Item = usize>, on: bool) {
        if self.set_sorted_iter_no_fence(pages, on) {
            std::sync::atomic::fence(Ordering::SeqCst);
        }
    }

    fn set_sorted_iter_no_fence(&self, pages: impl Iterator<Item = usize>, on: bool) -> bool {
        let mut pages = pages.peekable();
        if pages.peek().is_none() {
            return false;
        }
        let mut changed = false;
        while let Some(first) = pages.next() {
            let word = first / 64;
            let mut mask = 1u64 << (first % 64);
            while pages.peek().is_some_and(|&p| p / 64 == word) {
                let p = pages.next().unwrap();
                mask |= 1u64 << (p % 64);
            }
            if mask != 0
                && let Some(piece) = self.piece(word, on)
            {
                let slot = &piece[word % WORDS];
                if on {
                    if (slot.load(Ordering::Acquire) & mask) != mask {
                        slot.fetch_or(mask, Ordering::Release);
                        changed = true;
                    }
                } else if (slot.load(Ordering::Acquire) & mask) != 0 {
                    slot.fetch_and(!mask, Ordering::Release);
                    changed = true;
                }
            }
        }
        changed
    }

    fn get(&self, page: usize) -> bool {
        self.word(page / 64) >> (page % 64) & 1 != 0
    }

    /// The bits of 64 pages (from page `word * 64` on): 0 where none was set.
    fn word(&self, word: usize) -> u64 {
        self.piece(word, false)
            .map_or(0, |p| p[word % WORDS].load(Ordering::Acquire))
    }

    /// Whether a page of `[first, last)` is set.
    fn any_in(&self, first: usize, last: usize) -> bool {
        let last = last.min(PIECES * WORDS * 64);
        if first >= last {
            return false;
        }
        let (mut word, end) = (first / 64, (last - 1) / 64);
        while word <= end {
            // (Pieces of 4 GiB never made have no bit set: skipped whole.)
            let Some(piece) = self.piece(word, false) else {
                word = (word / WORDS + 1) * WORDS;
                continue;
            };
            if piece[word % WORDS].load(Ordering::Acquire) & of_word(word, first, last) != 0 {
                return true;
            }
            word += 1;
        }
        false
    }

    /// Whether every page of `[first, last)` is set.
    fn all_in(&self, first: usize, last: usize) -> bool {
        first < last
            && (first / 64..=(last - 1) / 64).all(|word| {
                let of = of_word(word, first, last);
                self.word(word) & of == of
            })
    }
}

/// The bits, of the pages of `[first, last)`, of word `word` of a [`Bits`].
fn of_word(word: usize, first: usize, last: usize) -> u64 {
    let low = first.saturating_sub(word * 64).min(64);
    let high = last.saturating_sub(word * 64).min(64);
    if low >= high {
        0
    } else {
        (u64::MAX >> (64 - (high - low))) << low
    }
}

static SOFT: Bits = Bits::new();
/// The pages that have a stamp ([`STAMPS`]): changed with its lock held.
static STAMPED: Bits = Bits::new();
/// The pages in [`PENDING`]: changed with its lock held.
static WAITING: Bits = Bits::new();

/// Whether questions about a range are answered from the pages' bits first,
/// a word for 64 pages (`VICTORY_SOFT_BITS=0`: by the locks and the ordered
/// maps behind them, as before; A/B-able by that name).
///
/// "Does the table show a page of this range" ([`any`]) asked each of its
/// pages' bits by itself, and "has one of them a stamp" ([`involved`]) and
/// "does one of them wait" ([`waiting`]) took a lock, though nearly always
/// the answer is no. The refreshes ask each some 10,000 times a frame, on
/// seven threads at once: in the profile of play-20261128-124847 (driving,
/// wall time by the sampled stacks) `Shadow::nothing_new` took 5.9 ms a frame
/// of the refreshing threads' time, of which half was this question's lock;
/// making the answers of the guards and the stamps into one ([`merge`], an
/// ordered map of both, made and taken apart each time) took 4.8 ms more.
/// Only "no" is answered without the lock: "yes" goes on as before.
const fn bits_first() -> bool {
    true
}

/// Ranges of more pages than this are not looked at by the bits (the whole
/// address space, [`look_again`]'s question).
const BITS_MOST: usize = 1 << 20;

// What the table keeps true, and the one way a change gets in
// (docs/xbox-api-notes.md, "The soft page table's invariant").
//
// A table page T shows physical page X. When the bytes T shows may have
// changed (T's mapping changed, or X's bytes were written by anyone, through
// any view of X or none), then before anything ordered after that change
// reads T:
// (a) every host copy of title memory over T takes T again: T's stamp is
//     newer than the asking at which the copy last took it ([`writes`],
//     [`merge`]);
// (b) every texture slot over T is due again: the texture pass was told of
//     T ([`tell_textures`]);
// and every read of T, anywhere, goes through the table ([`through`]), never
// the address (which shows nothing).
//
// Every source of a change ends in [`note`], as one of three:
// - [`Seen::Done`]: the change is complete and the bytes are there (a change
//   of mapping, a write told once it landed, a store done beside a guard, our
//   own write through the table, what came through a view found open when it
//   is made read-only again): stamped and told now.
// - [`Seen::Opening`]: another view of X is opened for writing (a write
//   faulted on its guard, the kernel is about to write it, a fault mapped a
//   table page as a view): writes go on through it unseen, so nothing is
//   stamped yet. T goes into [`PENDING`]; the view is made read-only again at
//   the next asking about T or at the next frame, whichever comes first, and
//   T is stamped and told then (`Seen::Done`). Whoever made the view
//   read-only: an ordinary asking about the view's own memory (or about
//   another view of X, whose guards cover every view) guards it too, and
//   knows nothing of the table, so a page still in [`PENDING`] whose views
//   are all read-only is stamped then all the same ([`guard_views`],
//   [`look_again`]). It leaves the set only once stamped, and not if a view
//   was opened again meanwhile ([`settle`]).
// - [`Seen::Open`]: the view cannot be made read-only now (it rests open
//   after the title's last write, the kernel writes it, another holds its
//   claim). At an asking T counts as written (the copies take it again, as
//   the guards count a block they cannot cover); it stays in [`PENDING`], and
//   the texture pass is told of it once a frame until the view is guarded.
// What the guards' askings answer (`Seen::Done` for a view they found open
// and made read-only, `Seen::Open` for one they cannot) is stamped by the
// asking itself before it lets go of the guards' lock and the views' claims
// ([`note_stamped`], `crate::watch::guard_soft_aliases`): from then on another
// asking finds the view guarded and answers from the stamps alone.

/// Number of contiguous-region shards for [`STAMPS`]: each shard covers
/// `1 << STAMP_SHARD_SHIFT` (256) 64 KiB pages (16 MiB), eliminating global
/// `STAMPS.write()` lock convoys across refresh workers, submit, textures, and
/// DirectStorage while keeping typical single-buffer range queries within one
/// shard lock and strictly in ascending page order.
const STAMP_SHARDS: usize = 256;
const STAMP_SHARD_SHIFT: usize = 8;
/// Pages spanning one full rotation across all [`STAMP_SHARDS`] (`65_536`
/// 64 KiB pages = 4 GiB): ranges wider than this scan each shard at most once
/// instead of wrapping around and re-locking the same shards repeatedly.
const STAMP_FULL_CYCLE: usize = STAMP_SHARDS << STAMP_SHARD_SHIFT;

#[repr(align(64))]
struct StampShard(RwLock<std::collections::BTreeMap<usize, (u64, u64)>>);

impl StampShard {
    const fn new() -> Self {
        Self(RwLock::new(std::collections::BTreeMap::new()))
    }
}

/// The last change of each page the table shows, by the guards' askings
/// (`crate::watch`'s numbers) along with the diagnostic frame number of that
/// stamp: what [`writes`] and [`texture_pages`] answer with. A page has one
/// while the table shows it (unmapped or mapped by a fault, the guards and
/// the runtime's notes of a mapping answer for it). Leaf locks: nothing else
/// is taken while a shard lock is held, and at most one shard lock is held at
/// a time.
static STAMPS: [StampShard; STAMP_SHARDS] = [const { StampShard::new() }; STAMP_SHARDS];

#[inline]
fn stamp_shard_index(page: usize) -> usize {
    (page >> STAMP_SHARD_SHIFT) & (STAMP_SHARDS - 1)
}

/// How [`for_stamps_in`] decides whether a 256-page chunk can be skipped
/// without acquiring its shard read lock.
#[derive(Clone, Copy)]
enum StampScan {
    /// Never skip a chunk: always acquire the shard read lock (used by
    /// `writes`, `merge`, and `unchanged_since`, where the caller already knows
    /// the range involves the table or is testing `merge` directly).
    Locked,
    /// Skip chunks with no `STAMPED` bits set (fast path for `stamps_each` /
    /// `texture_pages`).
    StampedOnly,
}

/// Visits every stamped page `(page, stamp, frame)` in `[first, last)` in
/// strictly ascending page order, stopping early if `f` returns `false`.
fn for_stamps_in(
    first: usize,
    last: usize,
    scan: StampScan,
    mut f: impl FnMut(usize, u64, u64) -> bool,
) -> bool {
    if first >= last {
        return true;
    }
    let use_bits = bits_first();
    if matches!(scan, StampScan::StampedOnly) {
        if !ANY.load(Ordering::Acquire) {
            return true;
        }
        if use_bits && last - first <= BITS_MOST && !STAMPED.any_in(first, last) {
            return true;
        }
    }
    if last - first > STAMP_FULL_CYCLE {
        let mut all = Vec::new();
        for shard in &STAMPS {
            let stamps = shard.0.read().unwrap_or_else(|e| e.into_inner());
            all.extend(stamps.range(first..last).map(|(&page, &(stamp, frame))| (page, stamp, frame)));
        }
        all.sort_unstable_by_key(|&(page, _, _)| page);
        for (page, stamp, frame) in all {
            if !f(page, stamp, frame) {
                return false;
            }
        }
        return true;
    }
    let mut at = first;
    while at < last {
        let chunk_end = ((at >> STAMP_SHARD_SHIFT) + 1)
            .checked_shl(STAMP_SHARD_SHIFT as u32)
            .map_or(last, |next| next.min(last));
        let inspect = match scan {
            StampScan::Locked => true,
            StampScan::StampedOnly => !use_bits || STAMPED.any_in(at, chunk_end),
        };
        if inspect {
            let stamps = STAMPS[stamp_shard_index(at)].0.read().unwrap_or_else(|e| e.into_inner());
            for (&page, &(stamp, frame)) in stamps.range(at..chunk_end) {
                if !f(page, stamp, frame) {
                    return false;
                }
            }
        }
        at = chunk_end;
    }
    true
}

const PENDING_SHARDS: usize = 32;

/// Table pages (page numbers) another view of which was opened, or could not
/// be made read-only: looked at again once a frame ([`each_frame`]), whether
/// anyone asks about them or not. A texture shaders pick by index is filled
/// once, asking nothing (`texture.rs` `once`), and the title may write its
/// pool view for a long time after: this is what guards that view again and
/// tells the texture pass of what came through it. Each with the number of
/// its latest notice ([`NOTICES`]): a page leaves the set only if no view of
/// it was opened again since it was looked at ([`settle`]). Taken inside the
/// guards' lock (a fault opening a view tells of it here), never the other
/// way round.
static PENDING: [std::sync::Mutex<std::collections::BTreeMap<usize, u64>>; PENDING_SHARDS] =
    [const { std::sync::Mutex::new(std::collections::BTreeMap::new()) }; PENDING_SHARDS];
static PENDING_NONEMPTY: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

#[inline]
fn pending_shard_index(page: usize) -> usize {
    (page >> 8) & (PENDING_SHARDS - 1)
}

#[cfg(test)]
#[inline]
fn pending_shard(page: usize) -> &'static std::sync::Mutex<std::collections::BTreeMap<usize, u64>> {
    &PENDING[pending_shard_index(page)]
}

#[inline]
fn pending_shard_mask_for_range(first: usize, last: usize) -> u32 {
    if first >= last {
        return 0;
    }
    let mut b = first >> 8;
    let last_b = (last - 1) >> 8;
    if last_b - b >= PENDING_SHARDS - 1 {
        return u32::MAX;
    }
    let mut mask = 0u32;
    while b <= last_b {
        mask |= 1u32 << (b & (PENDING_SHARDS - 1));
        b += 1;
    }
    mask
}

/// Numbers the notices put into [`PENDING`].
static NOTICES: AtomicU64 = AtomicU64::new(0);

/// The longest range of a notice looked at for other addresses of its pages
/// ([`shown_with`]): the title's `fread` lengths are saturated products.
const NOTICE_MOST: usize = 4 << 30;

/// The table pages every other view of which was found guarded on their
/// behalf, and not opened since: an asking has nothing to look at in them
/// (`crate::watch::guard_soft_aliases`, [`crate::watch::soft_quiet`]).
///
/// The bit of table page T says: each other view of T's physical page is
/// read-only by our hand and noted aliased, or a table page itself
/// (`crate::watch`'s look with no lock finds nothing to do for T). It is set
/// by who looked, holding T's [`QUIET_LOCKS`] lock and finding it so once
/// more under it ([`note_quiet`]). What makes it untrue clears it, holding
/// that lock too, AFTER the view's bits are cleared and BEFORE the view can
/// be written:
/// - a view of the physical page is opened for writing ([`view_opened`], and
///   what opens views without it, [`guard_opened`]: the guards' `unguard`);
/// - a view of it is mapped or unmapped ([`crate::inplace`]'s census changes);
/// - T, or another table page of that physical page, is put in the table or
///   taken out of it ([`title_memory_soft`], [`title_memory_soft_mapped`]).
///
/// So a look that sets the bit and finds the guards as they were before the
/// clearing is undone by it, whichever came first, and a bit found set was
/// true at a moment before the opening the asker could not yet have seen: the
/// answer a look made then would have given. With the bits cleared first (the
/// view's read-only bits, `crate::watch`), then the quiet bit, then the write
/// possible, an asker that reads it set after the write could happen reads
/// it cleared.
static QUIET: Bits = Bits::new();
/// Held while a table page's [`QUIET`] bit is set or cleared (leaf locks:
/// nothing else is taken with one held but the census's shared lock before
/// it, [`crate::inplace::ViewsCursor`]); by page number.
/// Monotonic epoch bumped whenever any page clears its `SOFT` bit, paired with an
/// active-clear counter so `watch::note_quiet` verification can prove in O(1)
/// that no peer transitioned out of `SOFT` during or since the census peer scan.
#[repr(align(64))]
struct SoftClearTracker {
    epoch: AtomicU64,
    active: std::sync::atomic::AtomicU32,
}

static SOFT_CLEAR: SoftClearTracker = SoftClearTracker {
    epoch: AtomicU64::new(0),
    active: std::sync::atomic::AtomicU32::new(0),
};

struct SoftClearScope(bool);

impl SoftClearScope {
    #[inline]
    fn begin() -> Self {
        SOFT_CLEAR.active.fetch_add(1, Ordering::SeqCst);
        Self(false)
    }

    #[inline]
    fn note_cleared(&mut self, cleared: bool) {
        self.0 |= cleared;
    }
}

impl Drop for SoftClearScope {
    #[inline]
    fn drop(&mut self) {
        if self.0 {
            SOFT_CLEAR.epoch.fetch_add(1, Ordering::SeqCst);
        }
        SOFT_CLEAR.active.fetch_sub(1, Ordering::SeqCst);
    }
}

#[inline]
pub(crate) fn soft_clear_epoch() -> u64 {
    SOFT_CLEAR.epoch.load(Ordering::SeqCst)
}

#[inline]
pub(crate) fn soft_clear_unchanged(before: u64) -> bool {
    SOFT_CLEAR.active.load(Ordering::SeqCst) == 0
        && SOFT_CLEAR.epoch.load(Ordering::SeqCst) == before
}

#[inline]
pub(crate) fn any_soft() -> bool {
    ANY.load(Ordering::Acquire)
}

const QUIET_STRIPES: usize = 256;

#[repr(align(64))]
struct QuietStripe {
    lock: std::sync::Mutex<()>,
    active_note: std::sync::atomic::AtomicU32,
}

/// Held while a table page's [`QUIET`] bit is set or cleared (leaf locks:
/// nothing else is taken with one held but the census's shared lock before
/// it, [`crate::inplace::ViewsCursor`]); by page number across 256
/// cache-line-padded stripes.
static QUIET_LOCKS: [QuietStripe; QUIET_STRIPES] = [const {
    QuietStripe {
        lock: std::sync::Mutex::new(()),
        active_note: std::sync::atomic::AtomicU32::new(0),
    }
}; QUIET_STRIPES];

fn quiet_lock(page: usize) -> std::sync::MutexGuard<'static, ()> {
    QUIET_LOCKS[page & (QUIET_STRIPES - 1)]
        .lock
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

/// The table's bits of 64 pages, and the quiet bits among them
/// (`crate::watch`'s look by words).
pub(crate) fn table_word(word: usize) -> u64 {
    SOFT.word(word)
}

/// See [`table_word`].
pub(crate) fn quiet_word(word: usize) -> u64 {
    QUIET.word(word)
}

/// Table page `page` (a page number) was found to have every other view
/// guarded; `still` says so again, under the page's lock: noted quiet.
pub(crate) fn note_quiet(page: usize, still: impl FnOnce() -> bool) {
    struct ActiveNoteGuard(usize);
    impl Drop for ActiveNoteGuard {
        fn drop(&mut self) {
            QUIET_LOCKS[self.0].active_note.fetch_sub(1, Ordering::Release);
        }
    }
    let stripe = page & (QUIET_STRIPES - 1);
    QUIET_LOCKS[stripe].active_note.fetch_add(1, Ordering::SeqCst);
    let _active = ActiveNoteGuard(stripe);
    let _lock = QUIET_LOCKS[stripe].lock.lock().unwrap_or_else(|e| e.into_inner());
    if SOFT.get(page) && still() {
        QUIET.set(page, true);
    }
}

/// Batched [`note_quiet`] acquiring each touched `QUIET_LOCKS[stripe]` once
/// per non-empty stripe rather than locking and fencing on every page.
pub(crate) fn note_quiet_batch<T>(items: &[(usize, T)], mut still: impl FnMut(&T) -> bool) {
    if items.is_empty() {
        return;
    }
    if items.len() <= 8 {
        for (page, ctx) in items {
            note_quiet(*page, || still(ctx));
        }
        return;
    }
    struct ActiveNoteGuard(usize);
    impl Drop for ActiveNoteGuard {
        fn drop(&mut self) {
            QUIET_LOCKS[self.0].active_note.fetch_sub(1, Ordering::Release);
        }
    }
    const WORDS: usize = QUIET_STRIPES / 64;
    thread_local! {
        static NOTE_BUCKETS: std::cell::RefCell<(Box<[Vec<usize>; QUIET_STRIPES]>, bool)> =
            std::cell::RefCell::new((Box::new(std::array::from_fn(|_| Vec::new())), false));
    }
    NOTE_BUCKETS.with_borrow_mut(|(buckets, dirty)| {
        if *dirty {
            for b in buckets.iter_mut() {
                b.clear();
            }
        }
        *dirty = true;
        let mut touched = [0u64; WORDS];
        for (idx, (page, _)) in items.iter().enumerate() {
            let stripe = page & (QUIET_STRIPES - 1);
            buckets[stripe].push(idx);
            touched[stripe >> 6] |= 1u64 << (stripe & 63);
        }
        for (w, mut bits) in touched.into_iter().enumerate() {
            while bits != 0 {
                let bit = bits.trailing_zeros() as usize;
                bits &= bits - 1;
                let stripe = (w << 6) | bit;
                let bucket = &mut buckets[stripe];
                QUIET_LOCKS[stripe].active_note.fetch_add(1, Ordering::SeqCst);
                let _active = ActiveNoteGuard(stripe);
                let _lock = QUIET_LOCKS[stripe].lock.lock().unwrap_or_else(|e| e.into_inner());
                for &idx in bucket.iter() {
                    let (page, ref ctx) = items[idx];
                    if SOFT.get(page) && still(ctx) {
                        QUIET.set(page, true);
                    }
                }
                bucket.clear();
                if bucket.capacity() > 512 {
                    bucket.shrink_to(512);
                }
            }
        }
        *dirty = false;
    });
}

/// `page`'s (a page number) other addresses changed (the census,
/// `crate::inplace`): not quiet any more, if the table shows it. (A page the
/// table does not show has no use of the bit, and gets it cleared when it
/// is put in the table: [`title_memory_soft`].)
#[allow(dead_code)]
pub(crate) fn quiet_lost_of(page: usize) {
    // What the caller changed is seen before the table's bit is read: a
    // look that finds the page in the table after this finds the change too.
    std::sync::atomic::fence(Ordering::SeqCst);
    if SOFT.get(page) {
        quiet_lost(&[page]);
    }
}

fn clear_quiet_batched(pages: &[usize], only_if_soft: bool) {
    if pages.is_empty() {
        return;
    }
    std::sync::atomic::fence(Ordering::SeqCst);
    if pages.len() <= 8 {
        let mut cleared = false;
        for &page in pages {
            let stripe = page & (QUIET_STRIPES - 1);
            if (!only_if_soft || SOFT.get(page))
                && (QUIET_LOCKS[stripe].active_note.load(Ordering::SeqCst) != 0 || QUIET.get(page))
            {
                let _lock = quiet_lock(page);
                cleared |= QUIET.clear_bit_release(page);
            }
        }
        if cleared {
            std::sync::atomic::fence(Ordering::SeqCst);
        }
        return;
    }
    const WORDS: usize = QUIET_STRIPES / 64;
    thread_local! {
        static STRIPE_BUCKETS: std::cell::RefCell<(Box<[Vec<usize>; QUIET_STRIPES]>, bool)> =
            std::cell::RefCell::new((Box::new(std::array::from_fn(|_| Vec::new())), false));
    }
    let cleared = STRIPE_BUCKETS.with_borrow_mut(|(buckets, dirty)| {
        if *dirty {
            for bucket in buckets.iter_mut() {
                bucket.clear();
            }
        }
        *dirty = true;
        let mut touched = [0u64; WORDS];
        for &page in pages {
            if !only_if_soft || SOFT.get(page) {
                let stripe = page & (QUIET_STRIPES - 1);
                buckets[stripe].push(page);
                touched[stripe >> 6] |= 1u64 << (stripe & 63);
            }
        }
        let mut any_cleared = false;
        for (w, mut bits) in touched.into_iter().enumerate() {
            while bits != 0 {
                let bit = bits.trailing_zeros() as usize;
                bits &= bits - 1;
                let stripe = (w << 6) | bit;
                let bucket = &mut buckets[stripe];
                let need_lock = QUIET_LOCKS[stripe].active_note.load(Ordering::Acquire) != 0
                    || bucket.iter().any(|&p| QUIET.get(p));
                if need_lock {
                    let _lock = QUIET_LOCKS[stripe].lock.lock().unwrap_or_else(|e| e.into_inner());
                    for &page in bucket.iter() {
                        any_cleared |= QUIET.clear_bit_release(page);
                    }
                }
                bucket.clear();
                if bucket.capacity() > 512 {
                    bucket.shrink_to(512);
                }
            }
        }
        *dirty = false;
        any_cleared
    });
    if cleared {
        std::sync::atomic::fence(Ordering::SeqCst);
    }
}

/// Table pages (page numbers) whose bit must go ([`QUIET`]).
pub(crate) fn quiet_lost(pages: &[usize]) {
    clear_quiet_batched(pages, false);
}

/// Clears [`QUIET`] for any page in `pages` currently shown by the soft table,
/// using a single leading `SeqCst` fence for the batch.
pub(crate) fn quiet_lost_if_soft(pages: &[usize]) {
    clear_quiet_batched(pages, true);
}

/// The guards opened view block `block`, which other views' guards counted
/// on (noted aliased), with no write of the title's: a view of its physical
/// page was mapped (`crate::watch`'s `views_mapped`), so it is writable
/// until the next asking. What is written through it meanwhile faults on
/// nothing, and an asking about the block's own memory may guard it again
/// first, knowing nothing of the table: [`Seen::Opening`], as for any view
/// opened (before, the table's pages were looked at only if they were asked
/// about before that guard: a write lost, found by the stress test
/// `no_write_through_views_that_come_and_go_is_lost`).
pub(crate) fn guard_opened(block: usize) {
    view_opened(block * PAGE, PAGE);
}

/// Since the last asking ([`soft_counts`]): pages read and written through
/// the table by us, faults handled, table pages noted done by a write told
/// or done at another address of their physical pages ([`bytes_changed`]),
/// table pages noted opening (another view of theirs opened for writing,
/// [`view_opened`]), and pages put in the table that lie in memory only the
/// GPU uses (`crate::watch::gpu_only`).
static COUNTS: [AtomicU64; 6] = [const { AtomicU64::new(0) }; 6];

/// For the runtime's line: see [`COUNTS`]; since the last call.
pub fn soft_counts() -> [u64; 6] {
    std::array::from_fn(|i| COUNTS[i].swap(0, Ordering::Relaxed))
}

/// How a change of table pages was seen ([`note`]).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Seen {
    /// Complete: the bytes are there.
    Done,
    /// Another view of their pages was opened for writing.
    Opening,
    /// Another view of their pages cannot be made read-only now.
    Open,
}

/// The one way in: table `pages` (page numbers, in order) changed as `seen`
/// says (see the comment above [`STAMPS`]).
fn note(pages: &[usize], seen: Seen) {
    note_as(pages, seen, false);
}

/// [`note`] of pages the guards' asking stamped already, before it let go of
/// the guards (see the comment above [`STAMPS`]): all of it but the stamp.
fn note_stamped(pages: &[usize], seen: Seen) {
    note_as(pages, seen, true);
}

fn note_as(pages: &[usize], seen: Seen, stamped: bool) {
    if pages.is_empty() {
        return;
    }
    crate::finals::end_pages(pages, PAGE);
    match seen {
        Seen::Done => {
            if !stamped {
                stamp(pages);
            }
            tell_textures(pages);
        }
        Seen::Opening => pending(pages),
        Seen::Open => {
            if !stamped {
                stamp(pages);
            }
            pending(pages);
        }
    }
}

/// Stamps `pages` (page numbers) changed as of now. A stamp only grows: two
/// threads stamping the same page take their numbers and the lock in either
/// order, and the older number put in last would hide the newer one from an
/// asking that took its own number between the two (it would find nothing
/// new of a page written before it).
///
/// The number is taken holding the lock: an asker takes its own and then
/// reads the stamps ([`writes`]), so it has either a lower number (a later
/// asking finds the stamp newer) or a higher one, and then waited for this
/// lock before it read them. Taken before the lock, the number could be
/// lower than that of an asker who had read the stamps already: the change
/// would never be newer than that asking.
fn stamp(pages: &[usize]) {
    if pages.is_empty() {
        return;
    }
    let frame = crate::frame::current();
    let first_shard = stamp_shard_index(pages[0]);
    if pages.iter().all(|&p| stamp_shard_index(p) == first_shard) {
        let mut stamps = STAMPS[first_shard].0.write().unwrap_or_else(|e| e.into_inner());
        let _changed = STAMPED.set_sorted_iter_no_fence(pages.iter().copied(), true);
        let now = crate::watch::next_asking();
        // The bound before the stamps it bounds ([`newest_in`] / [`newest_within`]).
        let mut prev_chunk = usize::MAX;
        for &page in pages {
            raise_stamp_newest_page(page, now);
            let chunk = page >> STAMP_NEWEST_CHUNK_SHIFT;
            if chunk != prev_chunk {
                prev_chunk = chunk;
                raise_stamp_newest_chunk(chunk, now);
            }
        }
        for &page in pages {
            let at = stamps.entry(page).or_insert((now, frame));
            at.0 = at.0.max(now);
            at.1 = at.1.max(frame);
        }
        return;
    }
    let mut by_shard: Vec<(usize, usize)> = pages.iter().map(|&p| (stamp_shard_index(p), p)).collect();
    by_shard.sort_unstable();
    let mut i = 0;
    while i < by_shard.len() {
        let shard = by_shard[i].0;
        let mut end = i + 1;
        while end < by_shard.len() && by_shard[end].0 == shard {
            end += 1;
        }
        let mut stamps = STAMPS[shard].0.write().unwrap_or_else(|e| e.into_inner());
        let _changed = STAMPED.set_sorted_iter_no_fence(by_shard[i..end].iter().map(|&(_, page)| page), true);
        let now = crate::watch::next_asking();
        let mut prev_chunk = usize::MAX;
        for &(_, page) in &by_shard[i..end] {
            raise_stamp_newest_page(page, now);
            let chunk = page >> STAMP_NEWEST_CHUNK_SHIFT;
            if chunk != prev_chunk {
                prev_chunk = chunk;
                raise_stamp_newest_chunk(chunk, now);
            }
        }
        for &(_, page) in &by_shard[i..end] {
            let at = stamps.entry(page).or_insert((now, frame));
            at.0 = at.0.max(now);
            at.1 = at.1.max(frame);
        }
        i = end;
    }
}

/// [`stamp`], for the guards' askings, which stamp the table pages they
/// answer before they let go of the guards' lock
/// (`crate::watch::guard_soft_aliases`); [`guard_views`] and [`look_again`]
/// then note them as stamped ([`note_stamped`]).
pub(crate) fn stamp_now(pages: &[usize]) {
    stamp(pages);
}

/// Textures placed in the table's `pages` (page numbers, in order) that
/// shaders pick by index are due again from the next frame
/// (`crate::descriptor::host::remapped`, as for a mapping or a write the
/// runtime tells at the address). The texture pass learns of changes only by
/// such notices, and those the guards and the runtime give reach the address
/// written, never the table's. (`page_written` makes nothing due unless
/// `VICTORY_PAGE_WRITES` asks for it.)
fn tell_textures(pages: &[usize]) {
    #[cfg(test)]
    TOLD.lock()
        .unwrap_or_else(|e| e.into_inner())
        .extend(pages.iter().copied());
    let mut runs: Vec<(usize, usize)> = Vec::new();
    let mut run: Option<(usize, usize)> = None;
    for &page in pages {
        match run {
            Some((first, last)) if last == page => run = Some((first, page + 1)),
            _ => {
                if let Some((first, last)) = run {
                    runs.push((first * PAGE, (last - first) * PAGE));
                }
                run = Some((page, page + 1));
            }
        }
    }
    if let Some((first, last)) = run {
        runs.push((first * PAGE, (last - first) * PAGE));
    }
    if !runs.is_empty() {
        crate::descriptor::host::remapped_batch(&runs);
    }
}

/// The pages told to the texture pass, for the tests.
#[cfg(test)]
static TOLD: std::sync::Mutex<Vec<usize>> = std::sync::Mutex::new(Vec::new());

fn pending(pages: &[usize]) {
    if pages.is_empty() {
        return;
    }
    if let &[page] = pages {
        let shard = pending_shard_index(page);
        let mut set = PENDING[shard].lock().unwrap_or_else(|e| e.into_inner());
        set.insert(page, NOTICES.fetch_add(1, Ordering::Relaxed) + 1);
        WAITING.set(page, true);
        PENDING_NONEMPTY.fetch_or(1u32 << shard, Ordering::Release);
        return;
    }
    let mut by_shard: Vec<(usize, usize)> = pages
        .iter()
        .map(|&page| (pending_shard_index(page), page))
        .collect();
    by_shard.sort_unstable();
    let mut i = 0;
    while i < by_shard.len() {
        let shard = by_shard[i].0;
        let mut end = i + 1;
        while end < by_shard.len() && by_shard[end].0 == shard {
            end += 1;
        }
        let base_notice = NOTICES.fetch_add((end - i) as u64, Ordering::Relaxed);
        let mut set = PENDING[shard].lock().unwrap_or_else(|e| e.into_inner());
        for (offset, &(_, page)) in by_shard[i..end].iter().enumerate() {
            set.insert(page, base_notice + offset as u64 + 1);
            WAITING.set(page, true);
        }
        PENDING_NONEMPTY.fetch_or(1u32 << shard, Ordering::Release);
        i = end;
    }
}

/// The [`PENDING`] pages of pages `[first, last)` as they are now, each with
/// its latest notice. Taken before their views are guarded: a view opened
/// again after this keeps its page in the set ([`settle`]).
fn waiting(first: usize, last: usize) -> Vec<(usize, u64)> {
    if first >= last {
        return Vec::new();
    }
    // (Set and cleared with the lock held, with the page itself: none set is
    // what the set held at some moment, as a look under the lock would be.)
    if last - first <= BITS_MOST && bits_first() && !WAITING.any_in(first, last) {
        return Vec::new();
    }
    if last - first == 1 {
        let shard = pending_shard_index(first);
        if (PENDING_NONEMPTY.load(Ordering::Acquire) & (1u32 << shard)) == 0 {
            return Vec::new();
        }
        let set = PENDING[shard].lock().unwrap_or_else(|e| e.into_inner());
        return set.get(&first).map(|&n| vec![(first, n)]).unwrap_or_default();
    }
    let nonempty = PENDING_NONEMPTY.load(Ordering::Acquire);
    let mut mask = pending_shard_mask_for_range(first, last) & nonempty;
    if mask == 0 {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut contributing_shards = 0usize;
    while mask != 0 {
        let shard = mask.trailing_zeros() as usize;
        mask &= mask - 1;
        let before = out.len();
        let set = PENDING[shard].lock().unwrap_or_else(|e| e.into_inner());
        if !set.is_empty() {
            out.extend(set.range(first..last).map(|(&page, &n)| (page, n)));
        }
        drop(set);
        if out.len() > before {
            contributing_shards += 1;
        }
    }
    if contributing_shards > 1 {
        out.sort_unstable_by_key(|&(page, _)| page);
    }
    out
}

/// Batched [`waiting`] acquiring touched [`PENDING`] shards once across non-empty page ranges.
fn waiting_ranges(ranges: &[(usize, usize)]) -> Vec<(usize, u64)> {
    let nonempty = PENDING_NONEMPTY.load(Ordering::Acquire);
    if nonempty == 0 {
        return Vec::new();
    }
    let mut need_lock: Vec<(usize, usize, u32)> = Vec::new();
    let check_bits = bits_first();
    let mut mask = 0u32;
    for &(first, last) in ranges {
        if first >= last {
            continue;
        }
        if last - first <= BITS_MOST && check_bits && !WAITING.any_in(first, last) {
            continue;
        }
        let r_mask = pending_shard_mask_for_range(first, last) & nonempty;
        if r_mask == 0 {
            continue;
        }
        mask |= r_mask;
        need_lock.push((first, last, r_mask));
    }
    if mask == 0 || need_lock.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut contributing_shards = 0usize;
    while mask != 0 {
        let shard = mask.trailing_zeros() as usize;
        let shard_bit = 1u32 << shard;
        mask &= mask - 1;
        let before = out.len();
        let set = PENDING[shard].lock().unwrap_or_else(|e| e.into_inner());
        if !set.is_empty() {
            for &(first, last, r_mask) in &need_lock {
                if (r_mask & shard_bit) != 0 {
                    out.extend(set.range(first..last).map(|(&page, &n)| (page, n)));
                }
            }
        }
        drop(set);
        if out.len() > before {
            contributing_shards += 1;
        }
    }
    if (contributing_shards > 1 || need_lock.len() > 1) && out.len() > 1 {
        out.sort_unstable_by_key(|&(page, _)| page);
    }
    out
}

/// Of `waiting` (as [`waiting`] gave them, and stamped since), those `keep`
/// does not hold leave [`PENDING`], but a page with a newer notice (a view
/// of it opened again after the look) stays.
fn settle(waiting: &[(usize, u64)], keep: impl Fn(usize) -> bool) {
    if waiting.is_empty() {
        return;
    }
    if let &[(page, n)] = waiting {
        if keep(page) {
            return;
        }
        let shard = pending_shard_index(page);
        let mut set = PENDING[shard].lock().unwrap_or_else(|e| e.into_inner());
        if set.get(&page) == Some(&n) {
            set.remove(&page);
            WAITING.set(page, false);
            if set.is_empty() {
                PENDING_NONEMPTY.fetch_and(!(1u32 << shard), Ordering::Release);
            }
        }
        return;
    }
    let mut to_settle: Vec<(usize, usize, u64)> = Vec::new();
    for &(page, n) in waiting {
        if !keep(page) {
            to_settle.push((pending_shard_index(page), page, n));
        }
    }
    if to_settle.is_empty() {
        return;
    }
    to_settle.sort_unstable_by_key(|&(shard, page, _)| (shard, page));
    let mut i = 0;
    while i < to_settle.len() {
        let shard = to_settle[i].0;
        let mut end = i + 1;
        while end < to_settle.len() && to_settle[end].0 == shard {
            end += 1;
        }
        let mut set = PENDING[shard].lock().unwrap_or_else(|e| e.into_inner());
        for &(_, page, n) in &to_settle[i..end] {
            if set.get(&page) == Some(&n) {
                set.remove(&page);
                WAITING.set(page, false);
            }
        }
        if set.is_empty() {
            PENDING_NONEMPTY.fetch_and(!(1u32 << shard), Ordering::Release);
        }
        i = end;
    }
}

#[cfg(test)]
fn clear_pending_page_for_test(page: usize) {
    let shard = pending_shard_index(page);
    let mut set = PENDING[shard].lock().unwrap_or_else(|e| e.into_inner());
    set.remove(&page);
    WAITING.set(page, false);
    if set.is_empty() {
        PENDING_NONEMPTY.fetch_and(!(1u32 << shard), Ordering::Release);
    }
}

fn any_stamped_in_sorted(mut pages: impl Iterator<Item = usize>) -> bool {
    let Some(mut first) = pages.next() else {
        return false;
    };
    loop {
        let word = first / 64;
        let mut mask = 1u64 << (first % 64);
        let mut next_word_page = None;
        for p in pages.by_ref() {
            if p / 64 == word {
                mask |= 1u64 << (p % 64);
            } else {
                next_word_page = Some(p);
                break;
            }
        }
        if STAMPED.word(word) & mask != 0 {
            return true;
        }
        match next_word_page {
            Some(p) => first = p,
            None => return false,
        }
    }
}

/// The pages of `pages` (sorted, deduplicated page numbers) are not the table's
/// any more: their stamps go in one batched lock acquisition.
fn unstamp_pages(pages: &[usize]) {
    if pages.is_empty() || !ANY.load(Ordering::Acquire) {
        return;
    }
    let mut removed_pages = Vec::new();
    let mut any_changed = false;
    let wrap = pages
        .last()
        .zip(pages.first())
        .is_some_and(|(&hi, &lo)| hi - lo >= STAMP_FULL_CYCLE);
    if !wrap {
        let mut i = 0;
        while i < pages.len() {
            let shard = stamp_shard_index(pages[i]);
            let mut j = i + 1;
            while j < pages.len() && stamp_shard_index(pages[j]) == shard {
                j += 1;
            }
            if !any_stamped_in_sorted(pages[i..j].iter().copied()) {
                i = j;
                continue;
            }
            let mut stamps = STAMPS[shard].0.write().unwrap_or_else(|e| e.into_inner());
            removed_pages.clear();
            for &page in &pages[i..j] {
                if stamps.remove(&page).is_some() {
                    removed_pages.push(page);
                }
            }
            if !removed_pages.is_empty() {
                any_changed |= STAMPED.set_sorted_iter_no_fence(removed_pages.iter().copied(), false);
            }
            i = j;
        }
    } else {
        let mut by_shard: Vec<(usize, usize)> = pages.iter().map(|&p| (stamp_shard_index(p), p)).collect();
        by_shard.sort_unstable();
        let mut i = 0;
        while i < by_shard.len() {
            let shard = by_shard[i].0;
            let mut j = i + 1;
            while j < by_shard.len() && by_shard[j].0 == shard {
                j += 1;
            }
            if !any_stamped_in_sorted(by_shard[i..j].iter().map(|&(_, p)| p)) {
                i = j;
                continue;
            }
            let mut stamps = STAMPS[shard].0.write().unwrap_or_else(|e| e.into_inner());
            removed_pages.clear();
            for &(_, page) in &by_shard[i..j] {
                if stamps.remove(&page).is_some() {
                    removed_pages.push(page);
                }
            }
            if !removed_pages.is_empty() {
                any_changed |= STAMPED.set_sorted_iter_no_fence(removed_pages.iter().copied(), false);
            }
            i = j;
        }
    }
    if any_changed {
        std::sync::atomic::fence(Ordering::SeqCst);
    }
}

/// Coalesces sorted page numbers into contiguous `(byte_start, byte_len)` runs.
fn page_runs(pages: &[usize]) -> Vec<(usize, usize)> {
    let mut out: Vec<(usize, usize)> = Vec::new();
    for &page in pages {
        match out.last_mut() {
            Some((start, count)) if *start + *count == page => *count += 1,
            _ => out.push((page, 1)),
        }
    }
    out.into_iter().map(|(first, count)| (first * PAGE, count * PAGE)).collect()
}

/// Lock-free query of whether 64 KiB page `page` is currently marked as soft-mapped.
#[inline]
pub(crate) fn is_soft_page(page: usize) -> bool {
    ANY.load(Ordering::Acquire) && SOFT.get(page)
}

/// Lock-free clear of `at`'s soft-table bit for use while the runtime holds its
/// table write lock, paired with [`title_memory_soft_batch`] immediately after
/// releasing the table lock so GPU-side locks (`STAMPS`, `FINALS`, descriptors)
/// are never acquired under the table write lock.
pub fn title_memory_soft_clear_bit(at: usize) {
    let mut clear = SoftClearScope::begin();
    clear.note_cleared(SOFT.clear_was_seq_cst(at / PAGE));
}

fn collect_sorted_unique_pages(addrs: &[usize]) -> Vec<usize> {
    let mut pages: Vec<usize> = addrs.iter().map(|&at| at / PAGE).collect();
    if !pages.windows(2).all(|w| w[0] < w[1]) {
        pages.sort_unstable();
        pages.dedup();
    }
    pages
}

/// Batched version of [`title_memory_soft_clear_bit`] for 64 KiB page-aligned
/// addresses, clearing all `SOFT` bits under a single [`SoftClearScope`] and a
/// single `SeqCst` fence instead of 5 `SeqCst` atomic RMWs per page.
pub fn title_memory_soft_clear_bits_batch(addrs: &[usize]) {
    if addrs.is_empty() {
        return;
    }
    let pages = collect_sorted_unique_pages(addrs);
    let mut clear = SoftClearScope::begin();
    if SOFT.set_sorted_iter_no_fence(pages.iter().copied(), false) {
        std::sync::atomic::fence(Ordering::SeqCst);
        clear.note_cleared(true);
    }
}

/// Batched version of [`title_memory_soft`] for 64 KiB page-aligned addresses
/// `removed` (transitions to non-soft) and `added` (transitions to soft).
/// Processes `removed` before `added` so an address present in both preserves
/// exact `(at, false)` then `(at, true)` semantics while taking each GPU-side
/// lock (`STAMPS`, `STAMP_FRAMES`, `FINALS`, descriptor remap) once per batch.
pub fn title_memory_soft_batch(removed: &[usize], added: &[usize]) {
    title_memory_soft_batch_impl(removed, added, false, false);
}

/// Variant of [`title_memory_soft_batch`] for callers that immediately follow
/// with [`crate::watch::title_memory_soft_remapped_batch`] under `Remapping`,
/// omitting the duplicate `shown_with_batch` and `note_other_pages_batch` work.
pub fn title_memory_soft_batch_for_remap(removed: &[usize], added: &[usize]) {
    title_memory_soft_batch_impl(removed, added, true, false);
}

/// Variant of [`title_memory_soft_batch_for_remap`] for callers that already
/// cleared `SOFT` bits for `removed` via [`title_memory_soft_clear_bits_batch`].
pub fn title_memory_soft_batch_for_remap_cleared(removed: &[usize], added: &[usize]) {
    title_memory_soft_batch_impl(removed, added, true, true);
}

fn title_memory_soft_batch_impl(
    removed: &[usize],
    added: &[usize],
    remapped_follows: bool,
    bits_already_cleared: bool,
) {
    if !removed.is_empty() {
        let rem_pages = collect_sorted_unique_pages(removed);
        if !bits_already_cleared {
            let mut clear = SoftClearScope::begin();
            if SOFT.set_sorted_iter_no_fence(rem_pages.iter().copied(), false) {
                std::sync::atomic::fence(Ordering::SeqCst);
                clear.note_cleared(true);
            }
        }
        quiet_lost(&rem_pages);
        if !remapped_follows {
            let rem_runs = page_runs(&rem_pages);
            quiet_lost(&shown_with_batch(&rem_runs));
            crate::watch::note_other_pages_batch(&rem_runs);
        }
        unstamp_pages(&rem_pages);
    }
    if !added.is_empty() {
        ANY.store(true, Ordering::Release);
        let add_pages = collect_sorted_unique_pages(added);
        if !remapped_follows {
            quiet_lost(&add_pages);
        }
        SOFT.set_sorted_pages(&add_pages, true);
        if !remapped_follows || crate::watch::gpu_only_active() || cfg!(feature = "diagnostics") {
            let add_runs = page_runs(&add_pages);
            if !remapped_follows {
                crate::watch::note_other_pages_batch(&add_runs);
            }
            for &(at, bytes) in &add_runs {
                if crate::watch::gpu_only(at, at.saturating_add(bytes)) {
                    COUNTS[5].fetch_add((bytes / PAGE) as u64, Ordering::Relaxed);
                }
                #[cfg(feature = "diagnostics")]
                crate::late::mapped(at, bytes);
            }
        }
        if !remapped_follows {
            note(&add_pages, Seen::Done);
        }
    }
}

/// The pages of `[at, at + len)` are not the table's any more: their stamps
/// go (the guards and the runtime's notes of the mapping answer for them).
fn unstamp(at: usize, len: usize) {
    if !ANY.load(Ordering::Acquire) || len == 0 {
        return;
    }
    let (first, last) = (at / PAGE, at.saturating_add(len).div_ceil(PAGE));
    if first >= last {
        return;
    }
    let use_bits = bits_first();
    if use_bits && last - first <= BITS_MOST && !STAMPED.any_in(first, last) {
        return;
    }
    if last - first > STAMP_FULL_CYCLE {
        for shard in &STAMPS {
            let mut stamps = shard.0.write().unwrap_or_else(|e| e.into_inner());
            let pages: Vec<usize> = stamps.range(first..last).map(|(&page, _)| page).collect();
            for page in pages {
                stamps.remove(&page);
                STAMPED.set(page, false);
            }
        }
        return;
    }
    let mut cur = first;
    while cur < last {
        let chunk_end = ((cur >> STAMP_SHARD_SHIFT) + 1)
            .checked_shl(STAMP_SHARD_SHIFT as u32)
            .map_or(last, |next| next.min(last));
        if !use_bits || STAMPED.any_in(cur, chunk_end) {
            let mut stamps = STAMPS[stamp_shard_index(cur)].0.write().unwrap_or_else(|e| e.into_inner());
            let pages: Vec<usize> = stamps.range(cur..chunk_end).map(|(&page, _)| page).collect();
            for page in pages {
                stamps.remove(&page);
                STAMPED.set(page, false);
            }
        }
        cur = chunk_end;
    }
}

/// The table's pages that show the physical pages of `[at, at + len)`: those
/// of the range itself, and those at other addresses (the runtime's census,
/// `crate::inplace`, however many views show a page), in order.
fn shown_with(at: usize, len: usize) -> Vec<usize> {
    if !ANY.load(Ordering::Acquire) || len == 0 {
        return Vec::new();
    }
    let end = at.saturating_add(len.min(NOTICE_MOST));
    let mut pages: Vec<usize> = (at / PAGE..end.div_ceil(PAGE))
        .filter(|&page| SOFT.get(page))
        .collect();
    pages.extend(
        crate::inplace::shown_elsewhere_up_to(at, end, usize::MAX)
            .into_iter()
            .flat_map(|(_, others)| others)
            .map(|other| other / PAGE)
            .filter(|&page| SOFT.get(page)),
    );
    pages.sort_unstable();
    pages.dedup();
    pages
}

/// Batched [`shown_with`] across `(at, bytes)` runs under a single `VIEWS` lock.
fn shown_with_batch(runs: &[(usize, usize)]) -> Vec<usize> {
    if !ANY.load(Ordering::Acquire) || runs.is_empty() {
        return Vec::new();
    }
    let mut clamped: Vec<(usize, usize)> = Vec::with_capacity(runs.len());
    let mut pages: Vec<usize> = Vec::new();
    for &(at, len) in runs {
        if len == 0 {
            continue;
        }
        let capped = len.min(NOTICE_MOST);
        let end = at.saturating_add(capped);
        for page in at / PAGE..end.div_ceil(PAGE) {
            if SOFT.get(page) {
                pages.push(page);
            }
        }
        clamped.push((at, capped));
    }
    if !clamped.is_empty() {
        pages.extend(
            crate::inplace::shown_elsewhere_batch(&clamped)
                .into_iter()
                .map(|other| other / PAGE)
                .filter(|&page| SOFT.get(page)),
        );
    }
    pages.sort_unstable();
    pages.dedup();
    pages
}

/// The runtime's table shows `[at, at + len)` (whole pages) from now on
/// (`soft`), with new contents (a change of mapping: [`Seen::Done`]), or no
/// longer (unmapped, or mapped by a fault: ordinary memory again).
pub fn title_memory_soft(at: usize, len: usize, soft: bool) {
    if len == 0 {
        return;
    }
    if soft {
        ANY.store(true, Ordering::Release);
    }
    // The bits of these pages go before they are the table's ([`QUIET`]: who
    // looks at one sets its bit only if the table shows it), and once they
    // are not, those of the pages that show the same physical pages (a table
    // page counts as guarded for them) go as well.
    let range = || (at / PAGE..at.saturating_add(len).div_ceil(PAGE)).collect::<Vec<_>>();
    if soft {
        quiet_lost(&range());
    }
    if !soft {
        let mut clear = SoftClearScope::begin();
        let mut cleared = false;
        for page in at / PAGE..at.saturating_add(len).div_ceil(PAGE) {
            cleared |= SOFT.clear_was_seq_cst(page);
        }
        clear.note_cleared(cleared);
    } else {
        for page in at / PAGE..at.saturating_add(len).div_ceil(PAGE) {
            SOFT.set(page, true);
        }
    }
    if !soft {
        quiet_lost(&range());
        quiet_lost(&shown_with(at, len));
    }
    // (Another page, or none, is there now: no write of anybody's says so.)
    crate::watch::note_other_pages(at, len);
    if !soft {
        unstamp(at, len);
        return;
    }
    if crate::watch::gpu_only(at, at.saturating_add(len)) {
        COUNTS[5].fetch_add(len.div_ceil(PAGE) as u64, Ordering::Relaxed);
    }
    let pages: Vec<usize> = (at / PAGE..at.saturating_add(len).div_ceil(PAGE)).collect();
    #[cfg(feature = "diagnostics")]
    crate::late::mapped(at, len);
    note(&pages, Seen::Done);
}

/// The pages whose views leave ([`title_memory_leaving`]), and how many.
static LEAVING: Bits = Bits::new();
static LEAVES: AtomicUsize = AtomicUsize::new(0);

/// The title unmapped the page at `at`, and the view that is still there is
/// to be unmapped beside it (`leaves`), or is gone now. Told with the change of
/// mapping held (`crate::watch::title_memory_remapping`) when it begins, and
/// once the view is gone, under nothing, when it ends.
///
/// What it is for: the promise to readers in place
/// (`crate::watch::title_memory_reading`). The system goes on saying that the
/// page is there, so who asks it would read what may go under it; what asks
/// before reading in place asks this first ([`leaving`]). A reader that asked
/// before the page began to leave was waited for then.
pub fn title_memory_leaving(at: usize, leaves: bool) {
    if LEAVING.get(at / PAGE) == leaves {
        return;
    }
    if leaves {
        LEAVES.fetch_add(1, Ordering::SeqCst);
    }
    LEAVING.set(at / PAGE, leaves);
    if !leaves {
        LEAVES.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Batched [`title_memory_leaving`] updating `LEAVING` bits per 64-page word
/// and adjusting `LEAVES` cleanly.
pub fn title_memory_leaving_batch(addrs: &[usize], leaves: bool) {
    if addrs.is_empty() {
        return;
    }
    if addrs.len() == 1 {
        title_memory_leaving(addrs[0], leaves);
        return;
    }
    let pages = collect_sorted_unique_pages(addrs);
    if leaves {
        LEAVES.fetch_add(pages.len(), Ordering::SeqCst);
    }
    let mut delta = 0usize;
    let mut idx = 0usize;
    while idx < pages.len() {
        let word = pages[idx] / 64;
        let mut mask = 1u64 << (pages[idx] % 64);
        idx += 1;
        while idx < pages.len() && pages[idx] / 64 == word {
            mask |= 1u64 << (pages[idx] % 64);
            idx += 1;
        }
        if let Some(piece) = LEAVING.piece(word, leaves) {
            let slot = &piece[word % WORDS];
            if leaves {
                let prev = slot.fetch_or(mask, Ordering::SeqCst);
                delta += (prev & mask).count_ones() as usize;
            } else if (slot.load(Ordering::Acquire) & mask) != 0 {
                let prev = slot.fetch_and(!mask, Ordering::SeqCst);
                delta += (prev & mask).count_ones() as usize;
            }
        } else if leaves {
            delta += mask.count_ones() as usize;
        }
    }
    if delta > 0 {
        LEAVES.fetch_sub(delta, Ordering::SeqCst);
    }
}

#[inline]
pub(crate) fn leaving_any() -> bool {
    LEAVES.load(Ordering::SeqCst) != 0
}

#[inline]
pub(crate) fn leaving_word(word: usize) -> u64 {
    LEAVING.word(word)
}

/// Whether a view of `[start, end)` leaves ([`title_memory_leaving`]). To be
/// asked before the system is.
pub fn leaving(start: usize, end: usize) -> bool {
    LEAVES.load(Ordering::SeqCst) != 0 && LEAVING.any_in(start / PAGE, end.div_ceil(PAGE))
}

/// Whether all of `[at, at + len)` is there to be read in place, for as long
/// as [`crate::title_memory_reading`] is held. (What the table shows alone is
/// found committed, through the table: read in place, it would fault.)
pub fn title_memory_there(at: usize, len: usize) -> bool {
    crate::texture::committed(at as *const u8, len) && !any(at, at.saturating_add(len))
}

/// Whether the table's changes are told so that nothing read of a page before
/// all was told counts as what is there (`VICTORY_SOFT_TOLD`, on; `0`: told as
/// before, with the three holes `what_is_not_told_changed_is_what_was_read` of
/// the runtime's tests finds; A/B-able): once more when the GPU side knows
/// where else a page is seen ([`title_memory_soft_shown`]), behind who maps the
/// page elsewhere just then (the runtime's `told_mapped`), and with the pages
/// bytes are coming into marked ([`title_memory_coming`]).
pub fn soft_told() -> bool {
    crate::toggled!("VICTORY_SOFT_TOLD")
}

/// The pages bytes are coming into ([`title_memory_coming`]), each with how
/// many writes are under way, and their bits (64 shards by 1 MiB page stripe).
const COMING_SHARDS: usize = 64;

#[inline]
fn coming_shard(page: usize) -> usize {
    (page >> 4) & (COMING_SHARDS - 1)
}

static COMING: [std::sync::Mutex<std::collections::BTreeMap<usize, u32>>; COMING_SHARDS] =
    [const { std::sync::Mutex::new(std::collections::BTreeMap::new()) }; COMING_SHARDS];
static COMING_BITS: Bits = Bits::new();
/// Monotonic counter incremented on every [`title_memory_coming`] call so
/// texture readers can detect a DirectStorage write that started and finished
/// during a read without taking a lock on the common path.
static COMING_SEQ: AtomicU64 = AtomicU64::new(0);
/// Capacity of [`COMING_RECENT`] (power of two). Under heavy DirectStorage
/// bursts (>3,000 requests/s) a 64-entry ring overflowed within ~20 ms and
/// caused spurious `coming_since()` aborts on unrelated textures.
const COMING_RECENT_LEN: usize = 1024;
const COMING_RECENT_MASK: usize = COMING_RECENT_LEN - 1;
/// Recent `(first_page, last_page, seq)` spans started by [`title_memory_coming`].
static COMING_RECENT: std::sync::Mutex<([(usize, usize, u64); COMING_RECENT_LEN], usize)> =
    std::sync::Mutex::new(([(0, 0, 0); COMING_RECENT_LEN], 0));

/// Bytes are being written into title memory until this goes
/// ([`title_memory_coming`]).
pub struct Coming(Vec<(usize, usize)>);

fn for_each_coming_shard_chunk(
    first: usize,
    last: usize,
    mut f: impl FnMut(&mut std::collections::BTreeMap<usize, u32>, usize, usize),
) {
    let mut page = first;
    while page < last {
        let shard = coming_shard(page);
        let end = ((page & !15) + 16).min(last);
        let mut coming = COMING[shard].lock().unwrap_or_else(|e| e.into_inner());
        f(&mut coming, page, end);
        page = end;
    }
}

/// The runtime is about to write the bytes of the ranges `ranges` (address,
/// bytes: every address that shows them) through a view of its own, which no
/// guard sees, and tells of them once they are there. Until what this returns
/// is dropped (after that telling) a copy read there is not known to be what is
/// there ([`unchanged_since`]): it may hold half of them, and the telling comes
/// after it was read, which says nothing to who asks in between.
pub fn title_memory_coming(ranges: &[(usize, usize)]) -> Coming {
    let ranges: Vec<(usize, usize)> = ranges
        .iter()
        .filter(|r| r.1 > 0)
        .map(|&(at, len)| (at / PAGE, at.saturating_add(len).div_ceil(PAGE)))
        .collect();
    if !ranges.is_empty() {
        for &(first, last) in &ranges {
            for_each_coming_shard_chunk(first, last, |coming, lo, hi| {
                for page in lo..hi {
                    let count = coming.entry(page).or_default();
                    *count += 1;
                    if *count == 1 {
                        COMING_BITS.set(page, true);
                    }
                }
            });
        }
        let seq = COMING_SEQ.fetch_add(1, Ordering::AcqRel) + 1;
        let mut recent = COMING_RECENT.lock().unwrap_or_else(|e| e.into_inner());
        for &(first, last) in &ranges {
            let slot = recent.1;
            recent.0[slot] = (first, last, seq);
            recent.1 = (slot + 1) & COMING_RECENT_MASK;
        }
    }
    Coming(ranges)
}

impl Drop for Coming {
    fn drop(&mut self) {
        for &(first, last) in &self.0 {
            for_each_coming_shard_chunk(first, last, |coming, lo, hi| {
                for page in lo..hi {
                    if let Some(n) = coming.get_mut(&page) {
                        *n -= 1;
                        if *n == 0 {
                            coming.remove(&page);
                            COMING_BITS.set(page, false);
                        }
                    }
                }
            });
        }
    }
}

/// Whether bytes are coming into a page of `[start, end)`.
pub(crate) fn coming(start: usize, end: usize) -> bool {
    COMING_BITS.any_in(start / PAGE, end.div_ceil(PAGE))
}

/// Snapshot of [`COMING_SEQ`] before reading title memory for a texture upload.
pub(crate) fn coming_seq() -> u64 {
    COMING_SEQ.load(Ordering::Acquire)
}

/// Records that a concurrent DirectStorage write or soft-table remap raced with
/// a read of `[at, at + len)`, bumping [`COMING_SEQ`] so any in-progress
/// `coming_since()` check aborts instead of detiling torn or half-written bytes.
pub fn title_memory_coming_raced(at: usize, len: usize) {
    if len == 0 {
        return;
    }
    let first = at / PAGE;
    let last = at.saturating_add(len).div_ceil(PAGE);
    let seq = COMING_SEQ.fetch_add(1, Ordering::AcqRel) + 1;
    let mut recent = COMING_RECENT.lock().unwrap_or_else(|e| e.into_inner());
    let slot = recent.1;
    recent.0[slot] = (first, last, seq);
    recent.1 = (slot + 1) & COMING_RECENT_MASK;
}

/// Whether bytes are currently coming into `[start, end)` or began coming into
/// any page of `[start, end)` after `before` ([`coming_seq`]).
pub(crate) fn coming_since(start: usize, end: usize, before: u64) -> bool {
    let (first, last) = (start / PAGE, end.div_ceil(PAGE));
    if COMING_BITS.any_in(first, last) {
        return true;
    }
    let now = COMING_SEQ.load(Ordering::Acquire);
    if now == before {
        return false;
    }
    if now.saturating_sub(before) > COMING_RECENT_LEN as u64 {
        return true;
    }
    let recent = COMING_RECENT.lock().unwrap_or_else(|e| e.into_inner());
    recent.0.iter().any(|&(f, l, seq)| seq > before && f < last && l > first)
}

/// Since the start: uploads of textures that read their memory while bytes
/// were coming into pages of it, and looks of the texture pass that waited for
/// that (`VICTORY_COMING_WAITS`).
pub(crate) static COMING_READ: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

/// An upload reads `[at, at + len)`: counted if bytes are coming there.
pub(crate) fn read_coming(at: usize, len: usize) {
    if coming(at, at.saturating_add(len)) {
        let n = COMING_READ[0].fetch_add(1, Ordering::Relaxed);
        if n < 24 {
            tracing::info!(
                at = format_args!("{at:#x}"),
                bytes = len,
                "a texture read for its upload while bytes were coming into pages of its memory (VICTORY_COMING_WAITS)"
            );
        }
    }
}

/// Whether the texture pass and upload refresh defer a texture whose memory
/// bytes are actively coming in from DirectStorage (`VICTORY_COMING_WAITS`;
/// on by default, `0` turns it off).
pub(crate) fn coming_waits() -> bool {
    crate::toggled!("VICTORY_COMING_WAITS")
}

/// A fault had the runtime map `[at, at + len)` (whole pages), a view of
/// the physical bytes `[offset, offset + len)` of `section`: ordinary view
/// memory from now on, writable and not guarded, so the same bytes guarded
/// at another view are looked at again (as for any view mapped,
/// `crate::watch::views_mapped`), what the guards noted of the address while
/// nothing was mapped there no longer holds, and the table's other pages of
/// the same physical pages see what is written here ([`Seen::Opening`]).
/// Called from the fault's handling.
pub fn title_memory_soft_mapped(at: usize, len: usize, section: usize, offset: u64) {
    title_memory_soft_mapped_access(at, len, section, offset, false);
}

/// Variant of [`title_memory_soft_mapped`] recording whether the CPU fault that
/// opened `[at, at + len)` was a write (`write = true` grants cold alias rest
/// immediately so the block is not re-protected before the write settles).
pub fn title_memory_soft_mapped_access(at: usize, len: usize, section: usize, offset: u64, write: bool) {
    {
        let mut clear = SoftClearScope::begin();
        let mut cleared = false;
        for page in at / PAGE..at.saturating_add(len).div_ceil(PAGE) {
            cleared |= SOFT.clear_was_seq_cst(page);
        }
        clear.note_cleared(cleared);
    }
    // (The table's other pages of these physical pages do not count this
    // address as guarded from here on: a look at them made before it did may
    // have found them quiet.)
    let need_fallback = crate::watch::soft_page_mapped_and_views_checked(at, len, section, offset, write);
    unstamp(at, len);
    if need_fallback {
        quiet_lost(&shown_with(at, len));
        view_opened(at, len);
    }
}

/// Batched [`title_memory_soft_shown`] collecting all soft pages across `(at, bytes)`
/// runs into a single `note(..., Seen::Done)` pass.
pub fn title_memory_soft_shown_batch(runs: &[(usize, usize)]) {
    soft_shown_batch_impl(runs, true);
}

/// Variant of [`title_memory_soft_shown_batch`] for callers that have already
/// emitted `host::remapped_batch` via [`crate::watch::title_memory_soft_remapped_batch`],
/// stamping `SOFT` pages (`Seen::Done`) without a duplicate `remapped_batch`.
pub fn title_memory_soft_shown_batch_stamped(runs: &[(usize, usize)]) {
    soft_shown_batch_impl(runs, false);
}

fn soft_shown_batch_impl(runs: &[(usize, usize)], tell_textures_now: bool) {
    if !ANY.load(Ordering::Acquire) || runs.is_empty() {
        return;
    }
    let cap: usize = runs.iter().map(|&(_, len)| len.div_ceil(PAGE)).sum();
    let mut pages: Vec<usize> = Vec::with_capacity(cap);
    let mut prev: Option<usize> = None;
    let mut sorted_unique = true;
    for &(at, len) in runs {
        if len == 0 {
            continue;
        }
        for page in at / PAGE..at.saturating_add(len).div_ceil(PAGE) {
            if SOFT.get(page) {
                if let Some(p) = prev
                    && page <= p
                {
                    sorted_unique = false;
                }
                prev = Some(page);
                pages.push(page);
            }
        }
    }
    if pages.is_empty() {
        return;
    }
    if !sorted_unique {
        pages.sort_unstable();
        pages.dedup();
    }
    if tell_textures_now {
        note(&pages, Seen::Done);
    } else {
        crate::finals::end_pages(&pages, PAGE);
        stamp(&pages);
    }
}

/// The runtime has told all there is to tell of `[at, at + len)` (whole pages),
/// which the table shows since a moment ago ([`title_memory_soft`]): which
/// physical pages they are, last ([`crate::title_memory_view`]). Changed once
/// more. Who read them in between could read the new page and yet not know
/// where else it is seen, and guarded nothing there: a write of the title's
/// through a view it has open of that page would have told nobody of what a
/// texture filled once holds (by the recheck alone, up to some seconds later).
pub fn title_memory_soft_shown(at: usize, len: usize) {
    let pages: Vec<usize> = (at / PAGE..at.saturating_add(len).div_ceil(PAGE)).filter(|&page| SOFT.get(page)).collect();
    note(&pages, Seen::Done);
}

/// Bytes of title memory `[at, at + len)` were written and are there (the
/// kernel's, DirectStorage's, a store done beside a guard, a landing of
/// ours), or are about to be with the guards there opened: the table's pages
/// there and those showing the same physical pages elsewhere,
/// [`Seen::Done`].
pub(crate) fn bytes_changed(at: usize, len: usize) {
    if !ANY.load(Ordering::Acquire) || len == 0 {
        return;
    }
    let pages = shown_with(at, len);
    COUNTS[3].fetch_add(pages.len() as u64, Ordering::Relaxed);
    note(&pages, Seen::Done);
}

/// Lock-free [`view_opened`] using pre-resolved 64 KiB `blocks` (`VIEWS` is not locked).
pub(crate) fn view_opened_blocks(blocks: &[usize]) {
    if !ANY.load(Ordering::Acquire) || blocks.is_empty() {
        return;
    }
    let mut pages: Vec<usize> = blocks.iter().copied().filter(|&b| SOFT.get(b)).collect();
    if pages.is_empty() {
        return;
    }
    pages.sort_unstable();
    pages.dedup();
    COUNTS[4].fetch_add(pages.len() as u64, Ordering::Relaxed);
    quiet_lost(&pages);
    note(&pages, Seen::Opening);
}

/// Marks any soft-table pages inside `ranges` (`(at, bytes)`) as [`Seen::Opening`]
/// without locking `inplace::VIEWS` (used by `watch::views_mapped_ranges`, where
/// `ranges` already holds every view sharing the mapped physical pages).
pub(crate) fn view_opened_ranges(ranges: &[(usize, usize)]) {
    if !ANY.load(Ordering::Acquire) || ranges.is_empty() {
        return;
    }
    let mut pages = Vec::new();
    for &(at, len) in ranges {
        if len == 0 {
            continue;
        }
        let (first, last) = (at / PAGE, at.saturating_add(len).div_ceil(PAGE));
        if !SOFT.any_in(first, last) {
            continue;
        }
        for page in first..last {
            if SOFT.get(page) {
                pages.push(page);
            }
        }
    }
    if pages.is_empty() {
        return;
    }
    pages.sort_unstable();
    pages.dedup();
    COUNTS[4].fetch_add(pages.len() as u64, Ordering::Relaxed);
    quiet_lost(&pages);
    note(&pages, Seen::Opening);
}

/// A view at `[at, at + len)` (not the table's) was opened for writing: a
/// write faulted on a guard set on behalf of the table's pages that show its
/// physical pages, or the kernel is about to write it. [`Seen::Opening`] for
/// those table pages.
pub(crate) fn view_opened(at: usize, len: usize) {
    if !ANY.load(Ordering::Acquire) || len == 0 {
        return;
    }
    let pages = shown_with(at, len);
    COUNTS[4].fetch_add(pages.len() as u64, Ordering::Relaxed);
    // Not quiet any more, before anyone finds them among those waiting
    // (what finds them waiting looks at them, and must not find them quiet).
    quiet_lost(&pages);
    note(&pages, Seen::Opening);
}

/// Of title memory `[at, at + len)` (a texture's): how many of its 64 KiB
/// pages the table shows, and the frame of the newest stamp among them.
pub(crate) fn texture_pages(at: usize, len: usize) -> (usize, Option<u64>) {
    if !ANY.load(Ordering::Acquire) || len == 0 {
        return (0, None);
    }
    let (first, last) = (at / PAGE, at.saturating_add(len).div_ceil(PAGE));
    let shown = (first..last).filter(|&page| SOFT.get(page)).count();
    let mut newest: Option<u64> = None;
    for_stamps_in(first, last, StampScan::StampedOnly, |_, _, frame| {
        newest = Some(newest.map_or(frame, |cur| cur.max(frame)));
        true
    });
    (shown, newest)
}

/// Whether the table shows every page of `[at, at + len)`, none of them
/// waits to be looked at ([`PENDING`]), and none was changed since the
/// asking `asked` ([`crate::watch::next_asking`]) was numbered: what was read
/// there with that number taken before is what is there. False of memory the
/// table does not show (nothing here tells of its changes).
pub(crate) fn unchanged_since(at: usize, len: usize, asked: u64) -> bool {
    let (first, last) = (at / PAGE, at.saturating_add(len).div_ceil(PAGE));
    if asked == 0 || len == 0 || !all(at, at.saturating_add(len)) || WAITING.any_in(first, last) || COMING_BITS.any_in(first, last) {
        return false;
    }
    if newest_within(first, last, asked) == Some(true) {
        return true;
    }
    let mut pages = 0usize;
    let ok = for_stamps_in(first, last, StampScan::Locked, |_, stamp, _| {
        pages += 1;
        stamp <= asked
    });
    ok && pages == last - first
}

/// Whether a page of `[start, end)` is shown by the table.
pub(crate) fn any(start: usize, end: usize) -> bool {
    ANY.load(Ordering::Acquire)
        && if bits_first() {
            SOFT.any_in(start / PAGE, end.div_ceil(PAGE))
        } else {
            (start / PAGE..end.div_ceil(PAGE)).any(|page| SOFT.get(page))
        }
}

/// Whether every page of `[start, end)` is shown by the table.
pub(crate) fn all(start: usize, end: usize) -> bool {
    ANY.load(Ordering::Acquire)
        && end > start
        && if bits_first() {
            SOFT.all_in(start / PAGE, end.div_ceil(PAGE))
        } else {
            (start / PAGE..end.div_ceil(PAGE)).all(|page| SOFT.get(page))
        }
}

/// Whether the table shows a page of `[start, end)` (it has a stamp): the
/// guards' quick answers ("nothing new" from their bits and notes) do not
/// know of its changes, which only [`writes`] and [`merge`] answer with.
pub(crate) fn involved(start: usize, end: usize) -> bool {
    let (first, last) = (start / PAGE, end.div_ceil(PAGE));
    // (The bit is set as the stamp is put in and cleared as it goes, both
    // with the lock held: none set, no stamp was there at that moment.)
    ANY.load(Ordering::Acquire)
        && end > start
        && if bits_first() && last - first <= BITS_MOST {
            STAMPED.any_in(first, last)
        } else {
            let mut found = false;
            for shard in &STAMPS {
                if shard
                    .0
                    .read()
                    .unwrap_or_else(|e| e.into_inner())
                    .range(first..last)
                    .next()
                    .is_some()
                {
                    found = true;
                    break;
                }
            }
            found
        }
}

/// Per 64 KiB page bucket (direct-mapped, 512K buckets = 32 GiB before wrap):
/// a number at or above the newest stamp of any page in it. Raised before a
/// stamp goes in, never lowered. Single-page granularity eliminates false
/// neighbor collisions on `nothing_new_soft` (`matter = 5`).
static STAMP_NEWEST: [AtomicU64; 1 << 19] = [const { AtomicU64::new(0) }; 1 << 19];
const STAMP_NEWEST_SHIFT: u32 = 0;
const STAMP_NEWEST_CHUNK_SHIFT: u32 = 6;
#[cfg(test)]
const STAMP_NEWEST_CHUNK_SIZE: usize = 1 << STAMP_NEWEST_CHUNK_SHIFT;
static STAMP_NEWEST_CHUNK: [AtomicU64; 1 << 13] = [const { AtomicU64::new(0) }; 1 << 13];
/// Ranges of more pages than this are not looked at by [`newest_in`].
const STAMP_NEWEST_MOST: usize = 1 << 12;

#[inline]
fn raise_stamp_newest_page(page: usize, now: u64) {
    STAMP_NEWEST[(page >> STAMP_NEWEST_SHIFT) % STAMP_NEWEST.len()].fetch_max(now, Ordering::AcqRel);
}

#[inline]
fn raise_stamp_newest_chunk(chunk: usize, now: u64) {
    STAMP_NEWEST_CHUNK[chunk % STAMP_NEWEST_CHUNK.len()].fetch_max(now, Ordering::AcqRel);
}

#[cfg(test)]
#[inline]
fn raise_stamp_newest(page: usize, now: u64) {
    raise_stamp_newest_page(page, now);
    raise_stamp_newest_chunk(page >> STAMP_NEWEST_CHUNK_SHIFT, now);
}

/// Whether every page in `[first, last)` has high-water stamp `<= bound`;
/// `None` if the range exceeds [`STAMP_NEWEST_MOST`].
pub(crate) fn newest_within(first: usize, last: usize, bound: u64) -> Option<bool> {
    if first >= last {
        return Some(true);
    }
    if last - first > STAMP_NEWEST_MOST {
        return None;
    }
    let mut cur = first;
    while cur < last {
        let chunk = cur >> STAMP_NEWEST_CHUNK_SHIFT;
        let end = last.min((chunk + 1) << STAMP_NEWEST_CHUNK_SHIFT);
        if STAMP_NEWEST_CHUNK[chunk % STAMP_NEWEST_CHUNK.len()].load(Ordering::Acquire) > bound {
            for p in cur..end {
                if STAMP_NEWEST[(p >> STAMP_NEWEST_SHIFT) % STAMP_NEWEST.len()].load(Ordering::Acquire) > bound {
                    return Some(false);
                }
            }
        }
        cur = end;
    }
    Some(true)
}

/// A number at or above the newest stamp of pages `[first, last)`; `None` if
/// the range is too long to look at.
pub(crate) fn newest_in(first: usize, last: usize) -> Option<u64> {
    if first >= last {
        return Some(0);
    }
    if last - first > STAMP_NEWEST_MOST {
        return None;
    }
    Some(
        (first >> STAMP_NEWEST_SHIFT..=(last - 1) >> STAMP_NEWEST_SHIFT)
            .map(|k| STAMP_NEWEST[k % STAMP_NEWEST.len()].load(Ordering::Acquire))
            .max()
            .unwrap_or(0),
    )
}

/// Returns `(table_word, settled_word)` loading `SOFT.word(word)` once.
#[inline]
pub(crate) fn table_and_settled_word(word: usize) -> (u64, u64) {
    let table = SOFT.word(word);
    let quiet = table & QUIET.word(word);
    let settled = if quiet == 0 || every_time() {
        0
    } else {
        quiet & !WAITING.word(word)
    };
    (table, settled)
}

/// Of the 64 pages of word `word`, the table's that need nothing looked at
/// ([`QUIET`]) or told (none of them waits, [`PENDING`]): what an asking
/// about them says is their stamps, and nothing is to be done. (The quiet
/// bit first: who notes a page quiet saw its view guarded, after what made
/// it waiting was settled or after the notice that did was seen; a page
/// found quiet and not waiting has been looked at since every notice of it.)
pub(crate) fn settled_word(word: usize) -> u64 {
    table_and_settled_word(word).1
}

/// The stamp of `page` (a page number), if the table shows it.
pub(crate) fn stamp_of(page: usize) -> Option<u64> {
    if !ANY.load(Ordering::Acquire) {
        return None;
    }
    if bits_first() && (STAMPED.word(page / 64) & (1u64 << (page % 64))) == 0 {
        return None;
    }
    STAMPS[stamp_shard_index(page)]
        .0
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .get(&page)
        .map(|&(stamp, _)| stamp)
}

/// Checks whether every stamped soft-table page in `[first, last)` satisfies
/// `f(page, stamp)`. Uses the lock-free `STAMPED` bitmap to skip untouched
/// words without acquiring any shard read lock.
pub(crate) fn stamps_each(first: usize, last: usize, mut f: impl FnMut(usize, u64) -> bool) -> bool {
    for_stamps_in(first, last, StampScan::StampedOnly, |page, stamp, _| f(page, stamp))
}

/// The other views of the table's pages in `[start, end)` are made read-only
/// (`crate::watch::guard_soft_aliases`), and each table page answered: one a
/// view of which was open until now is [`Seen::Done`] (unless `told` is
/// false: stamped, the texture pass not told), one a view of which cannot
/// be guarded now is [`Seen::Open`]. (Both stamped already, by the asking,
/// before it let go of the guards: only what [`note`] does besides is left.)
/// A page waiting since a view of it was opened ([`PENDING`]) whose views
/// are all read-only now, though not by this asking (another guarded the
/// view again: an asking about the view's own memory), is [`Seen::Done`]
/// too, stamped here: what came through the view while it was open is
/// taken now.
fn guard_views(start: usize, end: usize, told: bool) {
    // (Before the views are guarded: see [`waiting`].)
    let waiting = waiting(start / PAGE, end.div_ceil(PAGE));
    let (mut done, mut open) = (Vec::new(), Vec::new());
    for (page, opened, covered) in crate::watch::guard_soft_aliases(start, end) {
        if opened {
            done.push(page / PAGE);
        }
        if !covered {
            open.push(page / PAGE);
        }
    }
    let guarded_by_another: Vec<usize> = waiting
        .iter()
        .map(|w| w.0)
        .filter(|page| SOFT.get(*page) && !done.contains(page) && !open.contains(page))
        .collect();
    if told {
        note(&guarded_by_another, Seen::Done);
        note_stamped(&done, Seen::Done);
    } else {
        stamp(&guarded_by_another);
    }
    note_stamped(&open, Seen::Open);
    settle(&waiting, |page| open.contains(&page));
}

/// Sorted, merged 64 KiB page ranges `[first, last)` pre-guarded by
/// [`guard_views_ranges_scoped`] for an active refresh batch. While a scope is
/// active, [`guard_elsewhere`] skips re-running `guard_soft_aliases` for spans
/// wholly covered by one of these ranges (any fault that opens an alias view
/// in between already stamps the affected soft pages via [`view_opened`] ->
/// `Seen::Opening`, so [`writes`] and [`merge`] still see it).
static PREGUARDED_ACTIVE: AtomicBool = AtomicBool::new(false);
static PREGUARDED: RwLock<Vec<(u64, Vec<(usize, usize)>)>> = RwLock::new(Vec::new());
static PREGUARDED_ID: AtomicU64 = AtomicU64::new(1);

pub(crate) struct PreguardedGuard(Option<u64>);

impl Drop for PreguardedGuard {
    fn drop(&mut self) {
        let Some(id) = self.0.take() else {
            return;
        };
        let mut scopes = PREGUARDED.write().unwrap_or_else(|e| e.into_inner());
        if let Some(pos) = scopes.iter().position(|(sid, _)| *sid == id) {
            scopes.swap_remove(pos);
        }
        if scopes.is_empty() {
            PREGUARDED_ACTIVE.store(false, Ordering::Release);
        }
    }
}

fn is_preguarded(start: usize, end: usize) -> bool {
    if !PREGUARDED_ACTIVE.load(Ordering::Acquire) || start >= end {
        return false;
    }
    let (first, last) = (start / PAGE, end.div_ceil(PAGE));
    let scopes = PREGUARDED.read().unwrap_or_else(|e| e.into_inner());
    scopes.iter().any(|(_, merged)| {
        let idx = merged.partition_point(|&(s, _)| s <= first);
        idx > 0 && merged[idx - 1].1 >= last
    })
}

/// Bulk version of [`guard_views`] (`told = true`) over many `[start, end)`
/// spans at once (called from `Batch::refresh_spans` / `Batch::flush` before
/// fanning out to refresh workers): merges touching spans, collects waiting
/// pages once, issues ONE coalesced `watch::guard_soft_aliases_ranges` call,
/// and returns a RAII scope so worker threads inside `refresh_each` skip
/// redundant per-span `guard_soft_aliases` calls over the same ranges.
pub(crate) fn guard_views_ranges_scoped(ranges: &[(usize, usize)]) -> PreguardedGuard {
    guard_views_ranges_scoped_inner(ranges, true)
}

/// Inline variant of [`guard_views_ranges_scoped`] that avoids fanning out its
/// initial table scan onto `victory-wide-*` while those workers are already
/// executing ready refreshes concurrently.
pub(crate) fn guard_views_ranges_scoped_inline(ranges: &[(usize, usize)]) -> PreguardedGuard {
    guard_views_ranges_scoped_inner(ranges, false)
}

/// Variant of [`guard_views_ranges_scoped`] allowing callers to choose whether
/// the initial soft-table scan fans out onto `victory-wide-*`.
pub(crate) fn guard_views_ranges_scoped_with(ranges: &[(usize, usize)], parallel: bool) -> PreguardedGuard {
    guard_views_ranges_scoped_inner(ranges, parallel)
}

fn guard_views_ranges_scoped_inner(ranges: &[(usize, usize)], parallel: bool) -> PreguardedGuard {
    if !ANY.load(Ordering::Acquire) || ranges.is_empty() || every_time() {
        return PreguardedGuard(None);
    }
    let mut page_ranges: Vec<(usize, usize)> = ranges
        .iter()
        .filter(|&&(s, e)| s < e)
        .map(|&(s, e)| (s / PAGE, e.div_ceil(PAGE)))
        .collect();
    if page_ranges.is_empty() {
        return PreguardedGuard(None);
    }
    page_ranges.sort_unstable();
    let mut w = 0usize;
    for r in 1..page_ranges.len() {
        if page_ranges[r].0 <= page_ranges[w].1 {
            page_ranges[w].1 = page_ranges[w].1.max(page_ranges[r].1);
        } else {
            w += 1;
            page_ranges[w] = page_ranges[r];
        }
    }
    page_ranges.truncate(w + 1);

    // (Before the views are guarded: see [`waiting`].)
    let waiting_all = waiting_ranges(&page_ranges);
    let merged_bytes: Vec<(usize, usize)> = page_ranges.iter().map(|&(a, b)| (a * PAGE, b * PAGE)).collect();
    let (mut done, mut open) = (Vec::new(), Vec::new());
    for (page, opened, covered) in crate::watch::guard_soft_aliases_merged_ranges_with(&merged_bytes, parallel) {
        if opened {
            done.push(page / PAGE);
        }
        if !covered {
            open.push(page / PAGE);
        }
    }
    done.sort_unstable();
    done.dedup();
    open.sort_unstable();
    open.dedup();
    let guarded_by_another: Vec<usize> = waiting_all
        .iter()
        .map(|w| w.0)
        .filter(|page| SOFT.get(*page) && done.binary_search(page).is_err() && open.binary_search(page).is_err())
        .collect();
    note(&guarded_by_another, Seen::Done);
    note_stamped(&done, Seen::Done);
    note_stamped(&open, Seen::Open);
    settle(&waiting_all, |page| open.binary_search(&page).is_ok());

    let id = PREGUARDED_ID.fetch_add(1, Ordering::Relaxed);
    {
        let mut scopes = PREGUARDED.write().unwrap_or_else(|e| e.into_inner());
        scopes.push((id, page_ranges));
        PREGUARDED_ACTIVE.store(true, Ordering::Release);
    }
    PreguardedGuard(Some(id))
}

/// Before an answer about `[start, end)` ([`writes`], [`before_merge`]):
/// [`guard_views`], told.
fn guard_elsewhere(start: usize, end: usize) {
    if every_time() {
        let pages: Vec<usize> = (start / PAGE..end.div_ceil(PAGE))
            .filter(|&page| SOFT.get(page))
            .collect();
        note(&pages, Seen::Done);
        return;
    }
    if is_preguarded(start, end) {
        return;
    }
    guard_views(start, end, true);
}

/// A texture picked by index is filled from title memory `[start, end)`
/// now, once (`texture.rs` `once`: no asking, no guard of its own memory):
/// [`guard_views`] all the same, so that writes through the title's pool
/// make it due again. A view open until now is not told to the texture pass:
/// the texture is filled after this, and would be uploaded twice.
pub(crate) fn guard_for_upload(start: usize, end: usize) {
    if !any(start, end)
        || every_time()
        || is_preguarded(start, end)
        || crate::watch::soft_only_settled(start / PAGE, end.div_ceil(PAGE))
    {
        return;
    }
    guard_views(start, end, false);
}

/// Once a frame, from the texture pass before it takes the runtime's notices:
/// the [`PENDING`] pages' other views are made read-only again. A page one of
/// whose views was open is [`Seen::Done`]; one whose view still cannot be
/// guarded is too (told once a frame: the title is writing it, and a texture
/// there is uploaded again as it is written) and stays in the set; one whose
/// views were all read-only already (another asking guarded them again since
/// one was opened) is too, stamped here, and leaves it.
pub(crate) fn each_frame() {
    static LAST: AtomicU64 = AtomicU64::new(u64::MAX);
    if !ANY.load(Ordering::Acquire) {
        return;
    }
    let frame = crate::frame::current();
    if LAST.swap(frame, Ordering::Relaxed) == frame {
        return;
    }
    look_again();
}

/// For the runtime's tests: the number of an asking made now, to read `[at,
/// at + len)` after it as an upload does ([`guard_for_upload`]), with what a
/// frame's look at the table's pages does ([`each_frame`]) first if `look`.
pub fn title_memory_asking(at: usize, len: usize, look: bool) -> u64 {
    if look {
        look_again();
    }
    let asked = crate::watch::next_asking();
    guard_for_upload(at, at.saturating_add(len));
    asked
}

/// For the runtime's tests: [`unchanged_since`].
pub fn title_memory_unchanged(at: usize, len: usize, asked: u64) -> bool {
    unchanged_since(at, len, asked)
}

/// Maximum alias re-guard attempts issued in one [`look_again`] pass so
/// post-stall `alias_hot_cap` expiry waves spread smoothly across frames
/// instead of spiking hundreds of `VirtualProtect` syscalls in one frame.
const MAX_LOOK_AGAIN_GUARD: usize = 192;

/// [`each_frame`]'s work, whatever the frame.
fn look_again() {
    // (Left in the set until stamped: see [`settle`].)
    let waiting = waiting(0, usize::MAX);
    if waiting.is_empty() {
        return;
    }
    let active: Vec<usize> = waiting
        .iter()
        .map(|w| w.0)
        .filter(|&page| SOFT.get(page))
        .collect();
    if active.is_empty() {
        settle(&waiting, |_| false);
        return;
    }
    let limit = MAX_LOOK_AGAIN_GUARD.min(crate::watch::vp_budget_remaining_calls());
    let mut to_guard: Vec<usize> = Vec::with_capacity(active.len().min(limit));
    let mut still: Vec<usize> = Vec::new();
    let mut resting: Vec<usize> = Vec::new();
    for &page in &active {
        if crate::watch::alias_is_resting(page * PAGE) {
            still.push(page);
            resting.push(page);
        } else if to_guard.len() >= limit {
            still.push(page);
        } else {
            to_guard.push(page);
        }
    }
    let (mut done, mut guarded_by_another) = (Vec::new(), Vec::new());
    if !to_guard.is_empty() {
        let ranges: Vec<(usize, usize)> = to_guard
            .iter()
            .map(|&page| (page * PAGE, (page + 1) * PAGE))
            .collect();
        let answered = crate::watch::guard_soft_aliases_ranges(&ranges);
        let mut ai = 0usize;
        for &page in &to_guard {
            let at = page * PAGE;
            while ai < answered.len() && answered[ai].0 < at {
                ai += 1;
            }
            let start_ai = ai;
            while ai < answered.len() && answered[ai].0 == at {
                ai += 1;
            }
            if start_ai == ai {
                guarded_by_another.push(page);
                continue;
            }
            done.push(page);
            if answered[start_ai..ai].iter().any(|a| !a.2) {
                still.push(page);
            }
        }
    }
    if !still.is_empty() {
        still.sort_unstable();
    }
    note(&guarded_by_another, Seen::Done);
    note(&resting, Seen::Done);
    note_stamped(&done, Seen::Done);
    // (`still` in page order, as `waiting` is.)
    settle(&waiting, |page| still.binary_search(&page).is_ok());
}

/// Diagnostic (`VICTORY_SOFT_EVERY_TIME=1`; off by default): every page the
/// table shows is taken as changed at every asking about it, so that the
/// GPU side's copies of it are taken again each time they are refreshed.
/// If what is missing comes back with it, a change of such a page is not
/// told somewhere; if not, what is missing is not a stale copy of it.
fn every_time() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        let on = std::env::var_os("VICTORY_SOFT_EVERY_TIME").is_some_and(|v| v == "1");
        if on {
            tracing::info!(
                "the table's pages are taken as changed at every asking (VICTORY_SOFT_EVERY_TIME=1, a diagnostic)"
            );
        }
        on
    })
}

/// As `crate::watch::writes`, for a range all of whose pages the table
/// shows: a fresh asking number and the pages changed since tracking began
/// with the asking that stamped each. `None` if a page is not the table's.
pub(crate) fn writes(start: usize, end: usize) -> Option<(u64, Vec<(usize, u64)>)> {
    if !all(start, end) {
        return None;
    }
    guard_elsewhere(start, end);
    let now = crate::watch::next_asking();
    let (first, last) = (start / PAGE, end.div_ceil(PAGE));
    let mut written = Vec::new();
    for_stamps_in(first, last, StampScan::Locked, |page, w, _| {
        crate::watch::put_note(&mut written, (page, w), first, last);
        true
    });
    Some((now, written))
}

/// Before the guards are asked about `[start, end)`, part of which the
/// table shows ([`merge`]): its other views are guarded ([`guard_elsewhere`]).
pub(crate) fn before_merge(start: usize, end: usize) {
    if any(start, end) {
        guard_elsewhere(start, end);
    }
}

/// The guards' answer about `[start, end)`, part of which is shown
/// by the table ([`involved`]), with the table's stamps put in. A page the
/// table shows is not guarded: the guards note it absent (nothing mapped
/// there), tell it written once and never again, so its changes are the
/// stamps. `answer`: a fresh asking number, and pages with the asking that
/// last found each written, in page order.
pub(crate) fn merge(
    start: usize,
    end: usize,
    answer: (u64, Vec<(usize, u64)>),
) -> (u64, Vec<(usize, u64)>) {
    let (now, pages) = answer;
    let (first, last) = (start / PAGE, end.div_ceil(PAGE));
    if first >= last {
        return (now, pages);
    }
    if !bits_first() {
        let mut all: std::collections::BTreeMap<usize, u64> = pages.into_iter().collect();
        for_stamps_in(first, last, StampScan::Locked, |page, w, _| {
            let at = all.entry(page).or_insert(0);
            *at = (*at).max(w);
            true
        });
        return (now, all.into_iter().collect());
    }
    // Both are in strictly ascending page order: gone through once, side by side.
    let mut all = Vec::with_capacity(pages.len() + 64);
    let mut pages_iter = pages.into_iter().peekable();
    for_stamps_in(first, last, StampScan::Locked, |page, w, _| {
        while let Some(before) = pages_iter.next_if(|p| p.0 < page) {
            all.push(before);
        }
        match pages_iter.next_if(|p| p.0 == page) {
            Some((_, at)) => all.push((page, at.max(w))),
            None => all.push((page, w)),
        }
        true
    });
    all.extend(pages_iter);
    (now, all)
}

/// Cumulative nanoseconds spent inside [`through`] when at least one soft
/// page is present, for `prep breakdown per frame`.
static SOFT_THROUGH_NS: AtomicU64 = AtomicU64::new(0);

pub(crate) fn through_ns() -> u64 {
    SOFT_THROUGH_NS.swap(0, Ordering::Relaxed)
}

/// Copies between title memory `[at, at + len)` and host memory at `host`
/// (`write`: into title memory): the pages the table shows through it, the
/// others with `plain(at, host, len)`. Whether every byte was copied; `None`
/// if no page of the range is the table's (the caller copies as before).
pub(crate) fn through(
    at: usize,
    host: *mut u8,
    len: usize,
    write: bool,
    mut plain: impl FnMut(usize, *mut u8, usize) -> bool,
) -> Option<bool> {
    let end = at.checked_add(len)?;
    if len == 0 || !any(at, end) {
        return None;
    }
    let hooks = HOOKS.get()?;
    let started = victory_core::logging::stats_enabled().then(std::time::Instant::now);
    if !write {
        LAST_READ_RACED.set(false);
    }
    let mut ok = true;
    // A run of pages not the table's, copied in one go.
    let mut run: Option<usize> = None;
    let batch_rw = BATCH_RW.get().copied();
    let mut piece = at;
    'outer: while piece < end {
        let next = ((piece / PAGE + 1) * PAGE).min(end);
        if SOFT.get(piece / PAGE) {
            if let Some(from) = run.take() {
                ok &= plain(from, host.wrapping_add(from - at), piece - from);
            }
            if let Some(batch_rw) = batch_rw {
                let mut soft_end = next;
                while soft_end < end && SOFT.get(soft_end / PAGE) {
                    soft_end = ((soft_end / PAGE + 1) * PAGE).min(end);
                }
                let mut pos = piece;
                let mut pages = 0u64;
                while pos < soft_end {
                    let done = batch_rw(pos, host.wrapping_add(pos - at), soft_end - pos, write);
                    if done == SOFT_BATCH_ABORTED {
                        if !write {
                            LAST_READ_RACED.set(true);
                            title_memory_coming_raced(at, len);
                        }
                        ok = false;
                        break 'outer;
                    }
                    if done > 0 {
                        pages += ((pos + done - 1) / PAGE - pos / PAGE + 1) as u64;
                        if write {
                            bytes_changed(pos, done);
                        }
                        pos += done;
                    }
                    if pos < soft_end {
                        if SOFT.get(pos / PAGE) {
                            // Still a soft page (aborted race): never call `plain()`,
                            // which would fault-map the soft page on a GPU worker thread.
                            if !write {
                                LAST_READ_RACED.set(true);
                                title_memory_coming_raced(at, len);
                            }
                            ok = false;
                            break 'outer;
                        }
                        // Not the table's any more (unmapped or fault-mapped meanwhile): fall back for this page.
                        let next_p = ((pos / PAGE + 1) * PAGE).min(soft_end);
                        ok &= plain(pos, host.wrapping_add(pos - at), next_p - pos);
                        pages += 1;
                        pos = next_p;
                    }
                }
                COUNTS[usize::from(write)].fetch_add(pages, Ordering::Relaxed);
                piece = soft_end;
                continue;
            }
            let host_at = host.wrapping_add(piece - at);
            let done = (hooks.read_write)(piece, host_at, next - piece, write);
            if !done {
                if SOFT.get(piece / PAGE) {
                    if !write {
                        LAST_READ_RACED.set(true);
                        title_memory_coming_raced(at, len);
                    }
                    ok = false;
                    break 'outer;
                }
                // Not the table's any more (unmapped meanwhile): as a page
                // that is not there.
                ok &= plain(piece, host_at, next - piece);
            } else if write {
                // Our own write, there now: this page and the others showing
                // its physical page.
                bytes_changed(piece, next - piece);
            }
            COUNTS[usize::from(write)].fetch_add(1, Ordering::Relaxed);
        } else if run.is_none() {
            run = Some(piece);
        }
        piece = next;
    }
    if ok
        && let Some(from) = run
    {
        ok &= plain(from, host.wrapping_add(from - at), end - from);
    }
    if let Some(started) = started {
        SOFT_THROUGH_NS.fetch_add(started.elapsed().as_nanos() as u64, Ordering::Relaxed);
    }
    Some(ok)
}

/// Zero-copy read visitor over `[at, at + len)` when every page in the range
/// is shown by the soft table (`all(at, at + len)`) and [`use_soft_pages_visit`]
/// is installed. Invokes `visit(offset, data_or_zero, n)` directly on permanent
/// section windows; returns `Some(true)` if the full range succeeded,
/// `Some(false)` if a remap/DirectStorage race aborted the read, or `None` if
/// the caller should fall back to its standard copy path.
pub(crate) fn visit_read_all(
    at: usize,
    len: usize,
    visit: &mut dyn FnMut(usize, Option<&[u8]>, usize),
) -> Option<bool> {
    let end = at.checked_add(len)?;
    if len == 0 || !all(at, end) {
        return None;
    }
    let visit_fn = VISIT_READ.get().copied()?;
    let started = victory_core::logging::stats_enabled().then(std::time::Instant::now);
    LAST_READ_RACED.set(false);
    let mut pos = at;
    let mut pages = 0u64;
    let mut ok = true;
    while pos < end {
        // Process in up to 4 MiB chunks matching `TLS_RUN_MAX_PAGES` to cut table lock round-trips.
        let chunk_end = (pos + (4 << 20)).min(end);
        let base_off = pos - at;
        let done = visit_fn(pos, chunk_end - pos, &mut |off, data, n| {
            visit(base_off + off, data, n);
        });
        if done == SOFT_BATCH_ABORTED {
            LAST_READ_RACED.set(true);
            ok = false;
            break;
        }
        if done == 0 {
            ok = false;
            break;
        }
        pages += ((pos + done - 1) / PAGE - pos / PAGE + 1) as u64;
        pos += done;
    }
    if pages > 0 {
        COUNTS[0].fetch_add(pages, Ordering::Relaxed);
    }
    if let Some(started) = started {
        SOFT_THROUGH_NS.fetch_add(started.elapsed().as_nanos() as u64, Ordering::Relaxed);
    }
    Some(ok)
}

/// An access to `at` faulted (`write`: a write): whether the runtime mapped
/// the page its table shows there, so that the access can be made again.
/// Called first by the guards' handler.
pub(crate) fn fault(at: usize, write: bool, pc: usize) -> bool {
    if !ANY.load(Ordering::Acquire) {
        return false;
    }
    let Some(hooks) = HOOKS.get() else {
        return false;
    };
    let done = (hooks.fault)(at, write, pc);
    if done {
        COUNTS[2].fetch_add(1, Ordering::Relaxed);
    }
    done
}

#[cfg(test)]
mod preguarded_tests {
    use super::*;

    #[test]
    fn preguarded_scope_covers_subranges_and_clears_on_drop() {
        let base = 0x10_0000_0000usize;
        let id = PREGUARDED_ID.fetch_add(1, Ordering::Relaxed);
        {
            let mut scopes = PREGUARDED.write().unwrap_or_else(|e| e.into_inner());
            scopes.push((id, vec![(base / PAGE, base / PAGE + 4), (base / PAGE + 8, base / PAGE + 10)]));
            PREGUARDED_ACTIVE.store(true, Ordering::Release);
        }
        let guard = PreguardedGuard(Some(id));
        assert!(is_preguarded(base, base + 4 * PAGE));
        assert!(is_preguarded(base + 128, base + 2 * PAGE - 64));
        assert!(is_preguarded(base + 8 * PAGE, base + 10 * PAGE));
        assert!(!is_preguarded(base + 3 * PAGE, base + 5 * PAGE));
        assert!(!is_preguarded(base + 4 * PAGE, base + 8 * PAGE));
        drop(guard);
        assert!(!is_preguarded(base, base + PAGE));
    }

    #[test]
    fn soft_batch_add_and_remove_updates_bits_and_stamps() {
        let base = 0x24_0000_0000usize;
        let a = base;
        let b = base + PAGE;
        let c = base + 3 * PAGE;
        title_memory_soft_batch(&[], &[c, a, b, a]);
        assert!(any(a, a + PAGE));
        assert!(any(b, b + PAGE));
        assert!(any(c, c + PAGE));
        assert!(stamp_of(a / PAGE).is_some());
        assert!(stamp_of(b / PAGE).is_some());
        assert!(stamp_of(c / PAGE).is_some());

        // Simultaneous remove + re-add of `b` preserves exact false-then-true order.
        title_memory_soft_clear_bit(a);
        title_memory_soft_clear_bit(b);
        title_memory_soft_batch(&[a, b], &[b]);
        assert!(!any(a, a + PAGE));
        assert!(stamp_of(a / PAGE).is_none());
        assert!(any(b, b + PAGE));
        assert!(stamp_of(b / PAGE).is_some());

        // Cleanup.
        title_memory_soft_batch(&[b, c], &[]);
        assert!(!any(b, b + PAGE));
        assert!(!any(c, c + PAGE));
        assert!(stamp_of(b / PAGE).is_none());
        assert!(stamp_of(c / PAGE).is_none());
    }

    #[test]
    fn coming_ring_handles_high_concurrency_without_overflow() {
        let mark = coming_seq();
        let base = 0x20_0000_0000usize;
        let unrelated = 0x30_0000_0000usize;
        let mut guards = Vec::new();
        for i in 0..200 {
            guards.push(title_memory_coming(&[(base + i * PAGE, PAGE)]));
        }
        assert!(coming_since(base, base + PAGE, mark));
        assert!(!coming_since(unrelated, unrelated + PAGE, mark));
        drop(guards);
    }

    #[test]
    fn bits_set_sorted_pages_matches_single_set() {
        let batched = Bits::new();
        let single = Bits::new();
        let set_a = [0usize, 1, 2, 63, 64, 65, 127, 130, 1023, 1024, 1025, 2000];
        batched.set_sorted_pages(&set_a, true);
        for &p in &set_a {
            single.set(p, true);
        }
        for p in 0..2050 {
            assert_eq!(batched.get(p), single.get(p), "after set page {p}");
        }

        let clear_a = [1usize, 63, 64, 130, 1024, 2000];
        batched.set_sorted_pages(&clear_a, false);
        for &p in &clear_a {
            single.set(p, false);
        }
        for p in 0..2050 {
            assert_eq!(batched.get(p), single.get(p), "after clear page {p}");
        }
    }

    #[test]
    fn newest_within_matches_chunk_summary_and_partial_edges() {
        let base = 10_000usize * STAMP_NEWEST_CHUNK_SIZE;
        let bound = crate::watch::next_asking();
        raise_stamp_newest(base + 3, bound);
        raise_stamp_newest(base + 2 * STAMP_NEWEST_CHUNK_SIZE + 5, bound + 10);

        assert_eq!(newest_within(base, base, bound), Some(true));
        assert_eq!(newest_within(base, base + STAMP_NEWEST_MOST + 1, bound), None);
        assert_eq!(newest_within(base + 1, base + 4, bound), Some(true));
        assert_eq!(newest_within(base + 1, base + 4, bound - 1), Some(false));
        assert_eq!(
            newest_within(base + STAMP_NEWEST_CHUNK_SIZE, base + 2 * STAMP_NEWEST_CHUNK_SIZE, bound),
            Some(true)
        );
        assert_eq!(
            newest_within(base + 5, base + 2 * STAMP_NEWEST_CHUNK_SIZE + 6, bound + 9),
            Some(false)
        );
        assert_eq!(
            newest_within(base + 5, base + 2 * STAMP_NEWEST_CHUNK_SIZE + 6, bound + 10),
            Some(true)
        );
    }

    #[test]
    fn quiet_locks_active_note_lock_skip_and_soft_clear_epoch_stay_consistent() {
        let base_page = 0x42_0000usize;
        let base_addr = base_page * PAGE;
        let pages: Vec<usize> = (0..12).map(|i| base_page + i * 256).collect();
        let addrs: Vec<usize> = pages.iter().map(|&p| p * PAGE).collect();

        title_memory_soft_batch(&[], &addrs);
        for &p in &pages {
            assert!(SOFT.get(p), "page {p} should be soft after add batch");
        }
        {
            let _active_clear = SoftClearScope::begin();
            assert!(!soft_clear_unchanged(soft_clear_epoch()));
        }

        // Mark even pages quiet, verify `clear_quiet_batched(..., true)` clears them even when others skip locking.
        for &p in pages.iter().step_by(2) {
            note_quiet(p, || true);
            assert!(QUIET.get(p));
        }
        assert!(!QUIET.get(pages[1]));
        quiet_lost_if_soft(&pages);
        for &p in &pages {
            assert!(!QUIET.get(p), "quiet bit must clear for page {p}");
        }

        // Concurrent `note_quiet` + `clear_quiet_batched` never drops an invalidation when `active_note > 0`.
        let p_race = pages[3];
        let ep1 = soft_clear_epoch();
        let _active = QUIET_LOCKS[p_race & (QUIET_STRIPES - 1)]
            .active_note
            .fetch_add(1, Ordering::SeqCst);
        let stripe_guard = QUIET_LOCKS[p_race & (QUIET_STRIPES - 1)]
            .lock
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let handle = std::thread::spawn(move || {
            quiet_lost_if_soft(&[p_race]);
        });
        std::thread::sleep(std::time::Duration::from_millis(5));
        assert!(SOFT.get(p_race));
        QUIET.set(p_race, true);
        drop(stripe_guard);
        QUIET_LOCKS[p_race & (QUIET_STRIPES - 1)]
            .active_note
            .fetch_sub(1, Ordering::Release);
        handle.join().unwrap();
        assert!(!QUIET.get(p_race));

        // Clearing SOFT via clear_bit + batch advances `soft_clear_epoch` and invalidates `soft_clear_unchanged`.
        title_memory_soft_clear_bit(base_addr);
        let ep2 = soft_clear_epoch();
        assert!(ep2 > ep1);
        assert!(!soft_clear_unchanged(ep1));
        title_memory_soft_batch(&addrs, &[]);
        assert!(soft_clear_epoch() > ep2);
        assert!(!soft_clear_unchanged(ep2));
    }

    #[test]
    fn title_memory_leaving_batch_and_sharded_coming_cross_boundaries() {
        let _one = crate::watch::one_test_at_a_time();
        let base_page = 0x55_0000usize;
        let base_addr = base_page * PAGE;
        // Cross 16-page COMING shards and 64-page LEAVING words, with unordered duplicates.
        let addrs = [
            (base_page + 65) * PAGE,
            (base_page + 1) * PAGE,
            (base_page + 63) * PAGE,
            (base_page + 1) * PAGE,
            (base_page + 64) * PAGE,
        ];
        title_memory_leaving_batch(&addrs, true);
        for p in [1usize, 63, 64, 65] {
            assert!(LEAVING.get(base_page + p), "expected leaving page {p}");
        }
        assert!(leaving(base_addr + PAGE, base_addr + 66 * PAGE));
        title_memory_leaving_batch(&[(base_page + 1) * PAGE, (base_page + 64) * PAGE], false);
        assert!(!LEAVING.get(base_page + 1));
        assert!(LEAVING.get(base_page + 63));
        assert!(!LEAVING.get(base_page + 64));
        assert!(LEAVING.get(base_page + 65));
        title_memory_leaving_batch(&addrs, false);
        assert!(!leaving(base_addr, base_addr + 70 * PAGE));

        // Multi-shard COMING span across 20 pages (> 16-page shard boundary).
        let mark = coming_seq();
        let c1 = title_memory_coming(&[(base_addr, 20 * PAGE)]);
        let c2 = title_memory_coming(&[(base_addr + 15 * PAGE, 4 * PAGE)]);
        assert!(coming_since(base_addr, base_addr + 20 * PAGE, mark));
        for p in 0..20 {
            assert!(COMING_BITS.get(base_page + p));
        }
        drop(c1);
        for p in 15..19 {
            assert!(COMING_BITS.get(base_page + p), "refcount > 0 at {p}");
        }
        assert!(!COMING_BITS.get(base_page + 14));
        assert!(!COMING_BITS.get(base_page + 19));
        drop(c2);
        assert!(!COMING_BITS.any_in(base_page, base_page + 20));
    }
}

#[cfg(test)]
#[path = "soft_tests.rs"]
mod tests;
