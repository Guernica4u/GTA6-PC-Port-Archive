//! Cold title-private pages handed back to Windows while the PC is short of
//! physical memory (`VICTORY_TRIM_BELOW_MB`). Ported from MiniVI `dc8197ef`
//! (`crates/victory-gpu/src/trim.rs`, adapted there from `LinkoArts/VIctory`
//! `7839a18`/`2fa2113`, GPL-3.0).
//!
//! **Experimental and strictly off by default.** Nothing arms itself from the
//! host's RAM size: with the switch unset (or `0`) no thread is started and no
//! state is kept, and `watch`/`inplace` keep no range journals. The switch only
//! exists for a test host that is short of RAM.
//!
//! Most of what the process holds in RAM is title-private memory touched once
//! while streaming or loading the world and rarely touched again. On 16 GiB
//! systems Windows only trims under extreme pressure, causing multi-second
//! paging freezes mid-frame. This thread is the opt-in experiment of trimming
//! some of that memory earlier and in paced pieces.
//!
//! Only the title's own committed private memory is trimmed ([`scan`]):
//! allocations registered via [`title_allocated`]
//! (`crate::watch::title_memory_allocated`), minus every region opened as a
//! host D3D12 heap ([`opened_whole`], [`opened_part`] from
//! `crate::inplace::open`) and minus write-combined title ranges
//! ([`write_combined`]). Runtime heaps, thread stacks, mapped sections (a
//! section-backed `From::Section` heap is a view of a file mapping), images,
//! guard pages, write-combined memory, and GPU-shared driver allocations are
//! never touched: they are not `MEM_PRIVATE` title allocations, or are
//! subtracted below.
//!
//! - **`VICTORY_TRIM_BELOW_MB=<MB>`:** opt in by giving the trigger threshold
//!   of available physical RAM in MiB. Unset, `0`, or a value that is not a
//!   number means **off**. There is no RAM-size default.
//!
//! # Locking
//!
//! [`OPEN_LOCK`] is only held for short, syscall-free bookkeeping: one
//! read-lock hold per batch of at most [`BATCH`] candidates to refresh the
//! exclusions and keep the candidates they still allow, and one brief hold per
//! candidate before its `VirtualUnlock`. It is never held across
//! `VirtualQuery`, `VirtualUnlock`, or a sleep (it used to be held across the
//! whole pass, which blocked `crate::inplace::open`'s write lock for seconds).
//!
//! # TOCTOU
//!
//! The address space is walked and each chunk is queried outside the lock, so
//! the classifiers can be stale by the time the syscall lands. Every chunk is
//! therefore re-verified immediately before it: a fresh `VirtualQuery` must
//! still say committed `MEM_PRIVATE` memory whose protection is not
//! guard/write-combined/no-access, and a brief lock re-check against the
//! current `TITLE` / `OPENED` / write-combined state must still allow it
//! (re-snapshotting when [`STATE_GEN`] moved). A title thread can still free
//! or open a heap on the chunk in the few instructions between that last
//! re-check and the `VirtualUnlock`, or between the query and the call. That
//! window cannot be closed without holding a lock across the syscall, which is
//! what this file no longer does: `VirtualUnlock` only makes committed pages
//! eligible for paging (it does not discard them), so the exposure is one
//! unlocked chunk on memory that was title-private when checked, not lost data.
//!
//! Pressure comes from [`crate::residency`] (the same samples the once-a-second
//! sweep takes): the thread only trims while available physical RAM is under
//! the threshold, at most every 30 s, and only after the working set grew by
//! 2 GiB since the last trim settled.

use std::collections::BTreeSet;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, Once, OnceLock, RwLock, RwLockWriteGuard};
use std::time::{Duration, Instant};
use windows_sys::Win32::System::Memory::{
    MEM_COMMIT, MEM_IMAGE, MEM_MAPPED, MEM_PRIVATE, MEMORY_BASIC_INFORMATION, PAGE_GUARD, PAGE_NOACCESS, PAGE_WRITECOMBINE,
    VirtualQuery, VirtualUnlock,
};

const LOOK_EVERY: Duration = Duration::from_secs(2);
const TRIM_EVERY_S: u64 = 30;
const GROWTH_MB: u64 = 2048;
const SETTLE: Duration = Duration::from_secs(5);
/// One `VirtualUnlock` call: 16 MiB pieces keep a single call short.
const PIECE: usize = 16 << 20;
/// After this many bytes or calls, pause so the title's threads are not kept
/// off the CPU by a long stream of unlock calls.
const PAUSE_BYTES: usize = 64 << 20;
const PAUSE_CALLS: u64 = 256;
const PAUSE: Duration = Duration::from_millis(2);
/// Candidates whose exclusions are checked under one brief `OPEN_LOCK.read()`
/// hold: 64 × 16 MiB, so no hold covers more than 1 GiB of address space.
const BATCH: usize = 64;

/// Set only once the trim thread has been spawned (`start_with`); the off path
/// never touches it.
static STARTED: Once = Once::new();

/// `VICTORY_TRIM_BELOW_MB` in bytes; `0` means off.
fn below() -> u64 {
    static BELOW: OnceLock<u64> = OnceLock::new();
    *BELOW.get_or_init(|| {
        let value = std::env::var("VICTORY_TRIM_BELOW_MB").ok();
        let below = below_from(value.as_deref());
        if value.is_some() && below == 0 {
            tracing::warn!("VICTORY_TRIM_BELOW_MB is not a positive number of MiB: working-set trimming stays off");
        }
        below
    })
}

/// The threshold from the switch value: strictly opt-in, so no value (and `0`,
/// and anything that is not a number) is off. There is no RAM-size default.
fn below_from(value: Option<&str>) -> u64 {
    match value {
        Some(v) => v.trim().parse::<u64>().ok().map_or(0, |mb| mb.saturating_mul(1 << 20)),
        None => 0,
    }
}

fn on() -> bool {
    below() != 0
}

/// Allocation bases of the title's private memory.
static TITLE: Mutex<BTreeSet<usize>> = Mutex::new(BTreeSet::new());

/// Process memory opened as a host D3D12 heap: whole allocations by
/// `AllocationBase`, and partial sub-ranges `[start, end)`.
/// Entries are intentionally retained conservatively because a host heap can
/// outlive the title's free until in-flight GPU work completes.
static OPENED: Mutex<(BTreeSet<usize>, Vec<(usize, usize)>)> = Mutex::new((BTreeSet::new(), Vec::new()));

/// A title range the title asked to be write-combined, and the allocation base
/// it was noted under. Write-combined memory must be left resident, so it is
/// subtracted from every candidate. The journal is pruned by [`title_freed`]
/// (and is only written while the switch is on), so it cannot grow for a run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct WrittenRange {
    base: usize,
    start: usize,
    end: usize,
}

static WRITTEN: Mutex<Vec<WrittenRange>> = Mutex::new(Vec::new());

/// Monotonic generation bumped whenever `TITLE` loses an entry, `OPENED` grows,
/// or a write-combined range is added or pruned, so an in-progress trim
/// refreshes its exclusion snapshot before unlocking any further chunk.
static STATE_GEN: AtomicU64 = AtomicU64::new(0);

/// Serializes D3D12 in-place heap opening (`write`) against trim bookkeeping
/// (`read`) so a newly opened in-place heap is recorded before a trim can still
/// see the memory as title-private.
///
/// The read side is never held across a syscall or a sleep (see the module
/// docs): a trim takes it for one batch of candidates at a time, and once more,
/// briefly, right before each `VirtualUnlock`.
///
/// Lock ordering: `OPEN_LOCK` is always acquired *before* leaf locks
/// (`TITLE`, `OPENED`, `WRITTEN`), which are never nested.
static OPEN_LOCK: RwLock<()> = RwLock::new(());

fn bump_gen() {
    STATE_GEN.fetch_add(1, Ordering::Release);
}

/// Holds the write side of `OPEN_LOCK` while `inplace::open` records a host
/// heap and opens it via `OpenExistingHeapFromAddress*`. Returns `None` when
/// trimming is disabled so there is zero overhead on the default off path.
pub(crate) fn open_heap_guard() -> Option<RwLockWriteGuard<'static, ()>> {
    on().then(|| OPEN_LOCK.write().unwrap_or_else(|e| e.into_inner()))
}

fn allocation_base(at: usize) -> Option<usize> {
    // SAFETY: plain data filled in by `VirtualQuery`.
    let mut m: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: valid output pointer of the given byte size.
    (unsafe { VirtualQuery(at as *const _, &mut m, std::mem::size_of_val(&m)) } != 0).then_some(m.AllocationBase as usize)
}

pub(crate) fn title_allocated(at: usize) {
    if on()
        && let Some(base) = allocation_base(at)
    {
        TITLE.lock().unwrap_or_else(|e| e.into_inner()).insert(base);
    }
}

/// The title frees or decommits `[at, at + len)`:
/// - `len == 0` (`MEM_RELEASE` of the allocation at `at`): removes `at` from
///   `TITLE` so any later OS/driver reuse of that address is never trimmed, and
///   every write-combined range journaled under that allocation.
/// - `len > 0` (`MEM_DECOMMIT` of a sub-range): keeps the reservation in
///   `TITLE` (`VirtualQuery` skips uncommitted pages via
///   `m.State == MEM_COMMIT`), cuts the freed bytes out of the write-combined
///   journal, and bumps `STATE_GEN` so any active trim re-queries before
///   unlocking.
pub(crate) fn title_freed(at: usize, len: usize) {
    if !on() {
        return;
    }
    let pruned = {
        let mut written = WRITTEN.lock().unwrap_or_else(|e| e.into_inner());
        prune_written(&mut written, at, len)
    };
    if len == 0 {
        TITLE.lock().unwrap_or_else(|e| e.into_inner()).remove(&at);
    }
    bump_gen();
    if pruned != 0 {
        tracing::debug!(at = format_args!("{at:#x}"), len, pruned, "write-combined ranges pruned from the trim journal");
    }
}

/// Removes the freed memory from the write-combined journal: `len == 0` is the
/// whole allocation whose base is `at` (every range journaled under it goes);
/// otherwise every journaled range is cut back by `[at, at + len)` so the
/// still-reserved part of the allocation stays excluded. Returns how many
/// journaled ranges were removed or cut, for the accounting test.
fn prune_written(written: &mut Vec<WrittenRange>, at: usize, len: usize) -> usize {
    if len == 0 {
        let before = written.len();
        written.retain(|w| w.base != at);
        return before - written.len();
    }
    let end = at.saturating_add(len);
    let mut pruned = 0usize;
    let mut kept = Vec::with_capacity(written.len());
    for w in written.drain(..) {
        if w.start < end && at < w.end {
            pruned += 1;
            if w.start < at {
                kept.push(WrittenRange { base: w.base, start: w.start, end: at });
            }
            if end < w.end {
                kept.push(WrittenRange { base: w.base, start: end, end: w.end });
            }
        } else {
            kept.push(w);
        }
    }
    *written = kept;
    pruned
}

/// The title reserved or committed `[at, at + len)` write-combined: journal it
/// so the trim leaves it resident. Only written while the switch is on, which
/// is what keeps the off path from accumulating ranges forever.
pub(crate) fn write_combined(at: usize, len: usize) {
    if !on() || len == 0 {
        return;
    }
    let base = allocation_base(at).unwrap_or(at);
    WRITTEN.lock().unwrap_or_else(|e| e.into_inner()).push(WrittenRange { base, start: at, end: at.saturating_add(len) });
    bump_gen();
}

pub(crate) fn opened_whole(at: usize) {
    if on() {
        let base = allocation_base(at).unwrap_or(at);
        OPENED.lock().unwrap_or_else(|e| e.into_inner()).0.insert(base);
        bump_gen();
    }
}

pub(crate) fn opened_part(at: usize, len: usize) {
    if on() && len > 0 {
        let range = (at, at.saturating_add(len));
        let mut opened = OPENED.lock().unwrap_or_else(|e| e.into_inner());
        if !opened.1.contains(&range) {
            opened.1.push(range);
        }
        drop(opened);
        bump_gen();
    }
}

/// Starts the background trimming thread once, if (and only if) the switch is
/// on. Off: no thread, no allocation, no work.
pub(crate) fn start() {
    start_with(below());
}

/// The decision `start` makes, split out so the default-off path is testable:
/// with a threshold of `0` nothing is started and this returns `false`.
fn start_with(below: u64) -> bool {
    if below == 0 {
        return false;
    }
    STARTED.call_once(|| {
        if let Err(e) = std::thread::Builder::new().name("victory-trim".into()).stack_size(64 << 10).spawn(run) {
            tracing::warn!("working-set trim thread not started: {e}");
        }
    });
    true
}

/// Whether a trim is due: available physical memory is below threshold, at
/// least `TRIM_EVERY_S` elapsed since the last trim, and the working set grew
/// by at least `GROWTH_MB` since the last trim settled.
fn due(available: u64, below: u64, since_last_s: Option<u64>, set_mb: u64, kept_mb: u64) -> bool {
    available < below && since_last_s.is_none_or(|s| s >= TRIM_EVERY_S) && set_mb >= kept_mb.saturating_add(GROWTH_MB)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Class {
    /// Title-owned private memory eligible for trimming (less subtracted parts).
    Title,
    /// Title allocation opened as a host D3D12 heap.
    InPlace,
    /// Title memory that is write-combined, guarded, or inaccessible.
    TitleKept,
    /// Non-title private memory (runtime heaps, stacks, driver allocations).
    Other,
    Mapped,
    Image,
}

const CLASSES: usize = 6;
const CLASS_NAMES: [&str; CLASSES] = ["title", "in_place", "title_kept", "other_private", "mapped", "image"];

fn classify(kind: u32, protect: u32, title: bool, opened_whole: bool) -> Class {
    match kind {
        MEM_IMAGE => Class::Image,
        MEM_MAPPED => Class::Mapped,
        // A section-backed heap (`From::Section`) is a file-mapping view, so it
        // is `MEM_MAPPED` above and never reaches this arm.
        MEM_PRIVATE if title && opened_whole => Class::InPlace,
        MEM_PRIVATE if title && (protect & (PAGE_WRITECOMBINE | PAGE_GUARD) != 0 || protect & 0xff <= PAGE_NOACCESS) => {
            Class::TitleKept
        }
        MEM_PRIVATE if title => Class::Title,
        _ => Class::Other,
    }
}

/// Subtracts `out` (sorted or unsorted `[a, b)` intervals) from `[start, end)`.
/// Returns `(remaining_pieces, total_bytes_removed)`.
fn subtract(start: usize, end: usize, out: &[(usize, usize)]) -> (Vec<(usize, usize)>, usize) {
    let mut cuts: Vec<(usize, usize)> =
        out.iter().map(|&(a, b)| (a.max(start), b.min(end))).filter(|&(a, b)| a < b).collect();
    cuts.sort_unstable();
    let (mut pieces, mut taken, mut at) = (Vec::new(), 0usize, start);
    for (a, b) in cuts {
        if a > at {
            pieces.push((at, a));
        }
        if b > at {
            taken += b - a.max(at);
            at = b;
        }
    }
    if at < end {
        pieces.push((at, end));
    }
    (pieces, taken)
}

/// Sorts and joins overlapping or touching `[a, b)` intervals.
fn join(ranges: &mut Vec<(usize, usize)>) {
    ranges.retain(|&(a, b)| a < b);
    ranges.sort_unstable();
    let mut joined: Vec<(usize, usize)> = Vec::with_capacity(ranges.len());
    for &(a, b) in ranges.iter() {
        match joined.last_mut() {
            Some(last) if a <= last.1 => last.1 = last.1.max(b),
            _ => joined.push((a, b)),
        }
    }
    *ranges = joined;
}

struct Snapshot {
    epoch: u64,
    title: BTreeSet<usize>,
    whole: BTreeSet<usize>,
    /// Opened part ranges and write-combined ranges, kept apart for the
    /// "left alone" accounting.
    opened: Vec<(usize, usize)>,
    written: Vec<(usize, usize)>,
    /// `opened` and `written`, joined, for the per-chunk exclusion checks.
    out: Vec<(usize, usize)>,
}

fn snapshot() -> Snapshot {
    let epoch = STATE_GEN.load(Ordering::Acquire);
    let title = TITLE.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let (whole, opened) = {
        let opened = OPENED.lock().unwrap_or_else(|e| e.into_inner());
        (opened.0.clone(), opened.1.clone())
    };
    let mut written: Vec<(usize, usize)> =
        WRITTEN.lock().unwrap_or_else(|e| e.into_inner()).iter().map(|w| (w.start, w.end)).collect();
    join(&mut written);
    let mut out: Vec<(usize, usize)> = opened.iter().chain(written.iter()).copied().collect();
    join(&mut out);
    Snapshot { epoch, title, whole, opened, written, out }
}

/// Refreshes `snap` if any exclusion state moved since it was taken.
fn refreshed(snap: Snapshot) -> Snapshot {
    if STATE_GEN.load(Ordering::Acquire) != snap.epoch { snapshot() } else { snap }
}

fn intersects_any(start: usize, end: usize, ranges: &[(usize, usize)]) -> bool {
    ranges.iter().any(|&(a, b)| a < end && b > start)
}

/// A trimmable run of title-private committed memory: `[start, end)` of the
/// allocation whose base is `allocation`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Candidate {
    start: usize,
    end: usize,
    allocation: usize,
}

impl Candidate {
    fn len(&self) -> usize {
        self.end - self.start
    }
}

/// Whether `snap`'s exclusions allow `[start, end)` of `allocation` to be
/// trimmed. Pure (used under the lock, and testable).
fn allowed(snap: &Snapshot, allocation: usize, start: usize, end: usize) -> bool {
    snap.title.contains(&allocation) && !snap.whole.contains(&allocation) && !intersects_any(start, end, &snap.out)
}

/// Walks committed address-space regions and returns trimmable title-private
/// runs, the snapshot used, and committed byte totals left untouched per
/// [`Class`]. `VirtualQuery` runs outside `OPEN_LOCK`.
fn scan() -> (Vec<Candidate>, Snapshot, [u64; CLASSES]) {
    let snap = snapshot();
    let (mut pieces, mut skipped) = (Vec::new(), [0u64; CLASSES]);
    let mut at = 0usize;
    loop {
        // SAFETY: plain data filled in by `VirtualQuery`.
        let mut m: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
        // SAFETY: valid output pointer of the given byte size.
        if unsafe { VirtualQuery(at as *const _, &mut m, std::mem::size_of_val(&m)) } == 0 {
            break;
        }
        let (base, len, allocation) = (m.BaseAddress as usize, m.RegionSize, m.AllocationBase as usize);
        let Some(end) = base.checked_add(len) else {
            break;
        };
        if m.State == MEM_COMMIT {
            let class = classify(m.Type, m.Protect, snap.title.contains(&allocation), snap.whole.contains(&allocation));
            if class == Class::Title {
                let (left, in_place) = subtract(base, end, &snap.opened);
                skipped[Class::InPlace as usize] += in_place as u64;
                for (a, b) in left {
                    let (kept, wc) = subtract(a, b, &snap.written);
                    skipped[Class::TitleKept as usize] += wc as u64;
                    pieces.extend(kept.into_iter().map(|(start, end)| Candidate { start, end, allocation }));
                }
            } else {
                skipped[class as usize] += len as u64;
            }
        }
        if end > at {
            at = end;
        } else {
            break;
        }
    }
    (pieces, snap, skipped)
}

/// Splits the runs into `PIECE`-sized chunks and those into batches of at most
/// [`BATCH`] chunks: the unit whose exclusions one brief lock hold covers.
/// Pure, so the chunking and the batch bound are testable.
fn plan(pieces: &[Candidate]) -> Vec<Vec<Candidate>> {
    let mut batches: Vec<Vec<Candidate>> = Vec::new();
    let mut batch: Vec<Candidate> = Vec::new();
    for piece in pieces {
        let mut from = piece.start;
        while from < piece.end {
            let n = PIECE.min(piece.end - from);
            batch.push(Candidate { start: from, end: from + n, allocation: piece.allocation });
            if batch.len() == BATCH {
                batches.push(std::mem::take(&mut batch));
            }
            from = from.saturating_add(n);
        }
    }
    if !batch.is_empty() {
        batches.push(batch);
    }
    batches
}

/// Re-queries a chunk outside the lock: `Some((start, bytes, allocation))`
/// clamped to the live region when it is still committed `MEM_PRIVATE` memory
/// whose protection is not guard, write-combined, or inaccessible.
fn live_verify(start: usize, bytes: usize) -> Option<(usize, usize, usize)> {
    // SAFETY: plain data filled in by `VirtualQuery`.
    let mut m: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: valid output pointer of the given byte size.
    if unsafe { VirtualQuery(start as *const _, &mut m, std::mem::size_of_val(&m)) } == 0 {
        return None;
    }
    let region_end = (m.BaseAddress as usize).checked_add(m.RegionSize)?;
    if m.State != MEM_COMMIT
        || m.Type != MEM_PRIVATE
        || m.Protect & (PAGE_WRITECOMBINE | PAGE_GUARD) != 0
        || m.Protect & 0xff <= PAGE_NOACCESS
        || region_end <= start
    {
        return None;
    }
    Some((start, bytes.min(region_end - start), m.AllocationBase as usize))
}

/// Removes `pieces` from the process working set in paced `PIECE` chunks.
///
/// `OPEN_LOCK.read()` is taken for one bounded batch of candidates at a time
/// (only set lookups and snapshots), then dropped; the syscalls run outside it.
/// Each chunk is re-queried and re-checked (see the module docs' TOCTOU note)
/// right before its `VirtualUnlock`, and the pacing sleep is outside every lock.
fn trim(pieces: &[Candidate], mut snap: Snapshot) -> u64 {
    let (mut calls, mut since_bytes, mut since_calls) = (0u64, 0usize, 0u64);
    for batch in plan(pieces) {
        // 1. One brief read-lock hold for the whole batch: refresh what moved
        //    and keep only the candidates the exclusions still allow. Nothing
        //    here is a syscall.
        let candidates: Vec<Candidate> = {
            let _read = OPEN_LOCK.read().unwrap_or_else(|e| e.into_inner());
            snap = refreshed(snap);
            batch.into_iter().filter(|c| allowed(&snap, c.allocation, c.start, c.end)).collect()
        };
        // 2. The syscalls, with the lock dropped.
        for candidate in candidates {
            // The batch filter is some chunks old already: a fresh query
            // catches regions that were decommitted or had their protection
            // changed, and a region that shrank clamps the chunk.
            let Some((start, bytes, allocation)) = live_verify(candidate.start, candidate.len()) else {
                continue;
            };
            // 3. TOCTOU re-check under a second, short hold: the state may have
            //    moved since the batch snapshot; skip the chunk if it is now
            //    in place, write-combined, freed, or otherwise excluded.
            let still_allowed = {
                let _read = OPEN_LOCK.read().unwrap_or_else(|e| e.into_inner());
                snap = refreshed(snap);
                allowed(&snap, allocation, start, start + bytes)
            };
            if !still_allowed {
                continue;
            }
            // SAFETY: just verified (outside the lock, then re-checked against
            // the current exclusion state) to be committed title-private
            // memory that is not in place, write-combined, guarded, or
            // inaccessible. `VirtualUnlock` lets Windows drop the pages from
            // the working set; their contents are kept.
            unsafe { VirtualUnlock(start as *const _, bytes) };
            calls += 1;
            since_calls += 1;
            since_bytes += bytes;
            if since_bytes >= PAUSE_BYTES || since_calls >= PAUSE_CALLS {
                std::thread::sleep(PAUSE);
                (since_bytes, since_calls) = (0, 0);
            }
        }
    }
    calls
}

fn run() {
    let below = below();
    let mut last: Option<Instant> = None;
    let (mut kept_mb, mut trims) = (0u64, 0u64);
    loop {
        std::thread::sleep(LOOK_EVERY);
        let Some(status) = crate::residency::memory_status() else {
            continue;
        };
        let set_mb = crate::inplace::working_set_mb();
        if !due(status.ullAvailPhys, below, last.map(|t| t.elapsed().as_secs()), set_mb, kept_mb) {
            continue;
        }
        let since_last_s = last.map(|t| t.elapsed().as_secs());
        let started = Instant::now();
        let (pieces, snap, skipped) = scan();
        let asked: usize = pieces.iter().map(Candidate::len).sum();
        let calls = trim(&pieces, snap);
        let ms = started.elapsed().as_millis() as u64;
        let trimmed_mb = set_mb.saturating_sub(crate::inplace::working_set_mb());
        last = Some(Instant::now());
        trims += 1;
        std::thread::sleep(SETTLE);
        kept_mb = crate::inplace::working_set_mb();
        let after = crate::residency::physical_free();
        let left_alone =
            CLASS_NAMES.iter().zip(skipped).skip(1).map(|(name, bytes)| format!("{name} {} MB", bytes >> 20)).collect::<Vec<_>>().join(", ");
        tracing::info!(
            trims,
            since_last_s = since_last_s.unwrap_or(0),
            ms,
            calls,
            title_committed_mb = asked >> 20,
            trimmed_mb,
            working_set_before_mb = set_mb,
            working_set_5s_after_mb = kept_mb,
            free_before_mb = status.ullAvailPhys >> 20,
            free_5s_after_mb = after >> 20,
            below_mb = below >> 20,
            "working set trimmed: host physical memory low (VICTORY_TRIM_BELOW_MB, experimental); left alone, committed: {left_alone}"
        );
    }
}

#[cfg(test)]
fn thread_started() -> bool {
    STARTED.is_completed()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_is_off_and_starts_nothing() {
        // Unset, and every way of writing "off", is off: no RAM-size default.
        assert_eq!(below_from(None), 0);
        assert_eq!(below_from(Some("0")), 0);
        assert_eq!(below_from(Some("lots")), 0);
        assert!(!start_with(below_from(None)));
        assert!(!thread_started(), "the off path must not start the trim thread");
    }

    #[test]
    fn threshold_is_an_explicit_opt_in_in_mib() {
        assert_eq!(below_from(Some(" 2048 ")), 2048 << 20);
        assert_eq!(below_from(Some("1536")), 1536 << 20);
        assert_eq!(below_from(Some("18446744073709551615")), u64::MAX);
        assert_eq!(below_from(Some("-1")), 0);
    }

    #[test]
    fn trim_waits_for_shortage_interval_and_growth() {
        let below = 1536 << 20;
        assert!(due(350 << 20, below, None, 18_000, 0));
        assert!(!due(2048 << 20, below, None, 18_000, 0));
        assert!(!due(350 << 20, 0, None, 18_000, 0));
        assert!(!due(350 << 20, below, Some(29), 18_000, 0));
        assert!(due(350 << 20, below, Some(30), 18_000, 0));
        assert!(!due(350 << 20, below, Some(60), 18_000, 16_000));
        assert!(due(350 << 20, below, Some(60), 18_048, 16_000));
        assert!(!due(350 << 20, below, Some(60), 100, u64::MAX - 10));
    }

    #[test]
    fn only_title_plain_private_memory_is_trimmed() {
        use windows_sys::Win32::System::Memory::{PAGE_EXECUTE_READ, PAGE_READWRITE};
        assert_eq!(classify(MEM_PRIVATE, PAGE_READWRITE, true, false), Class::Title);
        assert_eq!(classify(MEM_PRIVATE, PAGE_READWRITE, true, true), Class::InPlace);
        assert_eq!(classify(MEM_PRIVATE, PAGE_READWRITE, false, false), Class::Other);
        assert_eq!(classify(MEM_MAPPED, PAGE_READWRITE, true, false), Class::Mapped);
        assert_eq!(classify(MEM_IMAGE, PAGE_EXECUTE_READ, true, false), Class::Image);
        assert_eq!(classify(MEM_PRIVATE, PAGE_READWRITE | PAGE_WRITECOMBINE, true, false), Class::TitleKept);
        assert_eq!(classify(MEM_PRIVATE, PAGE_READWRITE | PAGE_GUARD, true, false), Class::TitleKept);
        assert_eq!(classify(MEM_PRIVATE, PAGE_NOACCESS, true, false), Class::TitleKept);
    }

    #[test]
    fn opened_and_wc_parts_are_cut_out_of_region() {
        assert_eq!(subtract(0, 100, &[]), (vec![(0, 100)], 0));
        assert_eq!(subtract(0, 100, &[(40, 60)]), (vec![(0, 40), (60, 100)], 20));
        assert_eq!(subtract(0, 100, &[(50, 70), (90, 90), (60, 80)]), (vec![(0, 50), (80, 100)], 30));
        assert_eq!(subtract(10, 20, &[(0, 10), (20, 30)]), (vec![(10, 20)], 0));
        assert_eq!(subtract(10, 20, &[(0, 30)]), (vec![], 10));
        assert!(intersects_any(20, 40, &[(0, 10), (35, 50)]));
        assert!(!intersects_any(20, 40, &[(0, 20), (40, 60)]));
        let mut ranges = vec![(0, 10), (5, 30), (40, 50), (49, 60), (70, 70)];
        join(&mut ranges);
        assert_eq!(ranges, vec![(0, 30), (40, 60)]);
    }

    #[test]
    fn freed_memory_is_pruned_from_the_write_combined_journal() {
        let mut written = vec![
            WrittenRange { base: 0x1000, start: 0x1000, end: 0x2000 },
            WrittenRange { base: 0x1000, start: 0x1800, end: 0x3000 },
            WrittenRange { base: 0x9000, start: 0x9000, end: 0xA000 },
        ];
        // Decommitting the middle of the first allocation cuts both entries and
        // leaves the still-reserved outer parts journaled.
        assert_eq!(prune_written(&mut written, 0x1C00, 0x200), 2);
        assert_eq!(
            written,
            vec![
                WrittenRange { base: 0x1000, start: 0x1000, end: 0x1C00 },
                WrittenRange { base: 0x1000, start: 0x1E00, end: 0x2000 },
                WrittenRange { base: 0x1000, start: 0x1800, end: 0x1C00 },
                WrittenRange { base: 0x1000, start: 0x1E00, end: 0x3000 },
                WrittenRange { base: 0x9000, start: 0x9000, end: 0xA000 },
            ]
        );
        // A decommit that touches nothing removes nothing.
        assert_eq!(prune_written(&mut written, 0x5000, 0x100), 0);
        assert_eq!(written.len(), 5);
        // Releasing a whole allocation (len 0, `at` is its base) drops every
        // range journaled under it and only those.
        assert_eq!(prune_written(&mut written, 0x1000, 0), 4);
        assert_eq!(written, vec![WrittenRange { base: 0x9000, start: 0x9000, end: 0xA000 }]);
        assert_eq!(prune_written(&mut written, 0x1000, 0), 0);
    }

    #[test]
    fn candidates_are_16_mib_chunks_in_bounded_batches() {
        let piece = |start: usize, end: usize| Candidate { start, end, allocation: start };
        let pieces = [piece(0, 40 << 20), piece(100 << 20, 100 << 20), piece(200 << 20, 201 << 20)];
        let batches = plan(&pieces);
        let chunks: Vec<Candidate> = batches.iter().flatten().copied().collect();
        // Every byte of every run is covered exactly once, in order.
        assert_eq!(chunks.iter().map(|c| (c.start, c.end)).collect::<Vec<_>>(), vec![
            (0, 16 << 20),
            (16 << 20, 32 << 20),
            (32 << 20, 40 << 20),
            (200 << 20, 201 << 20),
        ]);
        // No batch is longer than the bound (and the empty run pushes nothing).
        assert!(batches.iter().all(|b| !b.is_empty() && b.len() <= BATCH));
        // A run long enough to cross the bound is split into several batches.
        let big = [piece(0, (BATCH + 1) * PIECE)];
        assert_eq!(plan(&big).len(), 2);
    }

    #[test]
    fn title_allocation_and_exclusions_gate_a_candidate() {
        let snap = Snapshot {
            epoch: 0,
            title: [0x1000usize, 0x2000, 0x3000].into_iter().collect(),
            whole: [0x2000usize].into_iter().collect(),
            opened: vec![(0x3000, 0x4000)],
            written: vec![(0x3000, 0x4000)],
            out: vec![(0x3000, 0x4000)],
        };
        assert!(allowed(&snap, 0x1000, 0x1000, 0x2000));
        assert!(!allowed(&snap, 0x2000, 0x2000, 0x3000), "opened whole is in place");
        assert!(!allowed(&snap, 0x3000, 0x3000, 0x4000), "write-combined is excluded");
        assert!(!allowed(&snap, 0x4000, 0x4000, 0x5000), "not a title allocation");
    }
}
