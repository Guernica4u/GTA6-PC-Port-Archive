//! A software page table for streamed memory (`VICTORY_SOFT_PAGES`).
//!
//! The title streams its textures by having the GPU copy mappings into its
//! tiled heap (`CopyPageMappingsBatchX`, about 6,000 pages a second while
//! driving) from its page pool, a range it mapped all of its physical pages
//! at once, at the start. Each page was a view of its own (`MapViewOfFile3`) and an
//! unmapping (`UnmapViewOfFile2`), system calls that wait for the process's
//! one address-space lock: 0.15-2 ms a page while the world streams in, the
//! copier's backlog held DirectStorage's status entries, and the title froze
//! for seconds.
//!
//! On the console a page-mapping copy changes the GPU's page tables only:
//! "CPU page tables are unmodified by this API" (the GDK's
//! `CopyPageMappingsX` remarks). The title's processor never reads or writes
//! a copy's destination; what does here is ours: texture refreshes, the
//! kernel's copies of title memory, what shaders wrote put back. So with
//! the switch a copy's destination pages are only noted here, page by page
//! (the physical page each shows), in the call, with no system call:
//! - our GPU side reads and writes them through this table
//!   (`victory_gpu::use_soft_pages`, [`read_write`]: into the section's own
//!   view, never the address), and is told of each change as of a mapping
//!   (`title_memory_unmapping`, `_remapped`, `_view`, `_soft`);
//! - a processor access to such a page (anyone's: a title thread's, or ours
//!   in place) faults, and the page is mapped then ([`fault`], one
//!   `MapViewOfFile3`); a later change of a page so mapped unmaps it;
//! - status entries wait for nothing: no copy is left to do.
//!
//! `VICTORY_SOFT_PAGES=2` also takes the title's own maps into its page
//! pool (the reservations copies take their pages from) this way: they are
//! mapped when the title's processor first touches them. Unset or `0`: off.
//! (Grand Theft Auto VI makes one such map, before the first copy: level 2
//! takes nothing of it. Until 2026-11-28 this text had the title map into
//! the pool with `XMemMapPhysicalPagesScatter`; it does not.)
//!
//! **The title's scattered maps** (`VICTORY_SOFT_TITLE_MAPS`, [`aside`]). With
//! `XMemMapPhysicalPagesScatter` it maps pages at a third range, the
//! processor's view of the tiled heap, a page where the GPU's view has it too
//! (game_scarlett_master.exe 1.0.2.1: +0xf2c470, in the submission of a batch
//! of reads, under its batch ring's lock; of its kinds of page operations
//! those of textures change the GPU's view alone, so what is mapped here is
//! what its processor reads: models and the like). It holds the lock while
//! this runs, a page a system call or two, each of which waits for some 0.2
//! to 0.3 ms at times, and its texture streaming waits for the lock: in
//! play-20261128-194129 for 34 s, "the ring's lock held by another thread" at
//! 75 to 92 % of its passes.
//!
//! With the switch no system call is made in that call: what is mapped goes
//! into the table, what is unmapped is taken out of every note at once and
//! unmapped by a thread of ours ([`Leaving`]). `1`: that thread also maps what
//! went in, in order, so that the title finds most of it mapped; `2`: pages
//! are mapped when touched, and before kernel writes, alone. Unset or `0`:
//! off. What makes it sound:
//! - nothing is mapped at an address whose old view is not gone: a map there
//!   waits for that, or unmaps it itself ([`settle`]), and so does every other
//!   way of mapping there ([`take`], [`freed`]);
//! - until then what still shows the old page is an address the title has
//!   unmapped;
//! - a page in the table that nothing maps yet faults, whoever touches it
//!   ([`fault`]), and it is mapped, or waited for, then;
//! - DirectStorage writes into pages, not addresses (its page lists), and
//!   whoever is told of writes is told at the addresses the table shows.

use std::cell::Cell;
use std::collections::{BTreeMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, AtomicUsize, Ordering};
use std::sync::{Condvar, Mutex, RwLock};

use super::{PAGE, Physical, Slice};

/// `VICTORY_SOFT_PAGES`: 0 off, 1 page-mapping copies, 2 also the title's
/// maps into its page pool.
pub(super) fn level() -> u8 {
    const UNSET: u8 = u8::MAX;
    static LEVEL: AtomicU8 = AtomicU8::new(UNSET);
    match LEVEL.load(Ordering::Relaxed) {
        UNSET => {
            // (Read by the GPU side, which takes the same path:
            // docs/streaming-paths.md.)
            let level = victory_gpu::soft_pages_level();
            LEVEL.store(level, Ordering::Relaxed);
            if level > 0 {
                tracing::info!(
                    level,
                    "page-mapping copies (and with 2 the title's maps into its page pool) go into a table of ours, pages mapped when touched (VICTORY_SOFT_PAGES)"
                );
            } else {
                tracing::info!(
                    "streaming as at 2026-11-27 11:55: the page copier, the title's maps, DirectStorage and textures copied back of that build \
                     (VICTORY_SOFT_PAGES off; =1 for the table of streamed pages; docs/streaming-paths.md)"
                );
            }
            level
        }
        level => level,
    }
}

/// A page the table shows: its physical page, whether a view of it is
/// mapped at the address (a fault asked for it), and whether the
/// placeholder there is the page's own (no cut needed to map it).
struct Entry {
    slice: Slice,
    mapped: AtomicBool,
    own: AtomicBool,
    /// A thread maps it now, with no lock held ([`map_now`]): nobody changes
    /// the entry until it is done ([`free_of`]).
    busy: AtomicBool,
    /// Set only while `map_now()` is actively mapping this entry (cleared in
    /// `Mapping::drop`), never by `ClearAddedBusy`, so `told_mapped_batch`
    /// never spins on a batch-inserted entry.
    mapping: AtomicBool,
}

/// Contiguous-region shards for the soft page table: each shard covers
/// `1 << TABLE_SHARD_SHIFT` (256) 64 KiB pages (16 MiB), matching
/// `victory_gpu::soft::STAMPS`. Eliminates global `TABLE.write()` lock convoys
/// and false global `TABLE_EPOCH` invalidations when unrelated streaming pages
/// are faulted or remapped elsewhere in the 24 GiB VA space.
const TABLE_SHARDS: usize = 256;
const TABLE_SHARD_SHIFT: usize = 8;
const TABLE_FULL_CYCLE: usize = TABLE_SHARDS << TABLE_SHARD_SHIFT;

#[repr(align(64))]
struct TableShard {
    map: RwLock<BTreeMap<usize, Entry>>,
    /// Per-shard epoch incremented before (even -> odd) and after (odd -> even)
    /// every write lock: lets [`read_write`] and [`read_write_run_with`] serve
    /// cached lookups from TLS without touching `RwLock` or walking `BTreeMap`.
    epoch: AtomicU64,
    /// Number of entries in this shard whose `busy` bit is currently `true`.
    busy_count: AtomicUsize,
}

impl TableShard {
    const fn new() -> Self {
        Self {
            map: RwLock::new(BTreeMap::new()),
            epoch: AtomicU64::new(2),
            busy_count: AtomicUsize::new(0),
        }
    }
}

/// The pages the table shows, by address, partitioned across [`TABLE_SHARDS`]
/// contiguous 16 MiB shards. At most one shard lock is ever held at a time.
/// Taken after [`super::PHYSICAL`] and the GPU side's change of mapping where
/// those are taken; the GPU side is never told anything with it held (it may
/// hold its own locks and ask to read through the table).
static TABLES: [TableShard; TABLE_SHARDS] = [const { TableShard::new() }; TABLE_SHARDS];
/// Whether the table ever showed a page: the hot paths' way out.
static ANY: AtomicBool = AtomicBool::new(false);

#[inline]
fn table_shard_index(page_addr: usize) -> usize {
    ((page_addr / PAGE) >> TABLE_SHARD_SHIFT) & (TABLE_SHARDS - 1)
}

fn table_shard(shard: usize) -> std::sync::RwLockReadGuard<'static, BTreeMap<usize, Entry>> {
    TABLES[shard].map.read().unwrap_or_else(|e| e.into_inner())
}

struct TableMut {
    shard: usize,
    guard: std::sync::RwLockWriteGuard<'static, BTreeMap<usize, Entry>>,
}

impl std::ops::Deref for TableMut {
    type Target = BTreeMap<usize, Entry>;
    fn deref(&self) -> &Self::Target {
        &self.guard
    }
}

impl std::ops::DerefMut for TableMut {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.guard
    }
}

impl Drop for TableMut {
    fn drop(&mut self) {
        // Odd -> even before releasing the shard write lock: any reader that
        // runs after this lock drops observes the new even epoch.
        TABLES[self.shard].epoch.fetch_add(1, Ordering::Release);
    }
}

fn table_shard_mut(shard: usize) -> TableMut {
    let guard = TABLES[shard].map.write().unwrap_or_else(|e| e.into_inner());
    // Even -> odd while mutating: concurrent TLS readers fall back to `TABLES`.
    TABLES[shard].epoch.fetch_add(1, Ordering::AcqRel);
    TableMut { shard, guard }
}

/// Visits contiguous 16 MiB shard chunks covering `[first_addr, end_addr)` in
/// strictly ascending address order (even for spans wider than 1 GiB).
fn for_table_shards_ordered(first_addr: usize, end_addr: usize, mut f: impl FnMut(usize, usize, usize) -> bool) -> bool {
    if first_addr >= end_addr {
        return true;
    }
    let first_page = first_addr / PAGE;
    let last_page = end_addr.div_ceil(PAGE);
    let mut cur_page = first_page;
    while cur_page < last_page {
        let chunk_end_page = ((cur_page >> TABLE_SHARD_SHIFT) + 1)
            .checked_shl(TABLE_SHARD_SHIFT as u32)
            .map_or(last_page, |next| next.min(last_page));
        let shard = (cur_page >> TABLE_SHARD_SHIFT) & (TABLE_SHARDS - 1);
        let lo = cur_page * PAGE;
        let hi = chunk_end_page.saturating_mul(PAGE).min(end_addr);
        if !f(shard, lo, hi) {
            return false;
        }
        cur_page = chunk_end_page;
    }
    true
}

/// Visits every shard covering byte range `[first_addr, end_addr)` (with
/// `first_addr` page-aligned), passing `(shard, chunk_lo, chunk_hi)` and
/// stopping early if `f` returns `false`.
fn for_table_shards_in(first_addr: usize, end_addr: usize, mut f: impl FnMut(usize, usize, usize) -> bool) -> bool {
    if first_addr >= end_addr {
        return true;
    }
    let first_page = first_addr / PAGE;
    let last_page = end_addr.div_ceil(PAGE);
    if last_page - first_page > TABLE_FULL_CYCLE {
        for shard in 0..TABLE_SHARDS {
            if !f(shard, first_addr, end_addr) {
                return false;
            }
        }
        return true;
    }
    for_table_shards_ordered(first_addr, end_addr, f)
}

const SOFT_CACHE_LEN: usize = 4096;

struct SoftCacheSlot {
    page: usize,
    epoch: u64,
    section: std::sync::Weak<super::Section>,
    index: usize,
    /// Non-zero once `Section::window(index, 1)` succeeded for this committed
    /// slice (monotonic for the lifetime of `section`).
    window_at: usize,
}

impl Default for SoftCacheSlot {
    fn default() -> Self {
        Self {
            page: usize::MAX,
            epoch: 0,
            section: std::sync::Weak::new(),
            index: 0,
            window_at: 0,
        }
    }
}

#[inline]
fn soft_cache_index(page: usize) -> usize {
    let p = page / PAGE;
    (p ^ (p >> 12)) & (SOFT_CACHE_LEN - 1)
}

fn soft_cache_put(slot_idx: usize, page: usize, epoch: u64, slice: &Slice, window_at: usize) {
    SOFT_CACHE.with(|cell| {
        if let Ok(mut cache) = cell.try_borrow_mut() {
            let slots = cache.get_or_insert_with(|| {
                (0..SOFT_CACHE_LEN).map(|_| SoftCacheSlot::default()).collect::<Vec<_>>().into_boxed_slice()
            });
            let slot = &mut slots[slot_idx];
            if std::ptr::eq(slot.section.as_ptr(), std::sync::Arc::as_ptr(&slice.section)) {
                slot.page = page;
                slot.epoch = epoch;
                slot.index = slice.index;
                slot.window_at = window_at;
            } else {
                *slot = SoftCacheSlot {
                    page,
                    epoch,
                    section: std::sync::Arc::downgrade(&slice.section),
                    index: slice.index,
                    window_at,
                };
            }
        }
    });
}

thread_local! {
    /// This thread holds [`TABLE`] for a change: a fault now is not one to
    /// take here (it would wait for itself).
    static CHANGING: Cell<bool> = const { Cell::new(false) };
    /// Direct-mapped TLS cache for [`read_write`] and [`read_write_run_with`]
    /// hits, validated by per-shard [`TableShard::epoch`] and holding
    /// `Weak<Section>` so sections drop immediately when freed.
    static SOFT_CACHE: std::cell::RefCell<Option<Box<[SoftCacheSlot]>>> = const { std::cell::RefCell::new(None) };
}

/// Since the copier's last line, by index: 0 pages changed in the table,
/// 1 of them left as they were (the same page), 2 page-mapping copies done
/// in the table, 3 the title's maps done in it (level 2), 4 faults that
/// mapped a page, 5 nanoseconds in them, 6 pages unmapped because the table
/// changed them after a fault, 7 views of before taken away for the table,
/// 8 pages handed back to ordinary mapping (the title mapped them itself),
/// 9 pages mapped before a kernel write into them, 10 faults on pages the
/// table showed and could not map, 11 faults of the title's own code (its
/// image), 12 reads through the table answered with zeros because the page
/// was never committed anywhere, 13 reads through it that found only zeros;
/// of the title's scattered maps ([`aside`]): 14 pages put in the table, 15
/// views left to be unmapped, 16 of them unmapped in a call of the title's
/// after all, 17 pages mapped beside it, 18 maps at an address whose old view
/// was still to go, 19 of them of the page that view shows, 20 microseconds
/// since those views were left, in all; 21 nanoseconds the calls waited for
/// the page lock, 22 for the change of mapping, 23 for old views to go, 24
/// microseconds in the unmappings beside the title, 25 how many those were,
/// 26 views that left and were unmapped in one call (a page over another), 27
/// pages DirectStorage wrote straight into ([`writes_pages`]); of
/// [`victory_gpu::soft_told`]: 28 nanoseconds in telling once more, 29 waiting
/// for mappings ([`told_mapped`]), 30 marking the pages bytes come into; 31
/// pages mapped before a kernel read of them.
static COUNTS: [AtomicU64; 32] = [const { AtomicU64::new(0) }; 32];
/// The longest of one call since the line, as 21, 22 and 23 of [`COUNTS`].
static LONGEST: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];

/// A call of the title's waited since `began`: `which` of [`LONGEST`].
fn waited(which: usize, began: std::time::Instant) {
    let ns = began.elapsed().as_nanos() as u64;
    count(21 + which, ns);
    LONGEST[which].fetch_max(ns, Ordering::Relaxed);
}

fn count(i: usize, n: u64) {
    COUNTS[i].fetch_add(n, Ordering::Relaxed);
}

/// `VICTORY_SOFT_TITLE_MAPS`: 0 off, 1 the title's scattered maps done beside
/// it, 2 done when touched (see the head of this file). Nothing with the table
/// off.
pub(super) fn aside() -> u8 {
    const UNSET: u8 = u8::MAX;
    static ASIDE: AtomicU8 = AtomicU8::new(UNSET);
    #[cfg(test)]
    if let Some(level) = ASIDE_IN_TEST.get() {
        return level;
    }
    match ASIDE.load(Ordering::Relaxed) {
        UNSET => {
            let asked = std::env::var("VICTORY_SOFT_TITLE_MAPS").ok().and_then(|v| v.trim().parse().ok()).unwrap_or(0u8).min(2);
            let aside = if level() == 0 { 0 } else { asked };
            ASIDE.store(aside, Ordering::Relaxed);
            if aside > 0 {
                tracing::info!(aside, "the title's scattered maps go into the table of streamed pages, their system calls beside it (VICTORY_SOFT_TITLE_MAPS)");
            }
            aside
        }
        aside => aside,
    }
}

#[cfg(test)]
thread_local! {
    static ASIDE_IN_TEST: Cell<Option<u8>> = const { Cell::new(None) };
}

/// Whether the title's scattered maps of `pages` (addresses) are done beside
/// it: all of them whole pages of reservations of its own.
pub(super) fn takes_scatter(pages: impl IntoIterator<Item = usize>) -> bool {
    aside() > 0 && pages.into_iter().all(|at| at % PAGE == 0 && reservation(at).is_some())
}

/// A view that leaves ([`Leaving`]).
struct Left {
    /// A thread unmaps it now.
    begun: bool,
    /// Windows refused to unmap it ([`Unmapped::Stays`]): the old view is
    /// there, and nothing can touch it. Tried again by whoever maps there.
    stays: bool,
    /// When it was left, and the page it shows (its section and its place
    /// there), for the line.
    since: std::time::Instant,
    shows: (usize, usize),
}

/// Views the title has unmapped that are still to be unmapped, by us: nothing
/// notes them any more. A leaf lock: nothing is asked with it held.
struct Leaving {
    /// By address.
    views: std::collections::HashMap<usize, Left, Fixed>,
    /// What is done: a page's own placeholder, to be noted as one
    /// ([`Physical::holes`]) by who holds [`super::PHYSICAL`] next.
    holes: Vec<usize>,
}

static LEAVING: Mutex<Leaving> = Mutex::new(Leaving { views: std::collections::HashMap::with_hasher(Fixed), holes: Vec::new() });
/// Something of [`LEAVING`] is done.
static LEFT: Condvar = Condvar::new();
/// How many are in [`LEAVING`] (the way out of those that find none).
static LEAVES: AtomicUsize = AtomicUsize::new(0);
/// How many entries in [`LEAVING`] currently have `stays == true`.
static STAYS_COUNT: AtomicUsize = AtomicUsize::new(0);

/// A hasher that needs no keys made at run time (addresses of 64 KiB pages).
#[derive(Clone, Copy, Default)]
struct Fixed;

struct FixedHasher(u64);

impl std::hash::BuildHasher for Fixed {
    type Hasher = FixedHasher;
    fn build_hasher(&self) -> FixedHasher {
        FixedHasher(0)
    }
}

impl std::hash::Hasher for FixedHasher {
    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.0 = (self.0 ^ u64::from(b)).wrapping_mul(0x9e37_79b9_7f4a_7c15);
        }
    }
    fn finish(&self) -> u64 {
        self.0 ^ self.0 >> 32
    }
}

fn leaving() -> std::sync::MutexGuard<'static, Leaving> {
    LEAVING.lock().unwrap_or_else(|e| e.into_inner())
}

/// Unmaps the leaving view at `at` if nobody has: whether this thread did.
/// Under no lock: who reads title memory in place does not take the page for
/// there ([`victory_gpu::title_memory_leaving`]), and who did when it was left
/// was waited for by the call that left it. (For a few commits of 2026-11-28
/// the threads beside the title took the change of mapping for each view
/// instead: one unmapping at a time, with the readers in place and the title's
/// calls waiting for it.)
///
/// If Windows will not unmap it ([`Unmapped::Stays`]) it stays noted as a view
/// that leaves, so nobody takes the page for there, and untouchable, so nobody
/// reads the old page there; who waited for it goes on without it (no wait
/// begins for such a one), and who maps there tries again ([`map_now`]).
static LEFT_WAITERS: AtomicUsize = AtomicUsize::new(0);

struct LeftWaitGuard;

impl LeftWaitGuard {
    #[inline]
    fn enter() -> Self {
        LEFT_WAITERS.fetch_add(1, Ordering::Relaxed);
        Self
    }
}

impl Drop for LeftWaitGuard {
    #[inline]
    fn drop(&mut self) {
        LEFT_WAITERS.fetch_sub(1, Ordering::Relaxed);
    }
}

fn leave_now(at: usize) -> Left3 {
    leave_now_own(at, true).0
}

fn leave_now_own(at: usize, mark_absent: bool) -> (Left3, bool) {
    match leaving().views.get_mut(&at) {
        Some(left) if !left.begun => left.begun = true,
        _ => return (Left3::Others, false),
    }
    // (Should what follows panic, the view is there to be unmapped again and
    // who waits for it wakes: nobody would otherwise.)
    let begun = Begun(at);
    #[cfg(test)]
    PAUSE_LEAVING.pass(at);
    #[cfg(test)]
    panic_at(at);
    let unmapped = unmap_for_good(at);
    std::mem::forget(begun);
    if mark_absent && matches!(unmapped, Unmapped::Own | Unmapped::Gone) {
        victory_gpu::title_memory_left_absent(at, PAGE);
    }
    let own = unmapped == Unmapped::Own;
    let mut l = leaving();
    if unmapped == Unmapped::Stays {
        if let Some(left) = l.views.get_mut(&at) {
            left.begun = false;
            if !left.stays {
                left.stays = true;
                STAYS_COUNT.fetch_add(1, Ordering::Release);
            }
        }
        let wake = LEFT_WAITERS.load(Ordering::Relaxed) > 0;
        drop(l);
        if wake {
            LEFT.notify_all();
        }
        return (Left3::Stays, false);
    }
    if own {
        // Strict lock order: `LEAVING` -> `TABLES`. Take read lock so `SOFT_CACHE`
        // epochs are not bumped for an atomic `own` bit update.
        let table = table_shard(table_shard_index(at));
        if let Some(e) = table.get(&at)
            && !e.mapped.load(Ordering::Acquire)
        {
            e.own.store(true, Ordering::Release);
        } else {
            l.holes.push(at);
        }
    }
    // (The page is not there any more: its bit goes before its note.)
    victory_gpu::title_memory_leaving(at, false);
    if l.views.remove(&at).is_some_and(|old| old.stays) {
        STAYS_COUNT.fetch_sub(1, Ordering::Release);
    }
    LEAVES.fetch_sub(1, Ordering::Release);
    let wake = LEFT_WAITERS.load(Ordering::Relaxed) > 0;
    drop(l);
    if wake {
        LEFT.notify_all();
    }
    (Left3::Done, own)
}

/// A view this thread has begun to unmap, until it is done ([`leave_now`]).
struct Begun(usize);

impl Drop for Begun {
    fn drop(&mut self) {
        let mut l = leaving();
        if let Some(left) = l.views.get_mut(&self.0) {
            left.begun = false;
        }
        let wake = LEFT_WAITERS.load(Ordering::Relaxed) > 0;
        drop(l);
        if wake {
            LEFT.notify_all();
        }
    }
}

/// What [`leave_now`] did: unmapped the view, found none that was its to
/// unmap, or could not.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Left3 {
    Done,
    Others,
    Stays,
}

/// [`leave_now`] by a thread beside the title.
fn leave_beside(at: usize) {
    leave_beside_with(at, true);
}

fn leave_beside_with(at: usize, mark_absent: bool) {
    #[cfg(test)]
    PAUSE_BESIDE.pass(at);
    let began = std::time::Instant::now();
    if leave_now_own(at, mark_absent).0 == Left3::Done {
        count(24, began.elapsed().as_micros() as u64);
        count(25, 1);
    }
}

/// The views still to be unmapped at the addresses `wanted` maps a page at,
/// before the call that maps them takes a lock: the threads beside the title
/// are asked for them ahead of everything else, this thread does its share,
/// and those being unmapped are waited for. What comes to leave after this is
/// the locked call's ([`settle`]).
fn settle_ahead_items(items: impl IntoIterator<Item = (usize, Option<(usize, usize)>)>) {
    if LEAVES.load(Ordering::Acquire) == 0 {
        return;
    }
    let mut asked: Vec<usize> = {
        let l = leaving();
        let mut asked = Vec::new();
        for (at, shows) in items {
            if let Some(left) = l.views.get(&at) {
                if let Some(shows) = shows {
                    count(18, 1);
                    count(19, u64::from(left.shows == shows));
                    count(20, left.since.elapsed().as_micros() as u64);
                }
                asked.push(at);
            }
        }
        asked
    };
    if asked.is_empty() {
        return;
    }
    asked.sort_unstable();
    asked.dedup();
    let _wait_urgent = (asked.len() > 16).then(LeftWaitGuard::enter);
    if asked.len() > 16 {
        let mut queue = BESIDE.0.lock().unwrap_or_else(|e| e.into_inner());
        let push_n = asked.len() / 2;
        for &at in &asked[asked.len() - push_n..] {
            queue.urgent_unmap.push_front(at);
        }
        let wake = queue.sleeping > 0;
        drop(queue);
        if wake {
            BESIDE.1.notify_all();
        }
    }
    for &at in &asked {
        if leave_now_own(at, false).0 == Left3::Done {
            count(16, 1);
        }
    }
    let mut l = leaving();
    if asked.iter().any(|at| l.views.get(at).is_some_and(|left| left.begun)) {
        let _wait_tail = if _wait_urgent.is_none() {
            Some(LeftWaitGuard::enter())
        } else {
            None
        };
        while asked.iter().any(|at| l.views.get(at).is_some_and(|left| left.begun)) {
            l = LEFT.wait(l).unwrap_or_else(|e| e.into_inner());
        }
    }
}

fn settle_ahead(wanted: &[(usize, Option<Slice>)]) {
    if LEAVES.load(Ordering::Acquire) == 0 {
        return;
    }
    settle_ahead_items(wanted.iter().filter_map(|(at, want)| {
        want.as_ref().map(|w| (*at, Some(shows_page(w))))
    }));
}

/// The page `slice` is, to compare.
fn shows_page(slice: &Slice) -> (usize, usize) {
    (std::sync::Arc::as_ptr(&slice.section) as usize, slice.index)
}

/// No view leaves `[base, base + len)` any more: those still to be unmapped
/// there are, by this thread or by the one that does it now. And every
/// placeholder left so, anywhere, is noted. With [`super::PHYSICAL`] held.
fn settle(physical: &mut Physical, base: usize, len: usize) {
    if LEAVES.load(Ordering::Acquire) != 0 && len != 0 {
        let (first, end) = (base - base % PAGE, base.saturating_add(len));
        // (By the address for a few pages, by what leaves for many; not those
        // Windows would not unmap just now.)
        let mut stay: Vec<usize> = Vec::new();
        loop {
            let mut l = leaving();
            let there = if end - first <= 64 * PAGE {
                (first..end).step_by(PAGE).find(|at| l.views.contains_key(at) && !stay.contains(at))
            } else {
                l.views.keys().copied().find(|at| (first..end).contains(at) && !stay.contains(at))
            };
            let Some(at) = there else { break };
            if l.views.get(&at).is_some_and(|left| left.begun) {
                let _wait = LeftWaitGuard::enter();
                l = LEFT.wait(l).unwrap_or_else(|e| e.into_inner());
                drop(_wait);
                drop(l);
                continue;
            }
            drop(l);
            match leave_now(at) {
                Left3::Done => count(16, 1),
                Left3::Stays => stay.push(at),
                Left3::Others => {}
            }
        }
    }
    let holes = std::mem::take(&mut leaving().holes);
    for at in holes {
        physical.holes.insert(at, PAGE);
    }
}

/// Tests that ask the system what is at an address: until nothing is left to
/// be unmapped beside the title. (Not for ever: a test that fails with a view
/// left is not to hang the others.)
#[cfg(test)]
pub(super) fn settled() {
    let began = std::time::Instant::now();
    while LEAVES.load(Ordering::Acquire) != 0 {
        assert!(began.elapsed().as_secs() < 30, "views are left that nothing unmaps");
        std::thread::yield_now();
    }
}

/// What the threads beside the title are to do, by address. Urgent unmappings
/// (awaited by [`settle_ahead`]) first, then ahead mappings (to prevent faults),
/// then lazy background unmappings (throttled when a foreground soft fault is active).
struct Work {
    urgent_unmap: VecDeque<usize>,
    map: VecDeque<usize>,
    unmap: VecDeque<usize>,
    sleeping: usize,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum WorkKind {
    UrgentUnmap,
    Map,
    LazyUnmap,
}

static BESIDE: (Mutex<Work>, Condvar) = (
    Mutex::new(Work {
        urgent_unmap: VecDeque::new(),
        map: VecDeque::new(),
        unmap: VecDeque::new(),
        sleeping: 0,
    }),
    Condvar::new(),
);

static BESIDE_SLEEPING: AtomicUsize = AtomicUsize::new(0);

/// Foreground soft faults currently inside [`map_now`].
static FAULT_IN_FLIGHT: AtomicUsize = AtomicUsize::new(0);
/// Background lazy unmaps currently running on [`BESIDE`] workers.
static BG_UNMAP_IN_FLIGHT: AtomicUsize = AtomicUsize::new(0);

struct FaultGuard;

impl FaultGuard {
    fn enter() -> Self {
        FAULT_IN_FLIGHT.fetch_add(1, Ordering::SeqCst);
        Self
    }
}

impl Drop for FaultGuard {
    fn drop(&mut self) {
        if FAULT_IN_FLIGHT.fetch_sub(1, Ordering::SeqCst) == 1
            && BESIDE_SLEEPING.load(Ordering::SeqCst) > 0
        {
            BESIDE.1.notify_all();
        }
    }
}

struct BgUnmapGuard;

impl BgUnmapGuard {
    fn enter() -> Self {
        BG_UNMAP_IN_FLIGHT.fetch_add(1, Ordering::SeqCst);
        Self
    }
}

impl Drop for BgUnmapGuard {
    fn drop(&mut self) {
        BG_UNMAP_IN_FLIGHT.fetch_sub(1, Ordering::SeqCst);
        if BESIDE_SLEEPING.load(Ordering::SeqCst) > 0 {
            BESIDE.1.notify_all();
        }
    }
}

/// How many threads unmap and map beside the title. More are no faster: an
/// unmapping takes the longer the more threads unmap at once (`leave_bench`).
const BESIDE_THREADS: usize = 2;

fn beside(unmap: &[usize], map: &[usize]) {
    if unmap.is_empty() && map.is_empty() {
        return;
    }
    static THREADS: std::sync::Once = std::sync::Once::new();
    THREADS.call_once(|| {
        victory_gpu::register_vp_done_wake(|| {
            if BESIDE_SLEEPING.load(Ordering::SeqCst) > 0 {
                BESIDE.1.notify_all();
            }
        });
        for n in 0..BESIDE_THREADS {
            let _ = std::thread::Builder::new().name(format!("victory-maps-{n}")).spawn(|| {
                victory_gpu::keep_on_other_cores("soft maps");
                loop {
                    let (at, kind, _unmap_guard) = {
                        let mut queue = BESIDE.0.lock().unwrap_or_else(|e| e.into_inner());
                        loop {
                            if !queue.urgent_unmap.is_empty() {
                                let at = queue.urgent_unmap.pop_front().unwrap();
                                break (at, WorkKind::UrgentUnmap, Some(BgUnmapGuard::enter()));
                            }
                            if !queue.map.is_empty() && LEFT_WAITERS.load(Ordering::Relaxed) == 0 {
                                let paused =
                                    FAULT_IN_FLIGHT.load(Ordering::SeqCst) > 0 || victory_gpu::watch_vp_active();
                                if !paused {
                                    let at = queue.map.pop_front().unwrap();
                                    break (at, WorkKind::Map, None);
                                }
                                if queue.unmap.is_empty() {
                                    queue.sleeping += 1;
                                    BESIDE_SLEEPING.fetch_add(1, Ordering::SeqCst);
                                    // Re-check after publishing `BESIDE_SLEEPING` so dropping guards never skip notify.
                                    let still_paused =
                                        FAULT_IN_FLIGHT.load(Ordering::SeqCst) > 0 || victory_gpu::watch_vp_active();
                                    if still_paused && !queue.map.is_empty() && queue.urgent_unmap.is_empty() {
                                        let (g, _) = BESIDE
                                            .1
                                            .wait_timeout(queue, std::time::Duration::from_micros(250))
                                            .unwrap_or_else(|e| e.into_inner());
                                        queue = g;
                                    }
                                    queue.sleeping -= 1;
                                    BESIDE_SLEEPING.fetch_sub(1, Ordering::Relaxed);
                                    continue;
                                }
                            }
                            if !queue.unmap.is_empty() {
                                let check_pause = |qlen: usize| {
                                    let fg_waiting = LEFT_WAITERS.load(Ordering::Relaxed) > 0;
                                    let bg_busy = BG_UNMAP_IN_FLIGHT.load(Ordering::SeqCst) > 0;
                                    let fg_vp =
                                        !fg_waiting && victory_gpu::watch_vp_active() && (bg_busy || qlen < 64);
                                    let fault_pause = !fg_waiting
                                        && FAULT_IN_FLIGHT.load(Ordering::SeqCst) > 0
                                        && (bg_busy || qlen < 32);
                                    let cap_serial = cfg!(not(test)) && !fg_waiting && bg_busy && qlen < 16;
                                    fg_vp || fault_pause || cap_serial
                                };
                                if check_pause(queue.unmap.len()) {
                                    queue.sleeping += 1;
                                    BESIDE_SLEEPING.fetch_add(1, Ordering::SeqCst);
                                    // Re-check after publishing `BESIDE_SLEEPING` to prevent missed-wakeup stalls.
                                    if queue.urgent_unmap.is_empty() && check_pause(queue.unmap.len()) {
                                        let (g, _) = BESIDE
                                            .1
                                            .wait_timeout(queue, std::time::Duration::from_micros(250))
                                            .unwrap_or_else(|e| e.into_inner());
                                        queue = g;
                                    }
                                    queue.sleeping -= 1;
                                    BESIDE_SLEEPING.fetch_sub(1, Ordering::Relaxed);
                                    continue;
                                }
                                let at = queue.unmap.pop_front().unwrap();
                                break (at, WorkKind::LazyUnmap, Some(BgUnmapGuard::enter()));
                            }
                            queue.sleeping += 1;
                            BESIDE_SLEEPING.fetch_add(1, Ordering::SeqCst);
                            queue = BESIDE.1.wait(queue).unwrap_or_else(|e| e.into_inner());
                            BESIDE_SLEEPING.fetch_sub(1, Ordering::Relaxed);
                            queue.sleeping -= 1;
                        }
                    };
                    let done = std::panic::catch_unwind(|| match kind {
                        WorkKind::UrgentUnmap => {
                            let _prio = victory_gpu::HighPriorityGuard::enter();
                            leave_beside_with(at, false)
                        }
                        WorkKind::LazyUnmap => {
                            if FAULT_IN_FLIGHT.load(Ordering::Acquire) > 0 {
                                std::thread::yield_now();
                            }
                            leave_beside(at);
                        }
                        WorkKind::Map => {
                            // (Touched meanwhile, or changed again: nothing.)
                            if table_shard(table_shard_index(at))
                                .get(&at)
                                .is_some_and(|e| !e.mapped.load(Ordering::Acquire) && !e.busy.load(Ordering::Acquire))
                                && map_now(at, false)
                            {
                                count(17, 1);
                            }
                        }
                    });
                    // (The marks are undone ([`Begun`], [`Mapping`]): who maps
                    // or touches there does it itself.)
                    if done.is_err() {
                        tracing::error!(
                            at = format_args!("{at:#x}"),
                            goes = kind != WorkKind::Map,
                            "a thread that maps and unmaps beside the title panicked: it goes on with the next"
                        );
                    }
                }
            });
        }
    });
    let mut queue = BESIDE.0.lock().unwrap_or_else(|e| e.into_inner());
    queue.unmap.extend(unmap);
    queue.map.extend(map);
    MOST_BESIDE[0].fetch_max((queue.urgent_unmap.len() + queue.unmap.len()) as u64, Ordering::Relaxed);
    MOST_BESIDE[1].fetch_max(queue.map.len() as u64, Ordering::Relaxed);
    let wake = queue.sleeping;
    drop(queue);
    if wake > 0 {
        if wake == 1 && unmap.len() + map.len() == 1 {
            BESIDE.1.notify_one();
        } else {
            BESIDE.1.notify_all();
        }
    }
}

/// The most there was to do beside the title since the line: unmappings,
/// mappings.
static MOST_BESIDE: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

/// The title's scattered maps since the line: calls, pages, nanoseconds in
/// them, the longest call (whichever way they are done).
pub(super) static SCATTERED: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];

/// The title's scattered maps of `wanted` (address, page number or 0), their
/// system calls beside it ([`takes_scatter`]); false if a page is not the
/// title's.
/// Waits until no page in `slices` is marked [`Entry::busy`] in `TABLES` before
/// `scatter_aside` takes [`super::PHYSICAL`] and `Remapping`.
fn build_shard_targets(pages: impl Iterator<Item = usize>) -> Vec<(usize, usize)> {
    let mut targets: Vec<(usize, usize)> = pages.map(|at| (table_shard_index(at), at)).collect();
    if targets.len() > 1 {
        targets.sort_unstable();
        targets.dedup();
    }
    targets
}

fn wait_not_busy_targets(targets: &[(usize, usize)]) {
    if targets.is_empty() {
        return;
    }
    let mut slow = Slow::new("pre-scatter busy wait");
    loop {
        let mut busy_at = None;
        let mut i = 0;
        while i < targets.len() {
            let shard = targets[i].0;
            let mut end = i + 1;
            while end < targets.len() && targets[end].0 == shard {
                end += 1;
            }
            if TABLES[shard].busy_count.load(Ordering::Acquire) == 0 {
                i = end;
                continue;
            }
            {
                let table = table_shard(shard);
                for &(_, at) in &targets[i..end] {
                    if table.get(&at).is_some_and(|e| e.busy.load(Ordering::Acquire)) {
                        busy_at = Some(at);
                        break;
                    }
                }
            }
            if busy_at.is_some() {
                break;
            }
            i = end;
        }
        let Some(at) = busy_at else {
            return;
        };
        slow.check(at);
        wait_while_entry_busy(table_shard_index(at), at, false);
    }
}

fn find_busy_page_targets(targets: &[(usize, usize)]) -> Option<usize> {
    let mut i = 0;
    while i < targets.len() {
        let shard = targets[i].0;
        let mut end = i + 1;
        while end < targets.len() && targets[end].0 == shard {
            end += 1;
        }
        if TABLES[shard].busy_count.load(Ordering::Acquire) == 0 {
            i = end;
            continue;
        }
        let table = table_shard(shard);
        for &(_, at) in &targets[i..end] {
            if table.get(&at).is_some_and(|e| e.busy.load(Ordering::Acquire)) {
                return Some(at);
            }
        }
        i = end;
    }
    None
}

fn wait_page_not_busy(at: usize) {
    let shard = table_shard_index(at);
    let mut slow = Slow::new("pre-check waiting on busy page");
    loop {
        {
            let table = table_shard(shard);
            if !table.get(&at).is_some_and(|e| e.busy.load(Ordering::Acquire)) {
                return;
            }
        }
        slow.check(at);
        wait_while_entry_busy(shard, at, false);
    }
}

pub(super) fn scatter_aside(wanted: &[(usize, usize)]) -> bool {
    super::lift_thread();
    let _prio = victory_gpu::HighPriorityGuard::enter();
    let _stall = victory_gpu::StallProbe::begin("soft_scatter_aside", wanted.len(), 0);
    let panel = victory_gpu::panel_log_enabled();
    let t_total = panel.then(std::time::Instant::now);
    let began_slices = panel.then(std::time::Instant::now);
    let (ok, slices) = slices_of(wanted);
    let t_slices = began_slices.map_or(0, |t| t.elapsed().as_micros() as u64);
    for &(at, _) in wanted {
        victory_gpu::title_memory_streamed(at, PAGE);
    }
    let _costed = super::Costed::begin(Some(wanted.len()));
    let began = std::time::Instant::now();
    settle_ahead(&slices);
    waited(2, began);
    let t_ahead = if panel { began.elapsed().as_micros() as u64 } else { 0 };
    let busy_targets = build_shard_targets(slices.iter().map(|&(at, _)| at));
    let mut t_pre_busy = 0u64;
    let mut t_find_busy = 0u64;
    let mut t_phys = 0u64;
    let mut t_remap = 0u64;
    let (mut physical, ranges, changing) = loop {
        let began_busy = panel.then(std::time::Instant::now);
        wait_not_busy_targets(&busy_targets);
        if let Some(t) = began_busy {
            t_pre_busy += t.elapsed().as_micros() as u64;
        }
        let began_phys = std::time::Instant::now();
        let p = super::physical();
        waited(0, began_phys);
        if panel {
            t_phys += began_phys.elapsed().as_micros() as u64;
        }
        let began_fb = panel.then(std::time::Instant::now);
        let found_busy = find_busy_page_targets(&busy_targets);
        if let Some(t) = began_fb {
            t_find_busy += t.elapsed().as_micros() as u64;
        }
        if let Some(busy_at) = found_busy {
            drop(p);
            let began_busy = panel.then(std::time::Instant::now);
            wait_page_not_busy(busy_at);
            if let Some(t) = began_busy {
                t_pre_busy += t.elapsed().as_micros() as u64;
            }
            continue;
        }
        // The pages of the call and the views reaching out of each (`reach`),
        // whose mapping changes: no read in place of them may meet it, and reads
        // of other bytes go on.
        let began_remap = std::time::Instant::now();
        let ranges: Vec<(usize, usize)> = wanted.iter().map(|&(at, _)| super::reach(&p, at, PAGE)).collect();
        let changing = victory_gpu::title_memory_remapping_of_ranges(&ranges);
        waited(1, began_remap);
        if panel {
            t_remap += began_remap.elapsed().as_micros() as u64;
        }
        let began_fb = panel.then(std::time::Instant::now);
        let found_busy = find_busy_page_targets(&busy_targets);
        if let Some(t) = began_fb {
            t_find_busy += t.elapsed().as_micros() as u64;
        }
        if let Some(busy_at) = found_busy {
            drop(changing);
            drop(p);
            let began_busy = panel.then(std::time::Instant::now);
            wait_page_not_busy(busy_at);
            if let Some(t) = began_busy {
                t_pre_busy += t.elapsed().as_micros() as u64;
            }
            continue;
        }
        break (p, ranges, changing);
    };
    let began_note = std::time::Instant::now();
    victory_gpu::title_memory_note_changing(&ranges);
    waited(1, began_note);
    if panel {
        t_remap += began_note.elapsed().as_micros() as u64;
    }
    let began_apply = panel.then(std::time::Instant::now);
    let tail = apply_aside_under_physical(&mut physical, slices, aside() == 1);
    drop(physical);
    let t_apply = began_apply.map_or(0, |t| t.elapsed().as_micros() as u64);
    let began_finish = panel.then(std::time::Instant::now);
    let (unmap, map, fsub) = finish_apply_aside(tail, panel);
    drop(changing);
    let t_finish = began_finish.map_or(0, |t| t.elapsed().as_micros() as u64);
    beside(&unmap, &map);
    if let Some(total) = t_total {
        let total_us = total.elapsed().as_micros() as u64;
        if total_us >= 2_000 {
            tracing::warn!(
                pages = wanted.len(),
                total_us,
                t_slices,
                t_ahead,
                t_pre_busy,
                t_find_busy,
                t_phys,
                t_remap,
                t_apply,
                t_finish,
                t_soft_bits = fsub.t_soft_bits,
                t_shown = fsub.t_shown,
                t_need_settle = fsub.t_need_settle,
                t_remapped = fsub.t_remapped,
                t_told = fsub.t_told,
                "SOFT_SCATTER_BREAKDOWN"
            );
        }
    }
    drop(_prio);
    ok
}

struct AsideTail {
    changed: Vec<(usize, Option<Slice>, Option<Slice>)>,
    soft_removed: Vec<usize>,
    clear_busy: ClearAddedBusy,
    defer_map: bool,
    dropped_slices: Vec<Slice>,
}

#[derive(Default)]
struct FinishSub {
    t_soft_bits: u64,
    t_shown: u64,
    t_need_settle: u64,
    t_remapped: u64,
    t_told: u64,
}

fn coalesce_views_batch(
    changed: &[(usize, Option<Slice>, Option<Slice>)],
) -> Vec<(usize, usize, usize, u64)> {
    let mut views_batch: Vec<(usize, usize, usize, u64)> = Vec::new();
    for (at, _, new) in changed {
        let Some(new) = new else {
            continue;
        };
        let handle = new.section.handle as usize;
        let offset = (new.index * PAGE) as u64;
        if let Some((prev_at, prev_len, prev_handle, prev_offset)) = views_batch.last_mut()
            && *prev_handle == handle
            && *prev_at + *prev_len == *at
            && *prev_offset + *prev_len as u64 == offset
        {
            *prev_len += PAGE;
        } else {
            views_batch.push((*at, PAGE, handle, offset));
        }
    }
    views_batch
}

/// Executes Phase 1 of [`apply_aside`] under [`super::PHYSICAL`] (updating
/// `physical.views`/`holes` and table shards while keeping new entries `busy`),
/// returning [`AsideTail`] so GPU/SHOWN work finishes after `physical` drops.
fn apply_aside_under_physical(
    physical: &mut Physical,
    wanted: Vec<(usize, Option<Slice>)>,
    defer_map: bool,
) -> AsideTail {
    hooks();
    let mut last: Vec<(usize, usize, Option<Slice>)> = wanted
        .into_iter()
        .enumerate()
        .map(|(seq, (at, slice))| (at, seq, slice))
        .collect();
    last.sort_unstable_by(|a, b| a.0.cmp(&b.0).then(b.1.cmp(&a.1)));
    last.dedup_by(|a, b| a.0 == b.0);
    settle(physical, 0, 0);
    // The views of before: a page's own goes as the table's do; a larger one
    // is cut here (it has to be mapped again around the page).
    let mut gone: Vec<(usize, Slice)> = Vec::new();
    let has_views_overlap = if physical.views.is_empty() || last.is_empty() {
        false
    } else {
        let first_at = last[0].0;
        let last_end = last[last.len() - 1].0.saturating_add(PAGE);
        let min_base = physical.views.first_key_value().map_or(usize::MAX, |(&b, _)| b);
        let max_end = physical
            .views
            .last_key_value()
            .map_or(0, |(&b, &(sz, _))| b.saturating_add(sz));
        last_end > min_base && first_at < max_end
    };
    if has_views_overlap {
        for &(at, _, _) in &last {
            let there = physical.views.range(..=at).next_back().filter(|(base, v)| at < **base + v.0).map(|(base, v)| (*base, v.0));
            match there {
                Some((base, PAGE)) if base == at => {
                    if let Some((_, slice)) = physical.views.remove(&at) {
                        gone.push((at, slice));
                    }
                    if !physical.holes.is_empty() {
                        physical.holes.remove(&at);
                    }
                }
                Some(_) => {
                    super::unmap(physical, at, PAGE);
                    count(7, 1);
                }
                None => {}
            }
        }
    }
    let mut dropped_slices: Vec<Slice> = Vec::with_capacity(gone.len());
    if !gone.is_empty() {
        let gone_refs: Vec<(usize, &Slice)> = gone.iter().map(|(at, s)| (*at, s)).collect();
        leaves_batch(&gone_refs);
    }
    let mut changed: Vec<(usize, Option<Slice>, Option<Slice>)> = Vec::with_capacity(last.len());
    let mut soft_removed: Vec<usize> = Vec::new();
    let mut soft_added: Vec<usize> = Vec::new();
    let mut all_leaves: Vec<(usize, Slice)> = Vec::new();
    let mut shard_pages: Vec<(usize, usize)> = Vec::new();
    let mut process_shard = |shard: usize, entries: &[(usize, usize, Option<Slice>)]| {
        shard_pages.clear();
        shard_pages.extend(entries.iter().map(|&(at, _, _)| (shard, at)));
        let shard_removed_start = soft_removed.len();
        let mut table = free_of_shard(shard, &shard_pages);
        let mut busy_delta = 0isize;
        CHANGING.set(true);
        for &(at, _, ref want) in entries {
            let was_view = gone.binary_search_by_key(&at, |g| g.0).ok();
            let mut own = !physical.holes.is_empty() && physical.holes.remove(&at) == Some(PAGE);
            let mut removed_pushed = false;
            let old = match table.entry(at) {
                std::collections::btree_map::Entry::Occupied(mut occ) => {
                    let same = {
                        let e = occ.get();
                        want.as_ref().is_some_and(|s| {
                            std::sync::Arc::ptr_eq(&e.slice.section, &s.section) && e.slice.index == s.index
                        })
                    };
                    if same {
                        if own {
                            physical.holes.insert(at, PAGE);
                        }
                        count(1, 1);
                        continue;
                    }
                    {
                        let e = occ.get();
                        own |= e.own.load(Ordering::Acquire);
                        if e.mapped.load(Ordering::Acquire) {
                            soft_removed.push(at);
                            removed_pushed = true;
                            all_leaves.push((at, e.slice.clone()));
                            own = false;
                        }
                    }
                    match want {
                        Some(slice) => {
                            let e = occ.get_mut();
                            let prev_slice = std::mem::replace(&mut e.slice, slice.clone());
                            *e.mapped.get_mut() = false;
                            e.own.store(own, Ordering::Release);
                            e.mapping.store(false, Ordering::Release);
                            if !e.busy.swap(true, Ordering::AcqRel) {
                                busy_delta += 1;
                            }
                            Some(prev_slice)
                        }
                        None => {
                            if own {
                                physical.holes.insert(at, PAGE);
                            }
                            let removed = occ.remove();
                            if removed.busy.load(Ordering::Relaxed) {
                                busy_delta -= 1;
                            }
                            Some(removed.slice)
                        }
                    }
                }
                std::collections::btree_map::Entry::Vacant(vac) => {
                    match want {
                        Some(slice) => {
                            vac.insert(Entry {
                                slice: slice.clone(),
                                mapped: AtomicBool::new(false),
                                own: AtomicBool::new(own),
                                busy: AtomicBool::new(true),
                                mapping: AtomicBool::new(false),
                            });
                            busy_delta += 1;
                            None
                        }
                        None => {
                            if own {
                                physical.holes.insert(at, PAGE);
                            }
                            None
                        }
                    }
                }
            };
            let old = match (old, was_view) {
                (Some(prev), Some(i)) => {
                    dropped_slices.push(gone[i].1.clone());
                    Some(prev)
                }
                (Some(prev), None) => Some(prev),
                (None, Some(i)) => Some(gone[i].1.clone()),
                (None, None) => None,
            };
            if old.is_none() && want.is_none() {
                continue;
            }
            if want.is_some() {
                soft_added.push(at);
            } else if !removed_pushed {
                soft_removed.push(at);
            }
            changed.push((at, old, want.clone()));
        }
        if busy_delta > 0 {
            TABLES[shard].busy_count.fetch_add(busy_delta as usize, Ordering::Release);
        } else if busy_delta < 0 {
            TABLES[shard].busy_count.fetch_sub((-busy_delta) as usize, Ordering::AcqRel);
        }
        if !table.is_empty() {
            ANY.store(true, Ordering::Release);
        }
        if soft_removed.len() > shard_removed_start {
            victory_gpu::title_memory_soft_clear_bits_batch(&soft_removed[shard_removed_start..]);
        }
        CHANGING.set(false);
        drop(table);
    };
    if !last.is_empty() {
        let contiguous = last[last.len() - 1].0 - last[0].0 < TABLE_FULL_CYCLE * PAGE;
        if contiguous {
            let mut si = 0usize;
            while si < last.len() {
                let shard = table_shard_index(last[si].0);
                let mut send = si + 1;
                while send < last.len() && table_shard_index(last[send].0) == shard {
                    send += 1;
                }
                process_shard(shard, &last[si..send]);
                si = send;
            }
        } else {
            let mut by_shard: Vec<(usize, usize)> =
                last.iter().enumerate().map(|(idx, &(at, _, _))| (table_shard_index(at), idx)).collect();
            by_shard.sort_unstable();
            let mut rare_entries: Vec<(usize, usize, Option<Slice>)> = Vec::new();
            let mut si = 0usize;
            while si < by_shard.len() {
                let shard = by_shard[si].0;
                let mut send = si + 1;
                while send < by_shard.len() && by_shard[send].0 == shard {
                    send += 1;
                }
                rare_entries.clear();
                rare_entries.extend(by_shard[si..send].iter().map(|&(_, idx)| last[idx].clone()));
                process_shard(shard, &rare_entries);
                si = send;
            }
        }
    }
    if !all_leaves.is_empty() {
        let refs: Vec<(usize, &Slice)> = all_leaves.iter().map(|(at, s)| (*at, s)).collect();
        leaves_batch(&refs);
        for (_, slice) in all_leaves {
            dropped_slices.push(slice);
        }
    }
    for (_, slice) in gone {
        dropped_slices.push(slice);
    }
    AsideTail {
        changed,
        soft_removed,
        clear_busy: ClearAddedBusy(soft_added),
        defer_map,
        dropped_slices,
    }
}

/// Phase 2 of `apply_aside`, executed after dropping `super::PHYSICAL` while
/// still holding `Remapping`.
fn finish_apply_aside(tail: AsideTail, panel: bool) -> (Vec<usize>, Vec<usize>, FinishSub) {
    let AsideTail {
        mut changed,
        soft_removed,
        clear_busy,
        defer_map,
        dropped_slices,
    } = tail;
    let mut sub = FinishSub::default();
    let mut t_step = panel.then(std::time::Instant::now);
    // Keep `changed` in ascending address order for `runs(...)` coalescing below.
    if !changed.windows(2).all(|w| w[0].0 <= w[1].0) {
        changed.sort_unstable_by_key(|c| c.0);
    }
    victory_gpu::title_memory_soft_batch_for_remap_cleared(&soft_removed, &clear_busy.0);
    if let Some(t) = t_step.as_mut() {
        sub.t_soft_bits = t.elapsed().as_micros() as u64;
        *t = std::time::Instant::now();
    }
    let need_settle: Vec<usize> = if !clear_busy.0.is_empty() && LEAVES.load(Ordering::Acquire) != 0 {
        let maybe_leaving: Vec<usize> = changed
            .iter()
            .filter_map(|(at, _, want)| {
                (want.is_some() && victory_gpu::title_memory_soft_leaving(*at, *at + PAGE)).then_some(*at)
            })
            .collect();
        if maybe_leaving.is_empty() {
            Vec::new()
        } else {
            let l = leaving();
            maybe_leaving
                .into_iter()
                .filter(|at| l.views.contains_key(at))
                .collect()
        }
    } else {
        Vec::new()
    };
    let mut map: Vec<usize> = Vec::new();
    if defer_map {
        map.extend(changed.iter().filter(|c| c.2.is_some()).map(|c| c.0));
    }
    let mut want_n = 0u64;
    let mut shown: Vec<(usize, usize)> = Vec::new();
    let mut unmapped_bytes: Vec<(usize, usize)> = Vec::new();
    for (at, _, want) in &changed {
        let at = *at;
        match unmapped_bytes.last_mut() {
            Some((start, bytes)) if *start + *bytes == at => *bytes += PAGE,
            _ => unmapped_bytes.push((at, PAGE)),
        }
        if want.is_some() {
            want_n += 1;
            match shown.last_mut() {
                Some((start, n)) if *start + *n * PAGE == at => *n += 1,
                _ => shown.push((at, 1)),
            }
        }
    }
    count(0, changed.len() as u64);
    count(14, want_n);
    super::shown_apply_batch(&changed);
    let views_batch = coalesce_views_batch(&changed);
    if let Some(t) = t_step.as_mut() {
        sub.t_shown = t.elapsed().as_micros() as u64;
        *t = std::time::Instant::now();
    }
    if !need_settle.is_empty() {
        if need_settle.len() > 16 {
            let mut queue = BESIDE.0.lock().unwrap_or_else(|e| e.into_inner());
            let push_n = need_settle.len() / 2;
            for &at in &need_settle[need_settle.len() - push_n..] {
                queue.urgent_unmap.push_front(at);
            }
            let wake = queue.sleeping > 0;
            drop(queue);
            if wake {
                BESIDE.1.notify_all();
            }
        }
        for &at in &need_settle {
            count(26, 1);
            if leave_now_own(at, false).0 == Left3::Done {
                count(16, 1);
            }
        }
        {
            let mut l = leaving();
            if need_settle.iter().any(|at| l.views.get(at).is_some_and(|left| left.begun)) {
                let _wait = LeftWaitGuard::enter();
                while need_settle.iter().any(|at| l.views.get(at).is_some_and(|left| left.begun)) {
                    l = LEFT.wait(l).unwrap_or_else(|e| e.into_inner());
                }
            }
        }
    }
    let unmap = leaving_now();
    if let Some(t) = t_step.as_mut() {
        sub.t_need_settle = t.elapsed().as_micros() as u64;
        *t = std::time::Instant::now();
    }
    victory_gpu::title_memory_soft_remapped_batch(&unmapped_bytes, &views_batch);
    drop(clear_busy);
    if let Some(t) = t_step.as_mut() {
        sub.t_remapped = t.elapsed().as_micros() as u64;
        *t = std::time::Instant::now();
    }
    told_batch(&shown, &changed);
    drop(dropped_slices);
    if let Some(t) = t_step {
        sub.t_told = t.elapsed().as_micros() as u64;
    }
    (unmap, map, sub)
}

/// The runs of pages side by side of `pages`, in order.
fn runs(pages: impl Iterator<Item = usize>) -> Vec<(usize, usize)> {
    let mut out: Vec<(usize, usize)> = Vec::new();
    for at in pages {
        match out.last_mut() {
            Some((start, n)) if *start + *n * PAGE == at => *n += 1,
            _ => out.push((at, 1)),
        }
    }
    out
}

thread_local! {
    /// What this call of [`apply_aside`] leaves to be unmapped.
    static LEAVES_NOW: std::cell::RefCell<Vec<usize>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// Batch version of [`leaves`] locking [`LEAVING`] once per slice batch.
fn leaves_batch(items: &[(usize, &Slice)]) {
    if items.is_empty() {
        return;
    }
    let addrs: Vec<usize> = items.iter().map(|&(at, _)| at).collect();
    victory_gpu::title_memory_leaving_batch(&addrs, true);
    let now = std::time::Instant::now();
    {
        let mut l = leaving();
        for &(at, slice) in items {
            if l.views
                .insert(at, Left { begun: false, stays: false, since: now, shows: shows_page(slice) })
                .is_some_and(|old| old.stays)
            {
                STAYS_COUNT.fetch_sub(1, Ordering::Release);
            }
        }
    }
    LEAVES.fetch_add(items.len(), Ordering::Release);
    LEAVES_NOW.with_borrow_mut(|mine| mine.extend(items.iter().map(|&(at, _)| at)));
    count(15, items.len() as u64);
}

/// Of what this call left to be unmapped, what still is.
fn leaving_now() -> Vec<usize> {
    let mine = LEAVES_NOW.with_borrow_mut(std::mem::take);
    let l = leaving();
    mine.into_iter().filter(|at| l.views.contains_key(at)).collect()
}

/// A wait for another thread, with locks held that others wait for: named once
/// it takes 100 ms, so that a hang says what it is.
struct Slow {
    since: std::time::Instant,
    said: bool,
    what: &'static str,
}

/// Waits that took that long, for the tests.
static SLOW: AtomicU64 = AtomicU64::new(0);

impl Slow {
    fn new(what: &'static str) -> Slow {
        Slow { since: std::time::Instant::now(), said: false, what }
    }

    /// Logs once if waiting has exceeded 100 ms.
    fn check(&mut self, at: usize) {
        if !self.said && self.since.elapsed().as_millis() >= 100 {
            self.said = true;
            let n = SLOW.fetch_add(1, Ordering::Relaxed) + 1;
            tracing::warn!(
                n,
                at = format_args!("{at:#x}"),
                mapping = MAPPING_NOW.load(Ordering::SeqCst),
                "{}: has waited for 100 ms for a thread that maps a page, the page lock and the change of mapping held maybe; it goes on waiting",
                self.what
            );
        }
    }
}

static BUSY_WAIT: (std::sync::Mutex<()>, std::sync::Condvar) =
    (std::sync::Mutex::new(()), std::sync::Condvar::new());
static BUSY_WAITERS: AtomicUsize = AtomicUsize::new(0);

struct BusyWaiterGuard;

impl BusyWaiterGuard {
    fn enter() -> Self {
        BUSY_WAITERS.fetch_add(1, Ordering::SeqCst);
        Self
    }
}

impl Drop for BusyWaiterGuard {
    fn drop(&mut self) {
        BUSY_WAITERS.fetch_sub(1, Ordering::SeqCst);
    }
}

#[inline]
fn notify_busy_cleared() {
    if BUSY_WAITERS.load(Ordering::SeqCst) != 0 {
        let _g = BUSY_WAIT.0.lock().unwrap_or_else(|e| e.into_inner());
        BUSY_WAIT.1.notify_all();
    }
}

/// Parks the caller on [`BUSY_WAIT`] until `page`'s `Entry::busy` bit clears
/// or 10 ms elapses, eliminating `yield_now()` + `RwLock::write()` spin thrashing.
#[inline]
fn wait_while_entry_busy(shard: usize, page: usize, stop_if_mapped: bool) {
    let wg = BUSY_WAIT.0.lock().unwrap_or_else(|e| e.into_inner());
    let _waiter = BusyWaiterGuard::enter();
    let still_busy = {
        let table = table_shard(shard);
        table
            .get(&page)
            .is_some_and(|e| (!stop_if_mapped || !e.mapped.load(Ordering::Acquire)) && e.busy.load(Ordering::SeqCst))
    };
    if still_busy {
        let _ = BUSY_WAIT
            .1
            .wait_timeout(wg, std::time::Duration::from_millis(10))
            .unwrap_or_else(|e| e.into_inner());
    }
}

/// Shard `shard` of the table, for a change of `pages`: none of them being
/// mapped by another thread ([`Entry::busy`]).
fn free_of_shard(shard: usize, pages: &[(usize, usize)]) -> TableMut {
    let mut slow = Slow::new("a change of the table");
    loop {
        let table = table_shard_mut(shard);
        if TABLES[shard].busy_count.load(Ordering::Acquire) == 0 {
            return table;
        }
        let Some(&(_, busy)) = pages.iter().find(|&&(_, at)| table.get(&at).is_some_and(|e| e.busy.load(Ordering::Acquire))) else {
            return table;
        };
        drop(table);
        slow.check(busy);
        wait_while_entry_busy(shard, busy, false);
    }
}

/// The title's reservations that can take physical pages (placeholders):
/// base and bytes; and those page-mapping copies took pages from (its page
/// pool; level 2).
static RESERVED: Mutex<BTreeMap<usize, (usize, bool)>> = Mutex::new(BTreeMap::new());

/// `XMemVirtualAlloc` made the placeholder reservation `[at, at + len)`.
pub(super) fn reserved(at: usize, len: usize) {
    RESERVED
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(at, (len, false));
}

/// The reservation holding `at`: base, bytes, a pool.
fn reservation(at: usize) -> Option<(usize, usize, bool)> {
    let reserved = RESERVED.lock().unwrap_or_else(|e| e.into_inner());
    reserved
        .range(..=at)
        .next_back()
        .filter(|(base, r)| at < *base + r.0)
        .map(|(&base, &(len, pool))| (base, len, pool))
}

/// Copies take pages from `at`: its reservation is a page pool.
fn pool_seen(at: usize) {
    let mut reserved = RESERVED.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((base, r)) = reserved.range_mut(..=at).next_back()
        && at < *base + r.0
        && !r.1
    {
        r.1 = true;
        tracing::info!(
            at = format_args!("{base:#x}"),
            mb = r.0 >> 20,
            "the title's page pool (copies take their pages from it)"
        );
    }
}

/// Whether the title's maps of `pages` (addresses) go into the table: level
/// 2, and all of them in a page pool.
pub(super) fn takes_title_maps(pages: impl IntoIterator<Item = usize>) -> bool {
    level() >= 2
        && pages
            .into_iter()
            .all(|at| at % PAGE == 0 && reservation(at).is_some_and(|r| r.2))
}

/// What the table shows at `at` (page-aligned or not).
pub(super) fn slice_at(at: usize) -> Option<Slice> {
    if !ANY.load(Ordering::Acquire) {
        return None;
    }
    let page = at - at % PAGE;
    table_shard(table_shard_index(page)).get(&page).map(|e| e.slice.clone())
}

/// Whether the table shows a page of `[base, base + len)`.
fn shows(base: usize, len: usize) -> bool {
    if !ANY.load(Ordering::Acquire) || len == 0 {
        return false;
    }
    let first = base - base % PAGE;
    let end = base.saturating_add(len);
    !for_table_shards_in(first, end, |shard, lo, hi| {
        table_shard(shard).range(lo..hi).next().is_none()
    })
}

fn hooks() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        victory_gpu::use_soft_pages(victory_gpu::SoftHooks { read_write, fault });
        victory_gpu::use_soft_pages_batch(read_write_run);
        victory_gpu::use_soft_pages_visit(visit_read_run);
    });
}

/// The page-mapping copies `ranges` (destination, source or 0, bytes) in
/// the table, in order, in the call; `None` if a range is not on whole
/// pages (done as before then).
pub(super) fn copies(ranges: &[(u64, u64, u64)]) -> Option<bool> {
    super::lift_thread();
    let pages: Vec<(usize, Option<usize>)> = ranges
        .iter()
        .flat_map(|&(to, from, len)| {
            (0..len as usize)
                .step_by(PAGE)
                .map(move |k| (to as usize + k, (from != 0).then_some(from as usize + k)))
        })
        .collect();
    if pages
        .iter()
        .any(|p| p.0 % PAGE != 0 || p.1.is_some_and(|from| from % PAGE != 0))
    {
        return None;
    }
    for &(to, _, len) in ranges {
        victory_gpu::title_memory_streamed(to as usize, len as usize);
    }
    let _prio = victory_gpu::HighPriorityGuard::enter();
    let _stall = victory_gpu::StallProbe::begin("soft_copies", pages.len(), 0);
    let panel = victory_gpu::panel_log_enabled();
    let t_total = panel.then(std::time::Instant::now);
    let pages_count = pages.len();
    if let Some(&(_, Some(from))) = pages.iter().find(|p| p.1.is_some()) {
        pool_seen(from);
    }
    count(2, 1);
    let _costed = super::Costed::begin(None);
    let began_ahead = panel.then(std::time::Instant::now);
    if aside() != 0 && LEAVES.load(Ordering::Acquire) != 0 {
        settle_ahead_items(pages.iter().filter_map(|&(to, from)| from.map(|_| (to, None))));
    }
    let t_ahead = began_ahead.map_or(0, |t| t.elapsed().as_micros() as u64);
    let busy_targets = build_shard_targets(pages.iter().map(|&(to, _)| to));
    let mut t_busy = 0u64;
    let mut t_find_busy = 0u64;
    let mut t_phys = 0u64;
    let mut t_remap = 0u64;
    let (mut physical, ranges, changing) = loop {
        let began_busy = panel.then(std::time::Instant::now);
        wait_not_busy_targets(&busy_targets);
        if let Some(t) = began_busy {
            t_busy += t.elapsed().as_micros() as u64;
        }
        let began_phys = panel.then(std::time::Instant::now);
        let p = super::physical();
        if let Some(t) = began_phys {
            t_phys += t.elapsed().as_micros() as u64;
        }
        let began_fb = panel.then(std::time::Instant::now);
        let found_busy = find_busy_page_targets(&busy_targets);
        if let Some(t) = began_fb {
            t_find_busy += t.elapsed().as_micros() as u64;
        }
        if let Some(busy_at) = found_busy {
            drop(p);
            let began_busy = panel.then(std::time::Instant::now);
            wait_page_not_busy(busy_at);
            if let Some(t) = began_busy {
                t_busy += t.elapsed().as_micros() as u64;
            }
            continue;
        }
        // The pages the copies change, and the views reaching out of each
        // (`reach`): no read in place of them may meet the change, and reads of
        // other bytes go on.
        let began_remap = panel.then(std::time::Instant::now);
        let ranges: Vec<(usize, usize)> = pages.iter().map(|&(to, _)| super::reach(&p, to, PAGE)).collect();
        let changing = victory_gpu::title_memory_remapping_of_ranges(&ranges);
        if let Some(t) = began_remap {
            t_remap += t.elapsed().as_micros() as u64;
        }
        let began_fb = panel.then(std::time::Instant::now);
        let found_busy = find_busy_page_targets(&busy_targets);
        if let Some(t) = began_fb {
            t_find_busy += t.elapsed().as_micros() as u64;
        }
        if let Some(busy_at) = found_busy {
            drop(changing);
            drop(p);
            let began_busy = panel.then(std::time::Instant::now);
            wait_page_not_busy(busy_at);
            if let Some(t) = began_busy {
                t_busy += t.elapsed().as_micros() as u64;
            }
            continue;
        }
        break (p, ranges, changing);
    };
    let began_note = panel.then(std::time::Instant::now);
    victory_gpu::title_memory_note_changing(&ranges);
    if let Some(t) = began_note {
        t_remap += t.elapsed().as_micros() as u64;
    }
    let began_slices = panel.then(std::time::Instant::now);
    let mut ok = true;
    let (to_min, to_max) = pages
        .iter()
        .fold((usize::MAX, 0usize), |(lo, hi), &(to, _)| (lo.min(to), hi.max(to)));
    let has_self_chain = pages
        .iter()
        .any(|&(_, from)| from.is_some_and(|f| f >= to_min && f <= to_max));
    let mut now: std::collections::HashMap<usize, Option<Slice>> = if has_self_chain {
        std::collections::HashMap::with_capacity(pages.len())
    } else {
        std::collections::HashMap::new()
    };
    let mut wanted: Vec<(usize, Option<Slice>)> = Vec::with_capacity(pages.len());
    let mut cached_phys: Option<(usize, usize, Slice)> = None;
    for (to, from) in pages {
        let slice = from.map(|from| {
            if has_self_chain && let Some(cached) = now.get(&from) {
                return cached.clone();
            }
            if let Some((base, size, ref s)) = cached_phys
                && from >= base
                && from < base + size
            {
                return Some(Slice { index: s.index + (from - base) / PAGE, section: s.section.clone() });
            }
            if let Some((&base, &(size, ref s))) = physical.views.range(..=from).next_back().filter(|(b, (sz, _))| from < **b + sz) {
                cached_phys = Some((base, size, s.clone()));
                return Some(Slice { index: s.index + (from - base) / PAGE, section: s.section.clone() });
            }
            slice_at(from)
        });
        ok &= !matches!(slice, Some(None));
        let slice = slice.flatten();
        if has_self_chain {
            now.insert(to, slice.clone());
        }
        wanted.push((to, slice));
    }
    let t_slices = began_slices.map_or(0, |t| t.elapsed().as_micros() as u64);
    if aside() != 0 {
        let began_apply = panel.then(std::time::Instant::now);
        let tail = apply_aside_under_physical(&mut physical, wanted, false);
        drop(physical);
        let t_apply = began_apply.map_or(0, |t| t.elapsed().as_micros() as u64);
        let began_finish = panel.then(std::time::Instant::now);
        let (unmap, map, fsub) = finish_apply_aside(tail, panel);
        drop(changing);
        let t_finish = began_finish.map_or(0, |t| t.elapsed().as_micros() as u64);
        if let Some(total) = t_total {
            let total_us = total.elapsed().as_micros() as u64;
            if total_us >= 3_000 {
                tracing::warn!(
                    pages = pages_count,
                    total_us,
                    t_slices,
                    t_ahead,
                    t_busy,
                    t_find_busy,
                    t_phys,
                    t_remap,
                    t_apply,
                    t_finish,
                    t_soft_bits = fsub.t_soft_bits,
                    t_shown = fsub.t_shown,
                    t_need_settle = fsub.t_need_settle,
                    t_remapped = fsub.t_remapped,
                    t_told = fsub.t_told,
                    "SOFT_COPIES_BREAKDOWN"
                );
            }
        }
        beside(&unmap, &map);
        drop(_prio);
    } else {
        let began_apply = panel.then(std::time::Instant::now);
        apply(&mut physical, wanted);
        drop(changing);
        drop(physical);
        drop(_prio);
        let t_apply = began_apply.map_or(0, |t| t.elapsed().as_micros() as u64);
        if let Some(total) = t_total {
            let total_us = total.elapsed().as_micros() as u64;
            if total_us >= 3_000 {
                tracing::warn!(
                    pages = pages_count,
                    total_us,
                    t_slices,
                    t_ahead,
                    t_busy,
                    t_find_busy,
                    t_phys,
                    t_remap,
                    t_apply,
                    t_finish = 0u64,
                    t_soft_bits = 0u64,
                    t_shown = 0u64,
                    t_need_settle = 0u64,
                    t_remapped = 0u64,
                    t_told = 0u64,
                    "SOFT_COPIES_BREAKDOWN"
                );
            }
        }
    }
    super::title_waits_line();
    Some(ok)
}

/// What each of `wanted` (address, page number or 0) is to show, and whether
/// every page is the title's.
fn slices_of(wanted: &[(usize, usize)]) -> (bool, Vec<(usize, Option<Slice>)>) {
    let mut ok = true;
    let table = super::page_table();
    let slices = wanted
        .iter()
        .map(|&(at, page)| {
            let slice = (page != 0).then(|| table.pages.get(&page).cloned()).flatten();
            if page != 0 && slice.is_none() {
                tracing::warn!(page, "a map of the title's: unknown page");
                ok = false;
            }
            (at, slice)
        })
        .collect();
    (ok, slices)
}

/// The title's maps of `wanted` (address, page number or 0) in the table
/// (level 2, [`takes_title_maps`]); false if a page is not the title's.
pub(super) fn title_maps(wanted: &[(usize, usize)]) -> bool {
    let _stall = victory_gpu::StallProbe::begin("soft_title_maps", wanted.len(), 0);
    count(3, 1);
    let (ok, slices) = slices_of(wanted);
    for &(at, _) in wanted {
        victory_gpu::title_memory_streamed(at, PAGE);
    }
    let _costed = super::Costed::begin(Some(wanted.len()));
    let mut physical = super::physical();
    // The pages of the call and the views reaching out of each (`reach`):
    // no read in place of them may meet the change, and reads of other bytes
    // go on.
    let ranges: Vec<(usize, usize)> = wanted.iter().map(|&(at, _)| super::reach(&physical, at, PAGE)).collect();
    let changing = victory_gpu::title_memory_remapping_of_ranges(&ranges);
    apply(&mut physical, slices);
    drop(changing);
    drop(physical);
    ok
}

/// Puts `wanted` (page address, what it is to show) into the table, in
/// order (the last of an address counts). With [`super::PHYSICAL`] and the
/// GPU side's change of mapping held.
fn apply(physical: &mut Physical, wanted: Vec<(usize, Option<Slice>)>) {
    hooks();
    // The last asked of each page, in the order first asked.
    let mut last: BTreeMap<usize, Option<Slice>> = BTreeMap::new();
    let mut order: Vec<usize> = Vec::with_capacity(wanted.len());
    for (at, slice) in wanted {
        if last.insert(at, slice).is_none() {
            order.push(at);
        }
    }
    if LEAVES.load(Ordering::Acquire) != 0 {
        for &at in &order {
            settle(physical, at, PAGE);
        }
    } else {
        settle(physical, 0, 0);
    }
    // Views of before there go (one cut at a time: a view of many pages is
    // mapped again around them, as the title's own unmapping does).
    for &at in &order {
        let viewed = physical
            .views
            .range(..=at)
            .next_back()
            .is_some_and(|(base, (size, _))| at < base + size);
        if viewed {
            super::unmap(physical, at, PAGE);
            count(7, 1);
        }
    }
    let same = |e: &Entry, s: &Slice| {
        std::sync::Arc::ptr_eq(&e.slice.section, &s.section) && e.slice.index == s.index
    };
    // What changes, with what was shown before (for the notes).
    let mut changed: Vec<(usize, Option<Slice>, Option<Slice>)> = Vec::with_capacity(order.len());
    let mut soft_removed: Vec<usize> = Vec::new();
    let mut soft_added: Vec<usize> = Vec::new();
    let mut by_shard: Vec<(usize, usize)> = order.iter().map(|&at| (table_shard_index(at), at)).collect();
    by_shard.sort_unstable();
    let mut si = 0usize;
    while si < by_shard.len() {
        let shard = by_shard[si].0;
        let mut send = si + 1;
        while send < by_shard.len() && by_shard[send].0 == shard {
            send += 1;
        }
        let mut table = free_of_shard(shard, &by_shard[si..send]);
        let mut to_unmap: Vec<(usize, Slice, bool)> = Vec::new();
        CHANGING.set(true);
        for &(_, at) in &by_shard[si..send] {
            let want = last.remove(&at).flatten();
            let before = table.get(&at);
            if let (Some(e), Some(s)) = (before, &want)
                && same(e, s)
            {
                count(1, 1);
                continue;
            }
            // Nothing there before, nothing after (a view of before, if any,
            // went above).
            if before.is_none() && want.is_none() {
                continue;
            }
            // A page mapped by a fault: unmap outside the shard write lock
            // so `visit_read_all` readers never block on `UnmapViewOfFile2` retries.
            let mut own = physical.holes.remove(&at) == Some(PAGE);
            let mut deferred_unmap = false;
            if let Some(e) = before {
                own |= e.own.load(Ordering::Acquire);
                if e.mapped.load(Ordering::Acquire) {
                    victory_gpu::title_memory_soft_clear_bit(at);
                    soft_removed.push(at);
                    to_unmap.push((at, e.slice.clone(), want.is_some()));
                    deferred_unmap = true;
                    own = false;
                }
            }
            let old = match &want {
                Some(slice) => {
                    let prev = table.insert(
                        at,
                        Entry {
                            slice: slice.clone(),
                            mapped: AtomicBool::new(false),
                            own: AtomicBool::new(own),
                            busy: AtomicBool::new(true),
                            mapping: AtomicBool::new(false),
                        },
                    );
                    if !prev.as_ref().is_some_and(|e| e.busy.load(Ordering::Relaxed)) {
                        TABLES[shard].busy_count.fetch_add(1, Ordering::Release);
                    }
                    prev.map(|e| e.slice)
                }
                None => {
                    if own && !deferred_unmap {
                        physical.holes.insert(at, PAGE);
                    }
                    table.remove(&at).map(|e| {
                        if e.busy.load(Ordering::Relaxed) {
                            TABLES[shard].busy_count.fetch_sub(1, Ordering::AcqRel);
                        }
                        e.slice
                    })
                }
            };
            if want.is_some() {
                soft_added.push(at);
            } else {
                victory_gpu::title_memory_soft_clear_bit(at);
                soft_removed.push(at);
            }
            changed.push((at, old, want));
        }
        if !table.is_empty() {
            ANY.store(true, Ordering::Release);
        }
        CHANGING.set(false);
        drop(table);
        if !to_unmap.is_empty() {
            let mut own_updates: Vec<(usize, bool)> = Vec::new();
            for (at, slice, want_some) in to_unmap {
                let now_own = unmap_or_leave(at, &slice);
                count(6, 1);
                if want_some {
                    own_updates.push((at, now_own));
                } else if now_own {
                    physical.holes.insert(at, PAGE);
                }
            }
            if !own_updates.is_empty() {
                let table = table_shard(shard);
                for (at, now_own) in own_updates {
                    if let Some(e) = table.get(&at)
                        && e.busy.load(Ordering::Acquire)
                    {
                        e.own.store(now_own, Ordering::Release);
                    }
                }
            }
        }
        si = send;
    }
    changed.sort_unstable_by_key(|c| c.0);
    let clear_busy = ClearAddedBusy(soft_added);
    victory_gpu::title_memory_soft_batch_for_remap(&soft_removed, &clear_busy.0);
    count(0, changed.len() as u64);
    // The notes, as for a mapping (`super::prepare`, `super::tell`); runs of
    // addresses told at once, as their guards' lock is waited for each time.
    let all_runs: Vec<(usize, usize)> = runs(changed.iter().map(|c| c.0));
    let shown: Vec<(usize, usize)> = runs(changed.iter().filter(|c| c.2.is_some()).map(|c| c.0));
    super::shown_apply_batch(&changed);
    let unmapped_bytes: Vec<(usize, usize)> = all_runs.iter().map(|&(at, n)| (at, n * PAGE)).collect();
    let views_batch = coalesce_views_batch(&changed);
    victory_gpu::title_memory_soft_remapped_batch(&unmapped_bytes, &views_batch);
    drop(clear_busy);
    told_batch(&shown, &changed);
}

/// What became of a view that was to be unmapped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Unmapped {
    /// Its placeholder is the page's own now.
    Own,
    /// There is no view at the address (any more).
    Gone,
    /// Windows would not: the view is there, and no access to it is allowed.
    Stays,
}

/// Unmaps the view at `at`, trying a few times; if it cannot be, it is made
/// untouchable and that is said: the title would find the old page there
/// otherwise, and go on with its bytes.
fn unmap_for_good(at: usize) -> Unmapped {
    use windows_sys::Win32::System::Memory::{
        MEM_MAPPED, MEMORY_BASIC_INFORMATION, PAGE_NOACCESS, VirtualProtect, VirtualQuery,
    };
    let mut error = std::io::Error::from_raw_os_error(0);
    for k in 0..4 {
        match k {
            0 => {}
            1 => std::thread::yield_now(),
            2 => std::thread::sleep(std::time::Duration::from_micros(250)),
            _ => std::thread::sleep(std::time::Duration::from_millis(1)),
        }
        if unmap_view(at) {
            return Unmapped::Own;
        }
        error = std::io::Error::last_os_error();
        match victory_gpu::is_address_mapped_view(at) {
            Some(false) => return Unmapped::Gone,
            Some(true) => {}
            None => {
                // SAFETY: plain data filled in by the query.
                let mut info: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
                // SAFETY: a valid out pointer of the right size.
                let n = unsafe { VirtualQuery(at as *const _, &mut info, size_of_val(&info)) };
                if n != 0 && info.Type != MEM_MAPPED {
                    return Unmapped::Gone;
                }
            }
        }
    }
    let mut old = 0;
    // SAFETY: a view of ours that nothing is to read or write any more.
    let barred = unsafe { VirtualProtect(at as *const _, PAGE, PAGE_NOACCESS, &mut old) } != 0;
    static SAID: AtomicU64 = AtomicU64::new(0);
    let n = SAID.fetch_add(1, Ordering::Relaxed) + 1;
    if n <= 32 || n.is_power_of_two() {
        tracing::warn!(
            n,
            at = format_args!("{at:#x}"),
            %error,
            barred,
            "a view the title unmapped could not be unmapped: tried again by who maps there; until then an access there faults"
        );
    }
    Unmapped::Stays
}

/// [`unmap_for_good`], under the locks of a call of the title's, of the view at
/// `at` (of `slice`): whether the placeholder is the page's own now. One that
/// cannot be unmapped is noted as a view that leaves.
fn unmap_or_leave(at: usize, slice: &Slice) -> bool {
    let unmapped = unmap_for_good(at);
    if unmapped == Unmapped::Stays {
        victory_gpu::title_memory_leaving(at, true);
        let left = Left { begun: false, stays: true, since: std::time::Instant::now(), shows: shows_page(slice) };
        let mut l = leaving();
        match l.views.insert(at, left) {
            None => {
                LEAVES.fetch_add(1, Ordering::Release);
                STAYS_COUNT.fetch_add(1, Ordering::Release);
            }
            Some(old) if !old.stays => {
                STAYS_COUNT.fetch_add(1, Ordering::Release);
            }
            Some(_) => {}
        }
    }
    unmapped == Unmapped::Own
}

/// Unmaps the view a fault mapped at `at`, leaving its placeholder: whether
/// that is the page's own now.
fn unmap_view(at: usize) -> bool {
    #[cfg(test)]
    if let Some(left) = REFUSED.lock().unwrap_or_else(|e| e.into_inner()).get_mut(&at)
        && *left > 0
    {
        *left -= 1;
        return false;
    }
    use windows_sys::Win32::System::Memory::{
        MEM_PRESERVE_PLACEHOLDER, MEMORY_MAPPED_VIEW_ADDRESS, UnmapViewOfFile2,
    };
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    // SAFETY: a view a fault mapped; it becomes a placeholder again.
    super::counted(super::Call::Unmap, || unsafe {
        UnmapViewOfFile2(
            GetCurrentProcess(),
            MEMORY_MAPPED_VIEW_ADDRESS {
                Value: at as *mut _,
            },
            MEM_PRESERVE_PLACEHOLDER,
        )
    }) != 0
}

/// Before `[base, base + len)` is mapped, unmapped or freed some other way
/// (the title's own maps, the copies done as before): the table no longer
/// shows its pages, and pages a fault mapped are unmapped. With
/// [`super::PHYSICAL`] (and the change of mapping, unless freed) held.
pub(super) fn take(physical: &mut Physical, base: usize, len: usize) {
    let _stall = victory_gpu::StallProbe::begin("soft_take", len, 0);
    settle(physical, base, len);
    if !shows(base, len) {
        return;
    }
    let first = base - base % PAGE;
    let end = base.saturating_add(len);
    let mut taken: Vec<(usize, Entry)> = Vec::new();
    let mut slow = Slow::new("pages taken out of the table");
    for_table_shards_in(first, end, |shard, lo, hi| {
        let mut table = loop {
            let table = table_shard_mut(shard);
            if TABLES[shard].busy_count.load(Ordering::Acquire) == 0 {
                break table;
            }
            let Some(busy) = table.range(lo..hi).find(|(_, e)| e.busy.load(Ordering::Acquire)).map(|(&at, _)| at) else {
                break table;
            };
            drop(table);
            slow.check(busy);
            wait_while_entry_busy(shard, busy, false);
        };
        CHANGING.set(true);
        let at: Vec<usize> = table.range(lo..hi).map(|(&at, _)| at).collect();
        let mut shard_taken: Vec<(usize, Entry)> = Vec::with_capacity(at.len());
        for at in at {
            if let Some(e) = table.remove(&at) {
                if e.busy.load(Ordering::Relaxed) {
                    TABLES[shard].busy_count.fetch_sub(1, Ordering::AcqRel);
                }
                victory_gpu::title_memory_soft_clear_bit(at);
                shard_taken.push((at, e));
            }
        }
        CHANGING.set(false);
        drop(table);
        for (at, e) in shard_taken {
            if e.mapped.load(Ordering::Acquire) {
                e.own.store(unmap_or_leave(at, &e.slice), Ordering::Release);
                count(6, 1);
            }
            taken.push((at, e));
        }
        true
    });
    let taken_addrs: Vec<usize> = taken.iter().map(|&(at, _)| at).collect();
    victory_gpu::title_memory_soft_batch(&taken_addrs, &[]);
    count(8, taken.len() as u64);
    for (at, e) in taken {
        if e.own.into_inner() {
            physical.holes.insert(at, PAGE);
        }
        super::shown_forget(at, PAGE, &e.slice);
        victory_gpu::title_memory_unmapping(at, PAGE);
    }
}

/// `[base, base + len)` is freed (`len` 0: the whole reservation at
/// `base`): the table forgets it, unmapping what faults mapped.
pub(super) fn freed(base: usize, len: usize) {
    let len = if len == 0 {
        match reservation(base) {
            Some((at, bytes, _)) if at == base => {
                RESERVED
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&base);
                bytes
            }
            _ => return,
        }
    } else {
        len
    };
    if !shows(base, len) && LEAVES.load(Ordering::Acquire) == 0 {
        return;
    }
    let _stall = victory_gpu::StallProbe::begin("soft_freed", len, 0);
    let mut physical = super::physical();
    // The bytes handed back to ordinary mapping: no read in place of these
    // may meet the change, and reads of other bytes go on. Align to PAGE
    // because `take()` unmaps full 64 KiB page entries covering `[base, base+len)`.
    let first = base - base % PAGE;
    let end = base.saturating_add(len).next_multiple_of(PAGE);
    let _changing = victory_gpu::title_memory_remapping_of(first, end.saturating_sub(first));
    take(&mut physical, base, len);
}

/// The kernel is about to write title memory `[at, at + len)` (a file read):
/// it does not fault, so the pages of it the table shows are mapped first.
pub(crate) fn before_kernel_write(at: usize, len: usize) {
    before_kernel(at, len, 9);
}

/// The kernel is about to read title memory `[at, at + len)` (a file written, a
/// datagram sent): as [`before_kernel_write`]. Only a page the title's
/// processor touched, or the kernel wrote, is mapped by itself: with
/// `VICTORY_SOFT_TITLE_MAPS=2` any other is not, and the call would fail
/// (`ERROR_NOACCESS`) where the console's reads the page.
pub(super) fn before_kernel_read(at: usize, len: usize) {
    before_kernel(at, len, 31);
}

fn before_kernel(at: usize, len: usize, counted: usize) {
    if !shows(at, len) {
        return;
    }
    let mut pages: Vec<usize> = Vec::new();
    for_table_shards_in(at - at % PAGE, at.saturating_add(len), |shard, lo, hi| {
        let table = table_shard(shard);
        pages.extend(table.range(lo..hi).filter(|e| !e.1.mapped.load(Ordering::Acquire)).map(|e| *e.0));
        true
    });
    for page in pages {
        if map_now(page, false) {
            count(counted, 1);
        }
    }
}

/// Whether the table shows a page of `[at, at + len)`, mapped or not.
pub(super) fn streams(at: usize, len: usize) -> bool {
    shows(at, len)
}

/// Whether what DirectStorage writes to an address goes straight into the
/// pages the table shows there (`VICTORY_SOFT_WRITE_PAGES=1`, off), as with a
/// page list, instead of having each page mapped first
/// ([`before_kernel_write`]). In play-20261128-205700 that mapped 300 to 3,000
/// pages a second, each a system call or two and an unmapping later; nobody
/// had touched them and, as far as the faults say, hardly anybody did after.
fn writes_pages() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_SOFT_WRITE_PAGES").is_some_and(|v| v != "0"))
}

/// The pages behind a destination ([`behind`]), held.
pub(crate) struct Behind {
    at: usize,
    slices: Vec<Slice>,
    within: usize,
    len: usize,
}

/// The pages the table shows at `[at, at + len)`, if it shows all of them and
/// none is mapped (nor being mapped) at its address.
#[cfg(test)]
pub(super) fn behind(at: usize, len: usize) -> Option<Behind> {
    if len == 0 || !writes_pages() {
        return None;
    }
    behind_now(at, len)
}

/// Variant of [`behind`] for DirectStorage address destinations: accepts
/// already fault-mapped (`e.mapped == true`) soft-table pages as well as
/// unmapped ones so kernel/DMA fills write coherently through section views
/// without calling `kernel_writing` (`VirtualProtect` + `view_opened`).
pub(super) fn behind_for_dstorage(at: usize, len: usize) -> Option<Behind> {
    if len == 0 || !writes_pages() {
        return None;
    }
    behind_for_dstorage_now(at, len)
}

#[cfg(test)]
fn behind_now(at: usize, len: usize) -> Option<Behind> {
    behind_with(at, len, false)
}

fn behind_for_dstorage_now(at: usize, len: usize) -> Option<Behind> {
    behind_with(at, len, true)
}

fn behind_with(at: usize, len: usize, mapped_ok: bool) -> Option<Behind> {
    let first = at - at % PAGE;
    let end = at.checked_add(len)?;
    let mut slices = Vec::with_capacity((end - first).div_ceil(PAGE));
    let ok = for_table_shards_ordered(first, end, |shard, lo, hi| {
        let table = table_shard(shard);
        for page in (lo..hi).step_by(PAGE) {
            let Some(slice) = table
                .get(&page)
                .filter(|e| !e.busy.load(Ordering::Acquire) && (mapped_ok || !e.mapped.load(Ordering::Acquire)))
                .map(|e| e.slice.clone())
            else {
                return false;
            };
            slices.push(slice);
        }
        true
    });
    ok.then_some(Behind { at, slices, within: at - first, len })
}

impl Behind {
    /// Whether the address shows the same pages still (mapped there by now or
    /// not): what was written is where the title looks for it. (By its protocol
    /// it leaves a destination alone until the request is done; said aloud and
    /// written again at the address if not, as for a page list that changes.)
    pub(crate) fn still(&self) -> bool {
        let first = self.at - self.within;
        let end = first + self.slices.len() * PAGE;
        let mut idx = 0usize;
        let same = for_table_shards_ordered(first, end, |shard, lo, hi| {
            let table = table_shard(shard);
            for page in (lo..hi).step_by(PAGE) {
                let slice = &self.slices[idx];
                idx += 1;
                if !table.get(&page).is_some_and(|e| shows_page(&e.slice) == shows_page(slice)) {
                    return false;
                }
            }
            true
        }) && idx == self.slices.len();
        if !same {
            static SAID: AtomicU64 = AtomicU64::new(0);
            let n = SAID.fetch_add(1, Ordering::Relaxed) + 1;
            if n <= 16 || n.is_power_of_two() {
                tracing::warn!(
                    n,
                    at = format_args!("{:#x}", self.at),
                    len = self.len,
                    "dstorage: what an address shows changed while the pages behind it were written; written at the address too"
                );
            }
        }
        same
    }

    /// Runs `fill` on the bytes, in place if the pages are consecutive ones,
    /// else on a buffer that is copied into them; tells who looks at the
    /// addresses that show them. `None`: the host failed (nothing was told).
    pub(crate) fn write<E>(&self, fill: impl FnOnce(&mut [u8]) -> Result<usize, E>) -> Option<Result<(), E>> {
        let runs = super::runs_of(self.slices.iter());
        let slices: Vec<Option<Slice>> = self.slices.iter().cloned().map(Some).collect();
        let _coming = coming(&slices, self.within, self.len);
        let filled = match super::window_of(&runs, self.within, self.len) {
            Some(mut window) => fill(window.bytes()).map(drop),
            None => {
                let mut data = vec![0; self.len];
                match fill(&mut data) {
                    Ok(n) => {
                        if !super::write_runs(&runs, self.within, &data[..n]) {
                            return None;
                        }
                        Ok(())
                    }
                    Err(e) => Err(e),
                }
            }
        };
        super::tell_written(super::shown_of(&slices, self.within, self.len));
        count(27, self.slices.len() as u64);
        Some(filled)
    }
}

/// Active physical slices currently being written by DirectStorage (`(section_handle, slice_index)`).
/// Tracked by physical slice identity so even if the title maps a physical page into
/// a texture's virtual address *while* `dstorage::into_pages` is mid-decompression,
/// soft-table reads immediately detect the in-flight write and abort instead of
/// detiling half-written BC7/BC4/BC5 blocks.
static COMING_SLICES_ACTIVE: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
static COMING_SLICES_SEQ: AtomicU64 = AtomicU64::new(0);
/// Lock-free counting filter in front of [`COMING_SLICES`] so refresh workers
/// avoid locking `COMING_SLICES` (especially while holding `TABLE.read()`) on
/// the ~99% of slices not currently being decompressed by DirectStorage.
const COMING_BLOOM_LEN: usize = 256;
const COMING_BLOOM_MASK: usize = COMING_BLOOM_LEN - 1;
static COMING_SLICE_BLOOM: [std::sync::atomic::AtomicU32; COMING_BLOOM_LEN] =
    [const { std::sync::atomic::AtomicU32::new(0) }; COMING_BLOOM_LEN];
static COMING_SLICES: std::sync::LazyLock<std::sync::Mutex<std::collections::HashMap<(usize, usize), u32>>> =
    std::sync::LazyLock::new(Default::default);

#[inline]
fn coming_bloom_idx(section_handle: usize, index: usize) -> usize {
    ((section_handle >> 4) ^ index.wrapping_mul(0x9e37)) & COMING_BLOOM_MASK
}

pub(crate) struct ComingGuard {
    _gpu: Option<victory_gpu::Coming>,
    slices: Vec<(usize, usize)>,
}

impl Drop for ComingGuard {
    fn drop(&mut self) {
        if self.slices.is_empty() {
            return;
        }
        let mut active = COMING_SLICES.lock().unwrap_or_else(|e| e.into_inner());
        for key in &self.slices {
            if let Some(n) = active.get_mut(key) {
                *n -= 1;
                if *n == 0 {
                    active.remove(key);
                    COMING_SLICE_BLOOM[coming_bloom_idx(key.0, key.1)].fetch_sub(1, Ordering::Release);
                    COMING_SLICES_ACTIVE.fetch_sub(1, Ordering::Release);
                }
            }
        }
    }
}

fn guard_slices(slices: &[Option<Slice>]) -> Vec<(usize, usize)> {
    let keys: Vec<(usize, usize)> = slices
        .iter()
        .flatten()
        .map(|s| (s.section.handle as usize, s.index))
        .collect();
    if !keys.is_empty() {
        let mut active = COMING_SLICES.lock().unwrap_or_else(|e| e.into_inner());
        for &key in &keys {
            let entry = active.entry(key).or_insert(0);
            if *entry == 0 {
                COMING_SLICE_BLOOM[coming_bloom_idx(key.0, key.1)].fetch_add(1, Ordering::AcqRel);
                COMING_SLICES_ACTIVE.fetch_add(1, Ordering::Release);
            }
            *entry += 1;
        }
        COMING_SLICES_SEQ.fetch_add(1, Ordering::AcqRel);
    }
    keys
}

#[inline]
fn slice_coming(section_handle: usize, index: usize) -> bool {
    if COMING_SLICES_ACTIVE.load(Ordering::Acquire) == 0 {
        return false;
    }
    if COMING_SLICE_BLOOM[coming_bloom_idx(section_handle, index)].load(Ordering::Acquire) == 0 {
        return false;
    }
    COMING_SLICES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains_key(&(section_handle, index))
}

/// The addresses `slices` show at (from `within` on, `len` bytes) marked as
/// memory bytes come into ([`victory_gpu::title_memory_coming`]), plus physical
/// slice tracking so late virtual mappings cannot read half-written data.
fn coming(slices: &[Option<Slice>], within: usize, len: usize) -> ComingGuard {
    let keys = guard_slices(slices);
    let gpu = if victory_gpu::soft_told() {
        let began = std::time::Instant::now();
        let c = victory_gpu::title_memory_coming(&super::shown_of(slices, within, len));
        count(30, began.elapsed().as_nanos() as u64);
        Some(c)
    } else {
        None
    };
    ComingGuard { _gpu: gpu, slices: keys }
}

/// [`coming`], of a page list's bytes.
/// Tracks physical slices even before virtual mappings exist in `SHOWN`.
pub(super) fn coming_into(pages: &[usize], offset: usize, len: usize) -> ComingGuard {
    let slices: Vec<Option<Slice>> = offset
        .checked_add(len)
        .and_then(|end| pages.get(offset / PAGE..end.div_ceil(PAGE)))
        .map(|touched| {
            let table = super::page_table();
            touched.iter().map(|page| table.pages.get(page).cloned()).collect()
        })
        .unwrap_or_default();
    let keys = guard_slices(&slices);
    let gpu = if level() != 0 && victory_gpu::soft_told() {
        let began = std::time::Instant::now();
        let c = victory_gpu::title_memory_coming(&super::shown_of(&slices, offset % PAGE, len));
        count(30, began.elapsed().as_nanos() as u64);
        Some(c)
    } else {
        None
    };
    ComingGuard { _gpu: gpu, slices: keys }
}

/// Marks `[at, at + len)` and any soft-table aliases sharing its physical slices
/// as incoming so concurrent texture detiling cannot read half-written blocks.
pub(super) fn coming_for_address(at: usize, len: usize) -> ComingGuard {
    if len == 0 {
        return ComingGuard { _gpu: None, slices: Vec::new() };
    }
    let mut ranges = vec![(at, len)];
    let mut slices = Vec::new();
    if ANY.load(Ordering::Acquire)
        && let Some(end) = at.checked_add(len)
    {
        let first = at - at % PAGE;
        for_table_shards_in(first, end, |shard, lo, hi| {
            let table = table_shard(shard);
            for page in (lo..hi).step_by(PAGE) {
                if let Some(entry) = table.get(&page) {
                    slices.push(Some(entry.slice.clone()));
                }
            }
            true
        });
        if !slices.is_empty() {
            ranges.extend(super::shown_of(&slices, at - first, len));
        }
    }
    let keys = guard_slices(&slices);
    let gpu = Some(victory_gpu::title_memory_coming(&ranges));
    ComingGuard { _gpu: gpu, slices: keys }
}

/// Batched [`told`] across all `(at, pages_count)` runs under [`MAPPING_ACTIVE`]
/// and one `title_memory_soft_shown_batch_stamped`.
fn told_batch(shown: &[(usize, usize)], changed: &[(usize, Option<Slice>, Option<Slice>)]) {
    if shown.is_empty() || !victory_gpu::soft_told() {
        return;
    }
    let began = std::time::Instant::now();
    told_mapped_batch(changed);
    count(29, began.elapsed().as_nanos() as u64);
    let began = std::time::Instant::now();
    let byte_runs: Vec<(usize, usize)> = shown
        .iter()
        .filter(|&&(_, n)| n > 0)
        .map(|&(at, n)| (at, n * PAGE))
        .collect();
    victory_gpu::title_memory_soft_shown_batch_stamped(&byte_runs);
    count(28, began.elapsed().as_nanos() as u64);
}

struct MappingWaiterGuard;

impl MappingWaiterGuard {
    fn enter() -> Self {
        MAPPING_WAITERS.fetch_add(1, Ordering::SeqCst);
        Self
    }
}

impl Drop for MappingWaiterGuard {
    fn drop(&mut self) {
        MAPPING_WAITERS.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Exact `(section_ptr, slice_index)` pairs currently inside `map_now()`,
/// eliminating 256-bucket birthday-paradox false waits in `told_mapped_batch`.
static MAPPING_ACTIVE: (std::sync::Mutex<Vec<(usize, usize)>>, std::sync::Condvar) =
    (std::sync::Mutex::new(Vec::new()), std::sync::Condvar::new());

fn told_mapped_batch(changed: &[(usize, Option<Slice>, Option<Slice>)]) {
    if MAPPING_NOW.load(Ordering::SeqCst) == 0 || changed.is_empty() {
        return;
    }
    let has_match = |active: &[(usize, usize)]| {
        !active.is_empty()
            && changed.iter().any(|(_, _, want)| {
                want.as_ref().is_some_and(|s| {
                    let key = (std::sync::Arc::as_ptr(&s.section) as usize, s.index);
                    active.contains(&key)
                })
            })
    };
    let mut active = MAPPING_ACTIVE.0.lock().unwrap_or_else(|e| e.into_inner());
    if !has_match(&active) {
        return;
    }
    let _waiter = MappingWaiterGuard::enter();
    while has_match(&active) {
        active = MAPPING_ACTIVE.1.wait(active).unwrap_or_else(|e| e.into_inner());
    }
}

/// All of `[at, at + n * PAGE)` has been told ([`victory_gpu::soft_told`]).
#[allow(dead_code)]
fn told(at: usize, n: usize) {
    if !victory_gpu::soft_told() {
        return;
    }
    let began = std::time::Instant::now();
    told_mapped(at, n);
    count(29, began.elapsed().as_nanos() as u64);
    let began = std::time::Instant::now();
    victory_gpu::title_memory_soft_shown(at, n * PAGE);
    count(28, began.elapsed().as_nanos() as u64);
}

/// Threads inside the live [`map_now`] view window (`MappingActiveGuard`).
static MAPPING_NOW: AtomicUsize = AtomicUsize::new(0);
static MAPPING_WAITERS: AtomicUsize = AtomicUsize::new(0);

struct MappingActiveGuard {
    sec: usize,
    index: usize,
}

impl MappingActiveGuard {
    fn enter(sec: usize, index: usize, _page: usize) -> Self {
        MAPPING_ACTIVE
            .0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push((sec, index));
        MAPPING_NOW.fetch_add(1, Ordering::SeqCst);
        Self { sec, index }
    }
}

impl Drop for MappingActiveGuard {
    fn drop(&mut self) {
        {
            let mut active = MAPPING_ACTIVE.0.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(pos) = active.iter().rposition(|&e| e == (self.sec, self.index)) {
                active.swap_remove(pos);
            }
            if MAPPING_WAITERS.load(Ordering::SeqCst) != 0 {
                MAPPING_ACTIVE.1.notify_all();
            }
        }
        MAPPING_NOW.fetch_sub(1, Ordering::SeqCst);
    }
}

/// The pages the table shows at `[at, at + n * PAGE)` are mapped nowhere by a
/// thread that has not told of it ([`map_now`]): a view that is there untold,
/// when a page is shown at one more address, is written with nobody knowing
/// that it is seen there too.
#[allow(dead_code)]
fn told_mapped(at: usize, n: usize) {
    if MAPPING_NOW.load(Ordering::SeqCst) == 0 {
        return;
    }
    let mut keys: Vec<(usize, usize)> = Vec::new();
    for_table_shards_in(at, at + n * PAGE, |shard, lo, hi| {
        let table = table_shard(shard);
        for (_, e) in table.range(lo..hi) {
            keys.push((std::sync::Arc::as_ptr(&e.slice.section) as usize, e.slice.index));
        }
        true
    });
    if keys.is_empty() {
        return;
    }
    let has_match = |active: &[(usize, usize)]| {
        !active.is_empty() && keys.iter().any(|k| active.contains(k))
    };
    let mut active = MAPPING_ACTIVE.0.lock().unwrap_or_else(|e| e.into_inner());
    if !has_match(&active) {
        return;
    }
    let _waiter = MappingWaiterGuard::enter();
    while has_match(&active) {
        active = MAPPING_ACTIVE.1.wait(active).unwrap_or_else(|e| e.into_inner());
    }
}

/// Maps the page at `page` as the table shows it, unless it is mapped:
/// whether it is now.
fn map_now(page: usize, write: bool) -> bool {
    // The system calls with no lock held (a cut, a map, a commit: 0.2 ms and
    // more at times, and our GPU side reads through the table 100,000 times a
    // second), the entry marked: who would change it waits ([`free_of`]), and
    // so does who wants it mapped too. Told to the GPU side before the mark
    // goes: told after, a change made in between would be told first, and the
    // page taken for mapped memory after it was unmapped.
    let mut slow = Slow::new("the mapping of a page");
    let shard = table_shard_index(page);
    let (slice, mut own, mut mapping) = loop {
        let table = table_shard(shard);
        let Some(e) = table.get(&page) else {
            return false;
        };
        if e.mapped.load(Ordering::Acquire) {
            return true;
        }
        if !e.busy.load(Ordering::Acquire) {
            TABLES[shard].busy_count.fetch_add(1, Ordering::AcqRel);
            if e.busy
                .compare_exchange(false, true, Ordering::SeqCst, Ordering::Acquire)
                .is_ok()
            {
                e.mapping.store(true, Ordering::Release);
                break (
                    e.slice.clone(),
                    e.own.load(Ordering::Acquire),
                    Mapping { page, done: false },
                );
            }
            TABLES[shard].busy_count.fetch_sub(1, Ordering::Release);
            continue;
        }
        drop(table);
        slow.check(page);
        wait_while_entry_busy(shard, page, true);
    };
    // A view before it that could not be unmapped: once more.
    if STAYS_COUNT.load(Ordering::Acquire) != 0 && leaving().views.get(&page).is_some_and(|left| left.stays) {
        let (_, reclaimed) = leave_now_own(page, true);
        own |= reclaimed;
    }
    // From the moment the view is there any thread of the title's may write it,
    // with no fault, and the GPU side is told of the view only after: until it
    // is, what was read of the page at its other addresses is not known to be
    // what is there.
    let coming = coming(&[Some(slice.clone())], 0, PAGE);
    let _active = MappingActiveGuard::enter(std::sync::Arc::as_ptr(&slice.section) as usize, slice.index, page);
    // A cut and a map, retried once: another thread may be cutting the same
    // placeholder.
    CHANGING.set(true);
    #[cfg(test)]
    panic_at(page);
    // Clear known-hole markers before mapping so `watch::look_at_holes` never
    // observes an active view in Windows before `title_memory_soft_mapped` runs.
    victory_gpu::title_memory_allocated(page, PAGE);
    let done = super::show(page, PAGE, &slice, own) || super::show(page, PAGE, &slice, false);
    CHANGING.set(false);
    if done {
        #[cfg(test)]
        PAUSE_MAPPING.pass(page);
        // Ordinary view memory from now on (guarded and asked as such), and
        // writable: the same bytes guarded at other views are looked at
        // again.
        victory_gpu::title_memory_soft_mapped_access(
            page,
            PAGE,
            slice.section.handle as usize,
            (slice.index * PAGE) as u64,
            write,
        );
    }
    drop(_active);
    drop(coming);
    mapping.done = done;
    drop(mapping);
    done
}

/// RAII guard clearing `Entry::busy` on pages newly inserted into [`TABLE`]
/// once `victory_gpu::title_memory_soft_batch` finishes (even on panic),
/// preventing `map_now()` from racing ahead of the out-of-lock GPU batch.
struct ClearAddedBusy(Vec<usize>);

impl Drop for ClearAddedBusy {
    fn drop(&mut self) {
        if self.0.is_empty() {
            return;
        }
        let mut cleared_any = false;
        let mut cleared_in_shard = 0usize;
        let mut cur_shard: Option<(usize, std::sync::RwLockReadGuard<'static, BTreeMap<usize, Entry>>)> = None;
        for &at in &self.0 {
            let shard = table_shard_index(at);
            if !cur_shard.as_ref().is_some_and(|(s, _)| *s == shard) {
                if let Some((prev_shard, guard)) = cur_shard.take() {
                    if cleared_in_shard > 0 {
                        TABLES[prev_shard].busy_count.fetch_sub(cleared_in_shard, Ordering::AcqRel);
                        cleared_in_shard = 0;
                    }
                    drop(guard);
                }
                cur_shard = Some((shard, table_shard(shard)));
            }
            let table = &cur_shard.as_ref().unwrap().1;
            if let Some(e) = table.get(&at)
                && e.busy.swap(false, Ordering::SeqCst)
            {
                cleared_in_shard += 1;
                cleared_any = true;
            }
        }
        if let Some((prev_shard, guard)) = cur_shard.take() {
            if cleared_in_shard > 0 {
                TABLES[prev_shard].busy_count.fetch_sub(cleared_in_shard, Ordering::AcqRel);
            }
            drop(guard);
        }
        if cleared_any {
            notify_busy_cleared();
        }
    }
}

/// This thread maps the page at `page` ([`map_now`]): the entry's mark, and the
/// count of those that map, until it is done or (a panic) gives up. A mark that
/// stays would have every call of the title's there wait for ever.
struct Mapping {
    page: usize,
    done: bool,
}

impl Drop for Mapping {
    fn drop(&mut self) {
        CHANGING.set(false);
        let shard = table_shard_index(self.page);
        let cleared_busy = {
            let table = table_shard(shard);
            if let Some(e) = table.get(&self.page) {
                if self.done {
                    e.mapped.store(true, Ordering::Release);
                    e.own.store(true, Ordering::Release);
                }
                e.mapping.store(false, Ordering::Release);
                let was_busy = e.busy.swap(false, Ordering::SeqCst);
                if was_busy {
                    TABLES[shard].busy_count.fetch_sub(1, Ordering::AcqRel);
                }
                was_busy
            } else {
                false
            }
        };
        if cleared_busy {
            notify_busy_cleared();
        }
    }
}

thread_local! {
    /// The page this thread touched and had mapped last.
    static LAST_FAULT: Cell<usize> = const { Cell::new(0) };
}

/// By thread, since the line: faults that mapped a page, nanoseconds in them,
/// the longest, those of the page after the one before.
static BY_THREAD: Mutex<BTreeMap<u32, [u64; 4]>> = Mutex::new(BTreeMap::new());

/// How many pages after one a thread touched, the one after the page it touched
/// before, are mapped ahead beside it (`VICTORY_SOFT_AHEAD`, default 4; at
/// most 64; 0 disables prefetch).
fn ahead() -> usize {
    static AHEAD: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    #[cfg(test)]
    if let Some(n) = AHEAD_IN_TEST.get() {
        return n;
    }
    *AHEAD.get_or_init(|| std::env::var("VICTORY_SOFT_AHEAD").ok().and_then(|v| v.trim().parse().ok()).unwrap_or(4usize).min(64))
}

#[cfg(test)]
thread_local! {
    static AHEAD_IN_TEST: Cell<Option<usize>> = const { Cell::new(None) };
}

/// This thread touched `page` and had it mapped, in `ns`; `after`: the page
/// after the one before.
fn touched(page: usize, ns: u64, after: bool) {
    if cfg!(test) || victory_core::logging::stats_enabled() || victory_gpu::panel_log_enabled() {
        // SAFETY: a plain query.
        let thread = unsafe { windows_sys::Win32::System::Threading::GetCurrentThreadId() };
        let mut all = BY_THREAD.lock().unwrap_or_else(|e| e.into_inner());
        let n = all.entry(thread).or_default();
        n[0] += 1;
        n[1] += ns;
        n[2] = n[2].max(ns);
        n[3] += u64::from(after);
    }
    let n = ahead();
    if n == 0 || !after {
        return;
    }
    let mut next: Vec<usize> = Vec::new();
    for_table_shards_in(page + PAGE, page + (n + 1) * PAGE, |shard, lo, hi| {
        let table = table_shard(shard);
        next.extend(
            table
                .range(lo..hi)
                .filter(|(_, e)| !e.mapped.load(Ordering::Acquire) && !e.busy.load(Ordering::Acquire))
                .map(|(&at, _)| at),
        );
        true
    });
    beside(&[], &next);
}

/// The threads that took most of the faults since the line: their names, how
/// many, milliseconds, the longest, how many of the page after the one before.
fn by_thread(secs: f64) -> String {
    let mut all: Vec<(u32, [u64; 4])> =
        std::mem::take(&mut *BY_THREAD.lock().unwrap_or_else(|e| e.into_inner())).into_iter().collect();
    all.sort_unstable_by_key(|t| std::cmp::Reverse(t.1[1]));
    let threads = all.len();
    let some: Vec<String> = all
        .into_iter()
        .take(6)
        .map(|(id, [n, ns, most, after])| {
            format!(
                "{id} {:?} {:.1} ({:.2} ms, the longest {:.2} ms, {:.0}% the page after the one before)",
                thread_name(id),
                n as f64 / secs,
                ns as f64 / 1e6 / secs,
                most as f64 / 1e6,
                after as f64 * 100.0 / n.max(1) as f64
            )
        })
        .collect();
    if some.is_empty() { "none".to_owned() } else { format!("{} of {threads} threads: {}", some.len(), some.join(", ")) }
}

/// The name the title (or we) gave the thread, if one.
fn thread_name(id: u32) -> String {
    use windows_sys::Win32::Foundation::{CloseHandle, LocalFree};
    use windows_sys::Win32::System::Threading::{GetThreadDescription, OpenThread, THREAD_QUERY_LIMITED_INFORMATION};
    // SAFETY: a handle of our own, closed again; the text Windows gives is
    // zero-terminated and freed as it asks.
    unsafe {
        let thread = OpenThread(THREAD_QUERY_LIMITED_INFORMATION, 0, id);
        if thread.is_null() {
            return String::new();
        }
        let mut text: *mut u16 = std::ptr::null_mut();
        let mut name = String::new();
        if GetThreadDescription(thread, &mut text) >= 0 && !text.is_null() {
            let len = (0..256).take_while(|&i| *text.add(i) != 0).count();
            name = String::from_utf16_lossy(std::slice::from_raw_parts(text, len));
            LocalFree(text.cast());
        }
        CloseHandle(thread);
        name
    }
}

/// A processor access to `at` faulted: maps the page the table shows there,
/// if it does and nothing is mapped there yet. Called first by the GPU
/// side's exception handler.
fn fault(at: usize, write: bool, pc: usize) -> bool {
    if CHANGING.get() || !ANY.load(Ordering::Acquire) {
        return false;
    }
    let page = at - at % PAGE;
    // Mapped already (another thread was first, or a guard of the GPU side
    // made it read-only): not ours.
    if table_shard(table_shard_index(page))
        .get(&page)
        .is_none_or(|e| e.mapped.load(Ordering::Acquire))
    {
        return false;
    }
    let started = std::time::Instant::now();
    let _fault_guard = FaultGuard::enter();
    // (A panic goes no further than here, what is above is Windows'; and it is
    // tried once more, the access would end the title.)
    let done = std::panic::catch_unwind(|| map_now(page, write)).unwrap_or_else(|_| {
        tracing::error!(at = format_args!("{at:#x}"), "mapping a page the title touched panicked: tried again");
        std::panic::catch_unwind(|| map_now(page, write)).unwrap_or(false)
    });
    if done {
        count(4, 1);
        let ns = started.elapsed().as_nanos() as u64;
        count(5, ns);
        let after = LAST_FAULT.replace(page) + PAGE == page;
        touched(page, ns, after);
        let title = title_offset(pc);
        if title.is_some() {
            count(11, 1);
        }
        // The first ones said, by who touched the page: the title's code
        // (its image) or ours.
        static SAID: AtomicU64 = AtomicU64::new(0);
        if SAID.fetch_add(1, Ordering::Relaxed) < 16 {
            let by = match title {
                Some(offset) => format!("title+{offset:#x}"),
                None => format!("{pc:#x} (not the title's code)"),
            };
            tracing::info!(
                at = format_args!("{at:#x}"),
                write,
                by,
                "a page shown by the table of streamed pages was touched and mapped (VICTORY_SOFT_PAGES)"
            );
        }
    } else {
        count(10, 1);
    }
    done
}

/// `pc`'s offset in the title's main image, if it lies in it.
fn title_offset(pc: usize) -> Option<usize> {
    static IMAGE: std::sync::OnceLock<Option<(usize, usize)>> = std::sync::OnceLock::new();
    let &(base, size) = IMAGE
        .get_or_init(|| {
            let base = crate::runtime::main_image()?;
            // SAFETY: a mapped PE image: its DOS header's offset of the NT
            // headers, and the optional header's `SizeOfImage` (0x50 into them).
            let size = unsafe {
                let nt =
                    base + (base as *const u8).add(0x3c).cast::<u32>().read_unaligned() as usize;
                (nt as *const u8).add(0x50).cast::<u32>().read_unaligned() as usize
            };
            Some((base, size))
        })
        .as_ref()?;
    (base..base + size).contains(&pc).then(|| pc - base)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RwStatus {
    Done,
    Missing,
    Aborted,
}

/// Copies between title memory at `title` (inside one page) and host
/// memory at `host` (`write`: into title memory), through the section's own
/// view of the page the table shows there. False if it shows none or aborted.
fn read_write(title: usize, host: *mut u8, len: usize, write: bool) -> bool {
    read_write_status(title, host, len, write) == RwStatus::Done
}

fn read_write_status(title: usize, host: *mut u8, len: usize, write: bool) -> RwStatus {
    let page = title - title % PAGE;
    let within = title - page;
    if within + len > PAGE {
        return RwStatus::Missing;
    }
    let shard = table_shard_index(page);
    let slot_idx = soft_cache_index(page);
    let abort_coming = !write && victory_gpu::soft_abort_on_coming();
    let epoch = TABLES[shard].epoch.load(Ordering::Acquire);
    let mut cached = None;
    if epoch & 1 == 0 {
        SOFT_CACHE.with(|cell| {
            if let Ok(cache) = cell.try_borrow()
                && let Some(slots) = cache.as_ref()
            {
                let s = &slots[slot_idx];
                if s.epoch == epoch
                    && s.page == page
                    && let Some(section) = s.section.upgrade()
                {
                    cached = Some((section, s.index, s.window_at));
                }
            }
        });
    }
    if let Some((section, index, window_at)) = &cached
        && *window_at != 0
    {
        if abort_coming && slice_coming(section.handle as usize, *index) {
            victory_gpu::title_memory_coming_raced(title, len);
            return RwStatus::Aborted;
        }
        // SAFETY: `section` keeps the permanent section window alive and
        // `window_at` came from `Section::window(index, 1)` (committed,
        // `within + len <= PAGE`).
        unsafe {
            let at = (*window_at as *mut u8).add(within);
            if write {
                std::ptr::copy_nonoverlapping(host, at, len);
            } else {
                std::ptr::copy_nonoverlapping(at, host, len);
            }
        }
        if !write
            && ((abort_coming && slice_coming(section.handle as usize, *index))
                || (TABLES[shard].epoch.load(Ordering::Acquire) != epoch
                    && !page_still_maps(page, section.handle as usize, *index)))
        {
            victory_gpu::title_memory_coming_raced(title, len);
            return RwStatus::Aborted;
        }
        section.mark_window_faulted_span(*index, within, len);
        return RwStatus::Done;
    }
    let was_cached = cached.is_some();
    let (slice, cache_epoch) = match cached {
        Some((section, index, _)) => (Slice { section, index }, Some(epoch)),
        None => {
            let table = table_shard(shard);
            let Some(slice) = table.get(&page).map(|e| e.slice.clone()) else {
                return RwStatus::Missing;
            };
            let e = TABLES[shard].epoch.load(Ordering::Acquire);
            drop(table);
            (slice, (e & 1 == 0).then_some(e))
        }
    };
    if abort_coming && slice_coming(slice.section.handle as usize, slice.index) {
        victory_gpu::title_memory_coming_raced(title, len);
        return RwStatus::Aborted;
    }
    let committed = super::on_wine()
        || slice.section.committed[slice.index / 64].load(Ordering::Acquire) >> (slice.index % 64)
            & 1
            != 0;
    if !write && !committed {
        if !was_cached
            && let Some(e) = cache_epoch
        {
            soft_cache_put(slot_idx, page, e, &slice, 0);
        }
        // Never written anywhere: zeros.
        count(12, 1);
        // SAFETY: the caller's `len` writable bytes.
        unsafe { host.write_bytes(0, len) };
        if let Some(e) = cache_epoch
            && TABLES[shard].epoch.load(Ordering::Acquire) != e
            && !page_still_maps(page, slice.section.handle as usize, slice.index)
        {
            victory_gpu::title_memory_coming_raced(title, len);
            return RwStatus::Aborted;
        }
        return RwStatus::Done;
    }
    let copy = |at: *mut u8| {
        // SAFETY: committed bytes of the section's own view (or of a view of
        // ours), `len` of them from `within` on, and the caller's bytes.
        unsafe {
            if write {
                std::ptr::copy_nonoverlapping(host, at.add(within), len);
            } else {
                std::ptr::copy_nonoverlapping(at.add(within), host, len);
            }
        }
    };
    let used_window = match slice.section.window(slice.index, 1) {
        Some(at) => {
            if let Some(e) = cache_epoch {
                soft_cache_put(slot_idx, page, e, &slice, at);
            }
            copy(at as *mut u8);
            true
        }
        None => match super::View::map(&slice, 1) {
            Some(mut view) => {
                copy(view.bytes().as_mut_ptr());
                false
            }
            None => return RwStatus::Missing,
        },
    };
    if !write
        && ((abort_coming && slice_coming(slice.section.handle as usize, slice.index))
            || (cache_epoch.is_some_and(|e| TABLES[shard].epoch.load(Ordering::Acquire) != e)
                && !page_still_maps(page, slice.section.handle as usize, slice.index)))
    {
        victory_gpu::title_memory_coming_raced(title, len);
        return RwStatus::Aborted;
    }
    if used_window {
        slice.section.mark_window_faulted_span(slice.index, within, len);
    }
    RwStatus::Done
}

/// Checks under the page's shard read lock whether `page` still maps to
/// `(section_handle, index)` after a shard epoch advance.
#[inline]
fn page_still_maps(page: usize, section_handle: usize, index: usize) -> bool {
    table_shard(table_shard_index(page))
        .get(&page)
        .is_some_and(|e| e.slice.section.handle as usize == section_handle && e.slice.index == index)
}

/// Batched version of [`read_write`] over a contiguous run of soft pages
/// `[title, title + len)`: tries the lock-free TLS `SOFT_CACHE` first for runs
/// up to 1 MiB (e.g. 256 KiB `Shadow::copy_filtered` pieces), otherwise locks
/// only the touched 16 MiB shard(s) one at a time, coalesces physically
/// contiguous copies/zeros, and runs the copies after releasing locks. Returns
/// the leading byte count handled before any missing page, or
/// [`victory_gpu::SOFT_BATCH_ABORTED`] if aborted due to a DirectStorage or
/// remap race.
enum RunOp {
    Zero { dst_off: usize, bytes: usize },
    Copy { src: usize, dst_off: usize, bytes: usize, sec_idx: usize },
    MapFallback { slice: Slice, within: usize, dst_off: usize, bytes: usize },
}

/// Pre-faults prototype PTEs across all `Section::window` `RunOp::Copy` ops in
/// a single batched `PrefetchVirtualMemory` call whenever total unfaulted
/// copy bytes `>= 128 KiB` (handling scattered 64 KiB soft mappings cleanly).
fn prefetch_ops_windows(ops: &[RunOp], sections: &[std::sync::Arc<super::Section>]) {
    use std::sync::atomic::AtomicUsize;
    use windows_sys::Win32::System::Memory::{PrefetchVirtualMemory, WIN32_MEMORY_RANGE_ENTRY};
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    if FAULT_IN_FLIGHT.load(Ordering::Acquire) >= 8 {
        return;
    }
    let total_copy_bytes: usize = ops
        .iter()
        .filter_map(|op| match op {
            RunOp::Copy { bytes, .. } => Some(*bytes),
            _ => None,
        })
        .sum();
    if total_copy_bytes < 128 * 1024 {
        return;
    }
    static PREFETCH_IN_FLIGHT: AtomicUsize = AtomicUsize::new(0);
    struct PrefetchGuard<'a>(&'a AtomicUsize);
    impl Drop for PrefetchGuard<'_> {
        fn drop(&mut self) {
            self.0.fetch_sub(1, Ordering::Release);
        }
    }
    let _prefetch_guard = PrefetchGuard(&PREFETCH_IN_FLIGHT);
    if PREFETCH_IN_FLIGHT.fetch_add(1, Ordering::AcqRel) >= 8 {
        return;
    }
    let unfaulted_bytes: usize = ops
        .iter()
        .filter_map(|op| match op {
            RunOp::Copy { src, bytes, sec_idx, .. } => {
                Some(sections[*sec_idx].unfaulted_window_bytes(*src, *bytes))
            }
            _ => None,
        })
        .sum();
    if unfaulted_bytes < 128 * 1024 {
        return;
    }
    thread_local! {
        static PREFETCH_SCRATCH: std::cell::RefCell<Vec<WIN32_MEMORY_RANGE_ENTRY>> =
            const { std::cell::RefCell::new(Vec::new()) };
    }
    PREFETCH_SCRATCH.with_borrow_mut(|ranges| {
        ranges.clear();
        for op in ops {
            if let RunOp::Copy { src, bytes, sec_idx, .. } = op {
                sections[*sec_idx].collect_unfaulted_window_ranges(*src, *bytes, ranges);
            }
        }
        if ranges.is_empty() {
            return;
        }
        // SAFETY: every entry resides inside a live permanent `MapViewOfFile`
        // window and covers pages already verified committed.
        unsafe { PrefetchVirtualMemory(GetCurrentProcess(), ranges.len(), ranges.as_ptr(), 0) };
    });
}

/// Resolves deferred `RunOp::MapFallback` section windows outside shard read locks.
fn resolve_pending_windows(
    ops: &mut [RunOp],
    sections: &mut Vec<std::sync::Arc<super::Section>>,
    pending: &mut Vec<(usize, usize, u64, bool, usize)>,
) {
    for (op_idx, page, epoch, can_cache, shard) in pending.drain(..) {
        let resolved = {
            let RunOp::MapFallback { ref slice, within, dst_off, bytes } = ops[op_idx] else {
                continue;
            };
            if let Some(at) = slice.section.window(slice.index, 1) {
                if can_cache && TABLES[shard].epoch.load(Ordering::Acquire) == epoch {
                    soft_cache_put(soft_cache_index(page), page, epoch, slice, at);
                }
                let sec_idx = if let Some(pos) = sections
                    .iter()
                    .rposition(|s| std::sync::Arc::ptr_eq(s, &slice.section))
                {
                    pos
                } else {
                    let pos = sections.len();
                    sections.push(slice.section.clone());
                    pos
                };
                Some((at + within, dst_off, bytes, sec_idx))
            } else {
                None
            }
        };
        if let Some((src, dst_off, bytes, sec_idx)) = resolved {
            ops[op_idx] = RunOp::Copy { src, dst_off, bytes, sec_idx };
        }
    }
}

thread_local! {
    static RUN_SCRATCH: std::cell::RefCell<(
        Vec<std::sync::Arc<super::Section>>,
        Vec<RunOp>,
        Vec<(usize, usize)>,
    )> = const { std::cell::RefCell::new((Vec::new(), Vec::new(), Vec::new())) };
}

fn read_write_run_with(
    title: usize,
    host: *mut u8,
    len: usize,
    write: bool,
    sections: &mut Vec<std::sync::Arc<super::Section>>,
    ops: &mut Vec<RunOp>,
    read_keys: &mut Vec<(usize, usize)>,
) -> usize {
    sections.clear();
    ops.clear();
    read_keys.clear();
    let end = match title.checked_add(len) {
        Some(e) => e,
        None => return 0,
    };
    let first_page = title - title % PAGE;
    let last_page = (end - 1) - (end - 1) % PAGE;
    let page_count = (last_page - first_page) / PAGE + 1;
    let on_wine = super::on_wine();
    let abort_coming = !write && victory_gpu::soft_abort_on_coming();

    // Lock-free TLS fast path for multi-page reads up to 8 MiB (covers full
    // 4 MiB / 8 MiB `Shadow` windows without touching any shard RwLock).
    const TLS_RUN_MAX_PAGES: usize = 128;
    if !write && page_count <= TLS_RUN_MAX_PAGES {
        let coming_seq = COMING_SLICES_SEQ.load(Ordering::Acquire);
        let check_coming = abort_coming && COMING_SLICES_ACTIVE.load(Ordering::Acquire) > 0;
        let mut tls_shards = [(0usize, 0u64, 0usize, 0usize, 0usize, 0usize); 4];
        let mut tls_shard_n = 0usize;
        let mut tls_hit = true;
        let mut tls_raced = false;
        let mut handled = 0usize;
        SOFT_CACHE.with(|cell| {
            let Ok(cache) = cell.try_borrow() else {
                tls_hit = false;
                return;
            };
            let Some(slots) = cache.as_ref() else {
                tls_hit = false;
                return;
            };
            for k in 0..page_count {
                let page = first_page + k * PAGE;
                let shard = table_shard_index(page);
                let epoch = if tls_shard_n > 0 && tls_shards[tls_shard_n - 1].0 == shard {
                    let cur = &mut tls_shards[tls_shard_n - 1];
                    cur.3 = page + PAGE;
                    cur.1
                } else {
                    let e = TABLES[shard].epoch.load(Ordering::Acquire);
                    if e & 1 != 0 || tls_shard_n >= tls_shards.len() {
                        tls_hit = false;
                        return;
                    }
                    let key_at = read_keys.len();
                    tls_shards[tls_shard_n] = (shard, e, page, page + PAGE, key_at, key_at);
                    tls_shard_n += 1;
                    e
                };
                let s = &slots[soft_cache_index(page)];
                if s.epoch != epoch || s.page != page || s.window_at == 0 {
                    tls_hit = false;
                    return;
                }
                let section_ptr = s.section.as_ptr();
                let (handle, sec_idx) = if let Some(pos) = sections
                    .iter()
                    .rposition(|prev| std::ptr::eq(std::sync::Arc::as_ptr(prev), section_ptr))
                {
                    (sections[pos].handle as usize, pos)
                } else {
                    let Some(section) = s.section.upgrade() else {
                        tls_hit = false;
                        return;
                    };
                    let h = section.handle as usize;
                    let pos = sections.len();
                    sections.push(section);
                    (h, pos)
                };
                let slice_key = (handle, s.index);
                if abort_coming
                    && check_coming
                    && COMING_SLICE_BLOOM[coming_bloom_idx(slice_key.0, slice_key.1)].load(Ordering::Acquire) > 0
                    && COMING_SLICES.lock().unwrap_or_else(|e| e.into_inner()).contains_key(&slice_key)
                {
                    tls_raced = true;
                    return;
                }
                if !write {
                    read_keys.push(slice_key);
                    tls_shards[tls_shard_n - 1].5 = read_keys.len();
                }
                let cur_addr = title + handled;
                let within = cur_addr - page;
                let bytes = (page + PAGE).min(end) - cur_addr;
                let src = s.window_at + within;
                match ops.last_mut() {
                    Some(RunOp::Copy { src: psrc, dst_off, bytes: prev, sec_idx: psec })
                        if *psrc + *prev == src && *dst_off + *prev == handled && *psec == sec_idx =>
                    {
                        *prev += bytes;
                    }
                    _ => ops.push(RunOp::Copy { src, dst_off: handled, bytes, sec_idx }),
                }
                handled += bytes;
            }
        });
        if tls_raced {
            ops.clear();
            sections.clear();
            victory_gpu::title_memory_coming_raced(title, len);
            return victory_gpu::SOFT_BATCH_ABORTED;
        }
        if tls_hit && handled == len {
            prefetch_ops_windows(ops, sections);
            for op in ops.drain(..) {
                if let RunOp::Copy { src, dst_off, bytes, sec_idx } = op {
                    // SAFETY: `sections` keeps each section's permanent window alive for the copy.
                    unsafe {
                        if write {
                            std::ptr::copy_nonoverlapping(host.add(dst_off), src as *mut u8, bytes);
                        } else {
                            std::ptr::copy_nonoverlapping(src as *const u8, host.add(dst_off), bytes);
                        }
                    }
                    sections[sec_idx].mark_window_addr_faulted(src, bytes);
                }
            }
            if write {
                sections.clear();
                return len;
            }
            let raced_coming = abort_coming
                && COMING_SLICES_SEQ.load(Ordering::Acquire) != coming_seq
                && COMING_SLICES_ACTIVE.load(Ordering::Acquire) > 0
                && read_keys
                    .iter()
                    .any(|&(h, idx)| COMING_SLICE_BLOOM[coming_bloom_idx(h, idx)].load(Ordering::Acquire) > 0)
                && {
                    let active = COMING_SLICES.lock().unwrap_or_else(|e| e.into_inner());
                    read_keys.iter().any(|k| active.contains_key(k))
                };
            if raced_coming {
                sections.clear();
                victory_gpu::title_memory_coming_raced(title, len);
                return victory_gpu::SOFT_BATCH_ABORTED;
            }
            // Keep `sections` alive across shard re-check to prevent handle-reuse ABA.
            let mut all_same = true;
            for &(sh, ep, lo, hi, key_lo, key_hi) in &tls_shards[..tls_shard_n] {
                if TABLES[sh].epoch.load(Ordering::Acquire) == ep {
                    continue;
                }
                let table = table_shard(sh);
                let mut expected = lo;
                let mut matched = key_lo;
                for (&page, entry) in table.range(lo..hi) {
                    if page != expected || matched >= key_hi {
                        break;
                    }
                    if (entry.slice.section.handle as usize, entry.slice.index) != read_keys[matched] {
                        break;
                    }
                    matched += 1;
                    match expected.checked_add(PAGE) {
                        Some(p) => expected = p,
                        None => break,
                    }
                }
                if matched != key_hi {
                    all_same = false;
                    break;
                }
            }
            sections.clear();
            if all_same {
                return len;
            }
        }
    }

    for _attempt in 0..3 {
        sections.clear();
        ops.clear();
        read_keys.clear();
        let mut zero_pages = 0u64;
        let mut handled = 0usize;
        let mut suspect_coming: Vec<(usize, usize)> = Vec::new();
        let mut pending_windows: Vec<(usize, usize, u64, bool, usize)> = Vec::new();
        let mut touched_shards: Vec<(usize, u64, usize, usize, usize, usize)> = Vec::new();
        let coming_seq = COMING_SLICES_SEQ.load(Ordering::Acquire);

        let check_coming = abort_coming && COMING_SLICES_ACTIVE.load(Ordering::Acquire) > 0;
        let mut expected_page = first_page;
        for_table_shards_ordered(first_page, end, |shard, lo, hi| {
            let table = table_shard(shard);
            let epoch = TABLES[shard].epoch.load(Ordering::Acquire);
            let can_cache = epoch & 1 == 0;
            let key_lo = read_keys.len();
            let mut stopped = false;
            for (&page, entry) in table.range(lo..hi) {
                if page != expected_page {
                    stopped = true;
                    break;
                }
                let cur_addr = title + handled;
                let within = cur_addr - page;
                let bytes = (page + PAGE).min(end) - cur_addr;
                let slice = &entry.slice;
                let slice_key = (slice.section.handle as usize, slice.index);
                if check_coming
                    && COMING_SLICE_BLOOM[coming_bloom_idx(slice_key.0, slice_key.1)].load(Ordering::Acquire) > 0
                {
                    suspect_coming.push(slice_key);
                }
                if !write {
                    read_keys.push(slice_key);
                }
                let committed = on_wine
                    || slice.section.committed[slice.index / 64].load(Ordering::Acquire)
                        >> (slice.index % 64)
                        & 1
                        != 0;
                if !write && !committed {
                    zero_pages += 1;
                    match ops.last_mut() {
                        Some(RunOp::Zero { dst_off, bytes: prev }) if *dst_off + *prev == handled => {
                            *prev += bytes;
                        }
                        _ => ops.push(RunOp::Zero { dst_off: handled, bytes }),
                    }
                } else if let Some(at) = slice.section.window_committed_fast(slice.index) {
                    if can_cache {
                        soft_cache_put(soft_cache_index(page), page, epoch, slice, at);
                    }
                    if !sections
                        .last()
                        .is_some_and(|s| std::sync::Arc::ptr_eq(s, &slice.section))
                    {
                        sections.push(slice.section.clone());
                    }
                    let sec_idx = sections.len() - 1;
                    let src = at + within;
                    match ops.last_mut() {
                        Some(RunOp::Copy { src: psrc, dst_off, bytes: prev, sec_idx: psec })
                            if *psrc + *prev == src && *dst_off + *prev == handled && *psec == sec_idx =>
                        {
                            *prev += bytes;
                        }
                        _ => ops.push(RunOp::Copy { src, dst_off: handled, bytes, sec_idx }),
                    }
                } else {
                    pending_windows.push((ops.len(), page, epoch, can_cache, shard));
                    ops.push(RunOp::MapFallback {
                        slice: slice.clone(),
                        within,
                        dst_off: handled,
                        bytes,
                    });
                }
                handled += bytes;
                expected_page = match expected_page.checked_add(PAGE) {
                    Some(p) => p,
                    None => {
                        stopped = true;
                        break;
                    }
                };
            }
            let key_hi = read_keys.len();
            if key_hi > key_lo {
                touched_shards.push((shard, epoch, lo, hi, key_lo, key_hi));
            }
            !stopped && expected_page >= hi
        });

        if abort_coming
            && !suspect_coming.is_empty()
            && {
                let active = COMING_SLICES.lock().unwrap_or_else(|e| e.into_inner());
                suspect_coming.iter().any(|k| active.contains_key(k))
            }
        {
            ops.clear();
            sections.clear();
            victory_gpu::title_memory_coming_raced(title, len);
            return victory_gpu::SOFT_BATCH_ABORTED;
        }

        if zero_pages > 0 {
            count(12, zero_pages);
        }

        resolve_pending_windows(ops, sections, &mut pending_windows);
        prefetch_ops_windows(ops, sections);

        let mut result = handled;
        for op in ops.drain(..) {
            match op {
                RunOp::Zero { dst_off, bytes } => {
                    // SAFETY: `dst_off + bytes <= len`; caller guarantees `host` is writable.
                    unsafe { host.add(dst_off).write_bytes(0, bytes) };
                }
                RunOp::Copy { src, dst_off, bytes, sec_idx } => {
                    // SAFETY: `sections` keeps each section's permanent window alive for the copy.
                    unsafe {
                        if write {
                            std::ptr::copy_nonoverlapping(host.add(dst_off), src as *mut u8, bytes);
                        } else {
                            std::ptr::copy_nonoverlapping(src as *const u8, host.add(dst_off), bytes);
                        }
                    }
                    sections[sec_idx].mark_window_addr_faulted(src, bytes);
                }
                RunOp::MapFallback { slice, within, dst_off, bytes } => {
                    let Some(mut view) = super::View::map(&slice, 1) else {
                        result = dst_off;
                        break;
                    };
                    // SAFETY: `view` is a live single-page mapping; `within + bytes <= PAGE`.
                    unsafe {
                        let at = view.bytes().as_mut_ptr().add(within);
                        if write {
                            std::ptr::copy_nonoverlapping(host.add(dst_off), at, bytes);
                        } else {
                            std::ptr::copy_nonoverlapping(at, host.add(dst_off), bytes);
                        }
                    }
                }
            }
        }
        ops.clear();
        if write || result == 0 {
            sections.clear();
            return result;
        }
        // Re-validate COMING_SLICES (via lock-free bloom first) and per-shard
        // epochs after copying so we never stitch 64 KiB macro-tiles from two
        // different textures or half-written BC blocks.
        let raced_coming = abort_coming
            && COMING_SLICES_SEQ.load(Ordering::Acquire) != coming_seq
            && COMING_SLICES_ACTIVE.load(Ordering::Acquire) > 0
            && read_keys
                .iter()
                .any(|&(h, idx)| COMING_SLICE_BLOOM[coming_bloom_idx(h, idx)].load(Ordering::Acquire) > 0)
            && {
                let active = COMING_SLICES.lock().unwrap_or_else(|e| e.into_inner());
                read_keys.iter().any(|k| active.contains_key(k))
            };
        if raced_coming {
            sections.clear();
            victory_gpu::title_memory_coming_raced(title, len);
            return victory_gpu::SOFT_BATCH_ABORTED;
        }
        // Keep `sections` alive across the re-check below to prevent handle-reuse ABA.
        let mut all_same = true;
        for &(shard, epoch, lo, hi, key_lo, key_hi) in &touched_shards {
            if TABLES[shard].epoch.load(Ordering::Acquire) == epoch {
                continue;
            }
            let table = table_shard(shard);
            let mut expected = lo;
            let mut matched = key_lo;
            for (&page, entry) in table.range(lo..hi) {
                if page != expected || matched >= key_hi {
                    break;
                }
                if (entry.slice.section.handle as usize, entry.slice.index) != read_keys[matched] {
                    break;
                }
                matched += 1;
                match expected.checked_add(PAGE) {
                    Some(p) => expected = p,
                    None => break,
                }
            }
            if matched != key_hi {
                all_same = false;
                break;
            }
        }
        sections.clear();
        if all_same {
            return result;
        }
    }
    victory_gpu::title_memory_coming_raced(title, len);
    victory_gpu::SOFT_BATCH_ABORTED
}

fn read_write_run(title: usize, host: *mut u8, len: usize, write: bool) -> usize {
    if len == 0 {
        return 0;
    }
    let end = match title.checked_add(len) {
        Some(e) => e,
        None => return 0,
    };
    let first_page = title - title % PAGE;
    let last_page = (end - 1) - (end - 1) % PAGE;
    if first_page == last_page {
        return match read_write_status(title, host, len, write) {
            RwStatus::Done => len,
            RwStatus::Missing => 0,
            RwStatus::Aborted => victory_gpu::SOFT_BATCH_ABORTED,
        };
    }
    RUN_SCRATCH.with(|cell| {
        if let Ok(mut guard) = cell.try_borrow_mut() {
            let (sections, ops, read_keys) = &mut *guard;
            read_write_run_with(title, host, len, write, sections, ops, read_keys)
        } else {
            let (mut sections, mut ops, mut read_keys) = (Vec::new(), Vec::new(), Vec::new());
            read_write_run_with(title, host, len, write, &mut sections, &mut ops, &mut read_keys)
        }
    })
}

/// Zero-copy read visitor over a contiguous run of soft pages `[title, title + len)`:
/// invokes `visit(offset, Some(slice), bytes)` directly on pinned `Section::window`
/// memory (or `None` for uncommitted zero pages), avoiding intermediate staging copies.
/// Returns bytes visited, `0` if a leading page is missing, or `SOFT_BATCH_ABORTED`
/// if a concurrent DirectStorage write or remap invalidated the read (caller must
/// invalidate any derived hashes and fall back).
fn visit_read_run(
    title: usize,
    len: usize,
    visit: &mut dyn FnMut(usize, Option<&[u8]>, usize),
) -> usize {
    if len == 0 {
        return 0;
    }
    RUN_SCRATCH.with(|cell| {
        if let Ok(mut guard) = cell.try_borrow_mut() {
            let (sections, ops, read_keys) = &mut *guard;
            visit_read_run_with(title, len, visit, sections, ops, read_keys)
        } else {
            let (mut sections, mut ops, mut read_keys) = (Vec::new(), Vec::new(), Vec::new());
            visit_read_run_with(title, len, visit, &mut sections, &mut ops, &mut read_keys)
        }
    })
}

fn visit_read_run_with(
    title: usize,
    len: usize,
    visit: &mut dyn FnMut(usize, Option<&[u8]>, usize),
    sections: &mut Vec<std::sync::Arc<super::Section>>,
    ops: &mut Vec<RunOp>,
    read_keys: &mut Vec<(usize, usize)>,
) -> usize {
    sections.clear();
    ops.clear();
    read_keys.clear();
    let end = match title.checked_add(len) {
        Some(e) => e,
        None => return 0,
    };
    let first_page = title - title % PAGE;
    let last_page = (end - 1) - (end - 1) % PAGE;
    let page_count = (last_page - first_page) / PAGE + 1;
    let on_wine = super::on_wine();
    let abort_coming = victory_gpu::soft_abort_on_coming();
    let coming_seq = COMING_SLICES_SEQ.load(Ordering::Acquire);
    let check_coming = abort_coming && COMING_SLICES_ACTIVE.load(Ordering::Acquire) > 0;

    // 1. Lock-free TLS fast path up to 8 MiB (128 pages).
    const TLS_RUN_MAX_PAGES: usize = 128;
    if page_count <= TLS_RUN_MAX_PAGES {
        let mut tls_shards = [(0usize, 0u64); 4];
        let mut tls_shard_n = 0usize;
        let mut tls_hit = true;
        let mut tls_raced = false;
        let mut handled = 0usize;
        SOFT_CACHE.with(|cell| {
            let Ok(cache) = cell.try_borrow() else {
                tls_hit = false;
                return;
            };
            let Some(slots) = cache.as_ref() else {
                tls_hit = false;
                return;
            };
            for k in 0..page_count {
                let page = first_page + k * PAGE;
                let shard = table_shard_index(page);
                let epoch = if tls_shard_n > 0 && tls_shards[tls_shard_n - 1].0 == shard {
                    tls_shards[tls_shard_n - 1].1
                } else {
                    let e = TABLES[shard].epoch.load(Ordering::Acquire);
                    if e & 1 != 0 || tls_shard_n >= tls_shards.len() {
                        tls_hit = false;
                        return;
                    }
                    tls_shards[tls_shard_n] = (shard, e);
                    tls_shard_n += 1;
                    e
                };
                let s = &slots[soft_cache_index(page)];
                if s.epoch != epoch || s.page != page || s.window_at == 0 {
                    tls_hit = false;
                    return;
                }
                let section_ptr = s.section.as_ptr();
                let (handle, sec_idx) = if let Some(pos) = sections
                    .iter()
                    .rposition(|prev| std::ptr::eq(std::sync::Arc::as_ptr(prev), section_ptr))
                {
                    (sections[pos].handle as usize, pos)
                } else {
                    let Some(section) = s.section.upgrade() else {
                        tls_hit = false;
                        return;
                    };
                    let h = section.handle as usize;
                    let pos = sections.len();
                    sections.push(section);
                    (h, pos)
                };
                let slice_key = (handle, s.index);
                if abort_coming
                    && check_coming
                    && COMING_SLICE_BLOOM[coming_bloom_idx(slice_key.0, slice_key.1)].load(Ordering::Acquire) > 0
                    && COMING_SLICES.lock().unwrap_or_else(|e| e.into_inner()).contains_key(&slice_key)
                {
                    tls_raced = true;
                    return;
                }
                read_keys.push(slice_key);
                let cur_addr = title + handled;
                let within = cur_addr - page;
                let bytes = (page + PAGE).min(end) - cur_addr;
                let src = s.window_at + within;
                match ops.last_mut() {
                    Some(RunOp::Copy { src: psrc, dst_off, bytes: prev, sec_idx: psec })
                        if *psrc + *prev == src && *dst_off + *prev == handled && *psec == sec_idx =>
                    {
                        *prev += bytes;
                    }
                    _ => ops.push(RunOp::Copy { src, dst_off: handled, bytes, sec_idx }),
                }
                handled += bytes;
            }
        });
        if tls_raced {
            ops.clear();
            sections.clear();
            victory_gpu::title_memory_coming_raced(title, len);
            return victory_gpu::SOFT_BATCH_ABORTED;
        }
        if tls_hit && handled == len {
            prefetch_ops_windows(ops, sections);
            for op in ops.drain(..) {
                if let RunOp::Copy { src, dst_off, bytes, sec_idx } = op {
                    // SAFETY: `sections` keeps each section's permanent window alive for the slice lifetime.
                    let slice = unsafe { std::slice::from_raw_parts(src as *const u8, bytes) };
                    visit(dst_off, Some(slice), bytes);
                    sections[sec_idx].mark_window_addr_faulted(src, bytes);
                }
            }
            let raced_coming = abort_coming
                && COMING_SLICES_SEQ.load(Ordering::Acquire) != coming_seq
                && COMING_SLICES_ACTIVE.load(Ordering::Acquire) > 0
                && read_keys
                    .iter()
                    .any(|&(h, idx)| COMING_SLICE_BLOOM[coming_bloom_idx(h, idx)].load(Ordering::Acquire) > 0)
                && {
                    let active = COMING_SLICES.lock().unwrap_or_else(|e| e.into_inner());
                    read_keys.iter().any(|k| active.contains_key(k))
                };
            if raced_coming {
                sections.clear();
                victory_gpu::title_memory_coming_raced(title, len);
                return victory_gpu::SOFT_BATCH_ABORTED;
            }
            let mut all_same = true;
            for &(sh, ep) in &tls_shards[..tls_shard_n] {
                if TABLES[sh].epoch.load(Ordering::Acquire) == ep {
                    continue;
                }
                let table = table_shard(sh);
                for (k, &key) in read_keys.iter().enumerate() {
                    let page = first_page + k * PAGE;
                    if table_shard_index(page) != sh {
                        continue;
                    }
                    if !table
                        .get(&page)
                        .is_some_and(|e| (e.slice.section.handle as usize, e.slice.index) == key)
                    {
                        all_same = false;
                        break;
                    }
                }
                if !all_same {
                    break;
                }
            }
            sections.clear();
            if !all_same {
                victory_gpu::title_memory_coming_raced(title, len);
                return victory_gpu::SOFT_BATCH_ABORTED;
            }
            return len;
        }
        ops.clear();
        sections.clear();
        read_keys.clear();
    }

    // 2. Sharded table lookup path (populates `SOFT_CACHE` for subsequent calls).
    let mut zero_pages = 0u64;
    let mut handled = 0usize;
    let mut suspect_coming: Vec<(usize, usize)> = Vec::new();
    let mut pending_windows: Vec<(usize, usize, u64, bool, usize)> = Vec::new();
    let mut touched_shards: Vec<(usize, u64, usize, usize, usize, usize)> = Vec::new();
    let mut expected_page = first_page;
    for_table_shards_ordered(first_page, end, |shard, lo, hi| {
        let table = table_shard(shard);
        let epoch = TABLES[shard].epoch.load(Ordering::Acquire);
        let can_cache = epoch & 1 == 0;
        let key_lo = read_keys.len();
        let mut stopped = false;
        for (&page, entry) in table.range(lo..hi) {
            if page != expected_page {
                stopped = true;
                break;
            }
            let cur_addr = title + handled;
            let within = cur_addr - page;
            let bytes = (page + PAGE).min(end) - cur_addr;
            let slice = &entry.slice;
            let slice_key = (slice.section.handle as usize, slice.index);
            if check_coming
                && COMING_SLICE_BLOOM[coming_bloom_idx(slice_key.0, slice_key.1)].load(Ordering::Acquire) > 0
            {
                suspect_coming.push(slice_key);
            }
            read_keys.push(slice_key);
            let committed = on_wine
                || slice.section.committed[slice.index / 64].load(Ordering::Acquire)
                    >> (slice.index % 64)
                    & 1
                    != 0;
            if !committed {
                zero_pages += 1;
                match ops.last_mut() {
                    Some(RunOp::Zero { dst_off, bytes: prev }) if *dst_off + *prev == handled => {
                        *prev += bytes;
                    }
                    _ => ops.push(RunOp::Zero { dst_off: handled, bytes }),
                }
            } else if let Some(at) = slice.section.window_committed_fast(slice.index) {
                if can_cache {
                    soft_cache_put(soft_cache_index(page), page, epoch, slice, at);
                }
                if !sections
                    .last()
                    .is_some_and(|s| std::sync::Arc::ptr_eq(s, &slice.section))
                {
                    sections.push(slice.section.clone());
                }
                let sec_idx = sections.len() - 1;
                let src = at + within;
                match ops.last_mut() {
                    Some(RunOp::Copy { src: psrc, dst_off, bytes: prev, sec_idx: psec })
                        if *psrc + *prev == src && *dst_off + *prev == handled && *psec == sec_idx =>
                    {
                        *prev += bytes;
                    }
                    _ => ops.push(RunOp::Copy { src, dst_off: handled, bytes, sec_idx }),
                }
            } else {
                pending_windows.push((ops.len(), page, epoch, can_cache, shard));
                ops.push(RunOp::MapFallback {
                    slice: slice.clone(),
                    within,
                    dst_off: handled,
                    bytes,
                });
            }
            handled += bytes;
            expected_page = match expected_page.checked_add(PAGE) {
                Some(p) => p,
                None => {
                    stopped = true;
                    break;
                }
            };
        }
        let key_hi = read_keys.len();
        if key_hi > key_lo {
            touched_shards.push((shard, epoch, lo, hi, key_lo, key_hi));
        }
        !stopped && expected_page >= hi
    });

    if abort_coming
        && !suspect_coming.is_empty()
        && {
            let active = COMING_SLICES.lock().unwrap_or_else(|e| e.into_inner());
            suspect_coming.iter().any(|k| active.contains_key(k))
        }
    {
        ops.clear();
        sections.clear();
        victory_gpu::title_memory_coming_raced(title, len);
        return victory_gpu::SOFT_BATCH_ABORTED;
    }

    if zero_pages > 0 {
        count(12, zero_pages);
    }

    resolve_pending_windows(ops, sections, &mut pending_windows);
    prefetch_ops_windows(ops, sections);

    let mut result = handled;
    for op in ops.drain(..) {
        match op {
            RunOp::Zero { dst_off, bytes } => {
                visit(dst_off, None, bytes);
            }
            RunOp::Copy { src, dst_off, bytes, sec_idx } => {
                // SAFETY: `sections` keeps each section's permanent window alive for the slice lifetime.
                let slice = unsafe { std::slice::from_raw_parts(src as *const u8, bytes) };
                visit(dst_off, Some(slice), bytes);
                sections[sec_idx].mark_window_addr_faulted(src, bytes);
            }
            RunOp::MapFallback { slice, within, dst_off, bytes } => {
                let Some(mut view) = super::View::map(&slice, 1) else {
                    result = dst_off;
                    break;
                };
                let slice = &view.bytes()[within..within + bytes];
                visit(dst_off, Some(slice), bytes);
            }
        }
    }
    ops.clear();
    sections.clear();
    if result == 0 {
        return 0;
    }
    let raced_coming = abort_coming
        && COMING_SLICES_SEQ.load(Ordering::Acquire) != coming_seq
        && COMING_SLICES_ACTIVE.load(Ordering::Acquire) > 0
        && read_keys
            .iter()
            .any(|&(h, idx)| COMING_SLICE_BLOOM[coming_bloom_idx(h, idx)].load(Ordering::Acquire) > 0)
        && {
            let active = COMING_SLICES.lock().unwrap_or_else(|e| e.into_inner());
            read_keys.iter().any(|k| active.contains_key(k))
        };
    if raced_coming {
        victory_gpu::title_memory_coming_raced(title, len);
        return victory_gpu::SOFT_BATCH_ABORTED;
    }
    for &(shard, epoch, lo, hi, key_lo, key_hi) in &touched_shards {
        if TABLES[shard].epoch.load(Ordering::Acquire) == epoch {
            continue;
        }
        let table = table_shard(shard);
        let mut expected = lo;
        let mut matched = key_lo;
        for (&page, entry) in table.range(lo..hi) {
            if page != expected || matched >= key_hi {
                break;
            }
            if (entry.slice.section.handle as usize, entry.slice.index) != read_keys[matched] {
                break;
            }
            matched += 1;
            match expected.checked_add(PAGE) {
                Some(p) => expected = p,
                None => break,
            }
        }
        if matched != key_hi {
            victory_gpu::title_memory_coming_raced(title, len);
            return victory_gpu::SOFT_BATCH_ABORTED;
        }
    }
    result
}

/// For the copier's line: what the table did since the last one.
pub(super) fn line(secs: f64) -> Option<String> {
    if level() == 0 && !ANY.load(Ordering::Acquire) {
        return None;
    }
    let n: [u64; 32] = std::array::from_fn(|i| COUNTS[i].swap(0, Ordering::Relaxed));
    let [read, written, passed, told_elsewhere, through_other, gpu_only] = victory_gpu::soft_counts();
    let (mut pages, mut mapped) = (0usize, 0usize);
    for shard in 0..TABLE_SHARDS {
        let table = table_shard(shard);
        pages += table.len();
        mapped += table.values().filter(|e| e.mapped.load(Ordering::Acquire)).count();
    }
    let per = |n: u64| n as f64 / secs;
    Some(format!(
        "streamed pages in our table (VICTORY_SOFT_PAGES={}) per second: {:.0} pages changed ({:.0} of them the same page again) by {:.1} page-mapping copies and {:.1} maps of the title's; \
         {:.1} pages touched and mapped ({:.1} by the title's code, the rest by ours; {:.2} ms in those faults; the GPU side's handler passed {:.1}; {:.1} could not be mapped), {:.1} so mapped unmapped again, \
         {:.1} views of before taken away, {:.1} handed back to the title's own maps, {:.1} mapped for a kernel write, {:.1} for a kernel read; our GPU side read {:.0} and wrote {:.0} pages through it \
         (reads that found only zeros {:.0}, {:.0} of them of pages never committed); pages in it changed by writes told or done at an address of theirs {:.1}, whose other view (its page pool) was opened for writing {:.1}; {:.1} pages put in it in memory only the GPU uses; now {} pages in it, {} of them mapped",
        level(),
        per(n[0]),
        per(n[1]),
        per(n[2]),
        per(n[3]),
        per(n[4]),
        per(n[11]),
        n[5] as f64 / 1e6 / secs,
        per(passed),
        per(n[10]),
        per(n[6]),
        per(n[7]),
        per(n[8]),
        per(n[9]),
        per(n[31]),
        per(read),
        per(written),
        per(n[12] + n[13]),
        per(n[12]),
        per(told_elsewhere),
        per(through_other),
        per(gpu_only),
        pages,
        mapped
    ) + &{
        let [calls, scattered, ns, longest] = std::array::from_fn(|i| SCATTERED[i].swap(0, Ordering::Relaxed));
        format!(
            "; the title's scattered maps (VICTORY_SOFT_TITLE_MAPS={}): {:.1} calls of {:.0} pages, {:.2} ms in them, the longest {:.2} ms; {:.1} pages put in the table, \
             {:.1} of them mapped beside it; {:.1} views left to be unmapped beside it, {:.1} of them unmapped in its call after all; {:.1} maps where the old view was still to go; \
             at most {} unmappings and {} mappings to do beside it; {:.1} of those maps of the page the old view shows, the views left {:.1} ms before on average; {:.1} pages over another; \
             per second the calls waited {:.2} ms for the page lock (one at most {:.2}), {:.2} ms for the change of mapping (at most {:.2}), {:.2} ms for old views to go before either (at most {:.2}); \
             an unmapping beside them takes {:.0} us; pages DirectStorage wrote straight into, not mapped (VICTORY_SOFT_WRITE_PAGES) {:.1}; what is told once more (VICTORY_SOFT_TOLD={}): {:.2} ms a second in the telling, {:.2} waiting for mappings, {:.2} marking the pages bytes come into; \
             pages touched and mapped per second by thread (VICTORY_SOFT_AHEAD={}): {}",
            aside(),
            per(calls),
            per(scattered),
            ns as f64 / 1e6 / secs,
            longest as f64 / 1e6,
            per(n[14]),
            per(n[17]),
            per(n[15]),
            per(n[16]),
            per(n[18]),
            MOST_BESIDE[0].swap(0, Ordering::Relaxed),
            MOST_BESIDE[1].swap(0, Ordering::Relaxed),
            per(n[19]),
            n[20] as f64 / 1e3 / n[18].max(1) as f64,
            per(n[26]),
            n[21] as f64 / 1e6 / secs,
            LONGEST[0].swap(0, Ordering::Relaxed) as f64 / 1e6,
            n[22] as f64 / 1e6 / secs,
            LONGEST[1].swap(0, Ordering::Relaxed) as f64 / 1e6,
            n[23] as f64 / 1e6 / secs,
            LONGEST[2].swap(0, Ordering::Relaxed) as f64 / 1e6,
            n[24] as f64 / n[25].max(1) as f64,
            per(n[27]),
            u8::from(victory_gpu::soft_told()),
            n[28] as f64 / 1e6 / secs,
            n[29] as f64 / 1e6 / secs,
            n[30] as f64 / 1e6 / secs,
            ahead(),
            by_thread(secs),
        )
    })
}

/// Tests: a place at which who comes by with an address of a range is held
/// until let on. (Of other addresses nobody is: another test's thread that
/// waits for such a one holds the page lock, and who holds here may need it.)
#[cfg(test)]
struct Pause(Mutex<((usize, usize), u64)>, Condvar);

#[cfg(test)]
impl Pause {
    const fn new() -> Pause {
        Pause(Mutex::new(((0, 0), 0)), Condvar::new())
    }
    fn lock(&self) -> std::sync::MutexGuard<'_, ((usize, usize), u64)> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
    fn pass(&self, at: usize) {
        let held = |h: &((usize, usize), u64)| (h.0.0..h.0.1).contains(&at);
        let mut h = self.lock();
        if held(&h) {
            h.1 += 1;
            self.1.notify_all();
        }
        while held(&h) {
            h = self.1.wait(h).unwrap_or_else(|e| e.into_inner());
        }
    }
    /// Holds whoever comes by with an address of the `n` pages at `at` from
    /// now on, until [`Pause::let_on`] or what this returns is dropped (a test
    /// that fails holds nobody for good).
    fn hold(&'static self, at: usize, n: usize) -> Held {
        *self.lock() = ((at, at + n * PAGE), 0);
        Held(self)
    }
    /// Until one is held; false after a while.
    fn reached(&self) -> bool {
        let (held, _) = self
            .1
            .wait_timeout_while(self.lock(), std::time::Duration::from_secs(10), |h| h.1 == 0)
            .unwrap_or_else(|e| e.into_inner());
        held.1 != 0
    }
    fn let_on(&self) {
        self.lock().0 = (0, 0);
        self.1.notify_all();
    }
}

#[cfg(test)]
struct Held(&'static Pause);

#[cfg(test)]
impl Drop for Held {
    fn drop(&mut self) {
        self.0.let_on();
    }
}

#[cfg(test)]
static PAUSE_MAPPING: Pause = Pause::new();
#[cfg(test)]
static PAUSE_LEAVING: Pause = Pause::new();
/// Where the next that maps or unmaps panics (0: nowhere).
#[cfg(test)]
static PANIC_AT: AtomicUsize = AtomicUsize::new(0);
#[cfg(test)]
fn panic_at(at: usize) {
    if PANIC_AT.compare_exchange(at, 0, Ordering::SeqCst, Ordering::SeqCst).is_ok() {
        panic!("as the test asks, at {at:#x}");
    }
}
/// How many unmappings at an address are refused, as by Windows.
#[cfg(test)]
static REFUSED: Mutex<BTreeMap<usize, u32>> = Mutex::new(BTreeMap::new());
/// Before a thread beside the title takes a view to unmap it.
#[cfg(test)]
static PAUSE_BESIDE: Pause = Pause::new();

#[cfg(test)]
#[path = "soft_tests.rs"]
mod tests;
