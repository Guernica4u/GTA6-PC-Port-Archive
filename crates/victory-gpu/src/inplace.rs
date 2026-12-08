//! Title memory as the card's own memory: a host heap opened on memory
//! the title already has, and a buffer placed in it, so that shaders read
//! and write the title's bytes themselves and no host copy stands between
//! (the console's one memory). This file holds the two openings Direct3D
//! has, a probe that says what this PC's driver makes of them
//! (`VICTORY_INPLACE_PROBE`), and a census of which title memory could be
//! opened.
//!
//! What the Direct3D runtime and the kernel answer, measured on this PC
//! with the software adapter (the rules are theirs, not the adapter's;
//! what the card's driver adds is what the probe is for):
//!
//! - `OpenExistingHeapFromAddress` takes the base address of a whole
//!   `VirtualAlloc` allocation and nothing inside it; every page must be
//!   committed and have one protection. Opening locks every page into the
//!   PC's memory at once (256 MiB never touched: 70 ms and 256 MB of
//!   working set).
//! - `OpenExistingHeapFromAddress1` (`ID3D12Device13`) takes any committed
//!   part of an allocation, with the same rule for its pages; parts may
//!   overlap, and the whole may be opened beside them. It also takes a
//!   committed view of a section.
//! - `OpenExistingHeapFromFileMapping` takes a section made with
//!   `SEC_COMMIT` and refuses one made with `SEC_RESERVE` (how `xmem`
//!   makes the title's page pool today). The heap is the section, not a
//!   view of it: views may be unmapped, mapped elsewhere or made
//!   read-only, and the section's handle closed, with the heap alive.
//!   Opening it locks nothing (256 MiB: 0.2 ms, no working set).
//! - The heap is a custom heap in the PC's memory (write-back pages, pool
//!   L0), shared and cross-adapter shared, 64 KiB aligned. A buffer in it
//!   must have `ALLOW_CROSS_ADAPTER`; unordered access beside it is taken.
//!   A texture must be row-major with one level. Tile mappings into such
//!   a heap are refused and REMOVE THE DEVICE: never call them.
//! - While a heap opened from an address stands, the title cannot
//!   decommit, release or protect the pages in it (`VirtualFree` and
//!   `VirtualProtect` fail with error 87), nor unmap a view in it. Pages
//!   outside the opened part are free to change.

use std::collections::BTreeMap;
use std::ffi::c_void;
use std::sync::atomic::Ordering;
use std::sync::atomic::{
    AtomicBool, AtomicU64, AtomicUsize,
    Ordering::{Acquire, Relaxed, Release},
};

use windows::Win32::Foundation::HANDLE;
use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D::ID3DBlob;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC;
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
use windows::core::{Interface, s};
use windows_sys::Win32::System::Memory as mem;

/// The unit heaps and placed buffers are cut on, and the console's page.
const K64: usize = 64 << 10;
/// The host's write watching (not in windows-sys' memory module).
const MEM_WRITE_WATCH: u32 = 0x20_0000;

/// `VICTORY_INPLACE_PROBE`: 0 (unset) nothing; 1 the probe on memory of
/// its own at the first sweep, and the census 30 and 150 seconds later;
/// 2 also opens one part of the title's own memory for a moment at the
/// first census.
pub(crate) fn probe_level() -> u8 {
    static LEVEL: std::sync::OnceLock<u8> = std::sync::OnceLock::new();
    *LEVEL.get_or_init(|| std::env::var("VICTORY_INPLACE_PROBE").ok().and_then(|v| v.trim().parse().ok()).unwrap_or(0))
}

/// `VICTORY_INPLACE`: 0 (unset) off. 1: a window of title memory outside
/// buffers that lies in private memory committed whole is not copied: a
/// part of the title's allocation is opened as a host heap and the window
/// is a buffer placed over it ([`place_for`]). 2: title buffers too,
/// except the big ones in the card's memory and those the title copies
/// into ([`copied_into`]).
///
/// What stage 1 covers is private memory (`XMemVirtualAlloc`'s). View
/// memory (the page pool) is turned down here: its section is made
/// reserved, which the host refuses, and what a view shows changes when
/// the title maps pages.
///
/// What shaders write in memory in place is declared as for a copy
/// ([`tells`], on with either level): with submissions sent ahead
/// (`VICTORY_LATE_WAIT`, the relay) the flights then hold off whatever
/// reads that title memory on the CPU until they have run, as they do for
/// copies, and once they have run the pages are noted written
/// (`crate::shadow::in_place_written`), so that other copies of the same
/// bytes (overlapping windows, a texture in them) take them again: the
/// card's writes are not seen by write watching. Nothing is snapshotted,
/// compared or copied back. `VICTORY_INPLACE_TELL=0` tells nothing, as
/// before (then do not combine 2 with late wait: the flights' rules know
/// shader writes only by the ranges declared).
///
/// What the card reads in place is what the title's CPU has there when the
/// card runs, not when the list was submitted: as on the console, and as
/// late wait assumes already. The title's own fences, set only once the
/// card has run the work, keep its ring of per-frame data apart.
///
/// shortcut: while a window is in place the title cannot decommit, free
/// or protect its pages (the call fails with error 87; the probe shows
/// it). The title's heaps are allocated once and kept, and nothing of the
/// kind was seen; [`title_memory_freeing`] is there for the runtime to
/// call before such a call once it takes them over.
pub(crate) fn level() -> u8 {
    static LEVEL: std::sync::OnceLock<u8> = std::sync::OnceLock::new();
    *LEVEL.get_or_init(|| std::env::var("VICTORY_INPLACE").ok().and_then(|v| v.trim().parse().ok()).unwrap_or(0))
}

/// Whether shader writes into title memory in place are declared (see
/// [`level`]; `VICTORY_INPLACE_TELL=0`: not).
pub(crate) fn tells() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_INPLACE_TELL").is_none_or(|v| v != "0"))
}

/// The title releases or decommits title memory from `at` to what `end`
/// says (asked only if something is in place): what is in place there is
/// let go first, with [`level`] on. (A heap a list still holds keeps its
/// pages until the list is done: the title's call fails meanwhile, error
/// 87.)
pub(crate) fn title_memory_released(at: usize, end: impl FnOnce() -> usize) {
    if level() == 0 || STATS[0].load(Ordering::Relaxed) + STATS[2].load(Ordering::Relaxed) == 0 {
        return;
    }
    let end = end();
    if end <= at {
        return;
    }
    let gone = crate::shadow::in_place_let_go(at as u64, (end - at) as u64);
    STATS[7].fetch_add(gone, Ordering::Relaxed);
}

/// The most title memory in place at once, in bytes
/// (`VICTORY_INPLACE_MB`, 4096): opening locks the pages into the PC's
/// memory, also those the title never touched.
fn most() -> u64 {
    static MOST: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    *MOST.get_or_init(|| std::env::var("VICTORY_INPLACE_MB").ok().and_then(|v| v.trim().parse::<u64>().ok()).unwrap_or(4096) << 20)
}

/// In place now: windows and their bytes, title buffers and their bytes;
/// then, since the start: asks turned down because the memory is a view
/// or not private memory committed whole, because the host refused,
/// because of [`most`]; what was let go because its memory changed; title
/// buffers turned down because the title copies into them ([`copied_into`]),
/// and those let go for it.
static STATS: [AtomicU64; 10] = [const { AtomicU64::new(0) }; 10];

/// Whether a title buffer the title copies into stays a copy with level 2
/// (`VICTORY_INPLACE_COPIED`, on; `0`: it is placed as any other, as
/// before).
///
/// The title copies a block of constants into a small buffer and draws with
/// it, some 25 times a frame. Such a copy is done on the card at its place
/// in the list (`crate::host::HostList::place_copy`), into the destination's
/// host copy: in the order of the draws around it. A destination in place
/// has no host copy, so its copies were left to the CPU, which does them in
/// title memory when the list is submitted: before any draw of the
/// submission has run, and while the submissions in the air still read that
/// memory, which with the buffer in place is what the card reads. A draw of
/// the submission before then ran with the next block of constants: the sky
/// black for a frame, every few seconds, with level 2 and lists translated
/// by threads of ours (`crate::list::thin`: the next submission is ready
/// when the one before is sent, so its copies follow at once; without them
/// the title takes milliseconds to record it and the card has drawn).
/// play-20261205-124748 (level 1): 25.7 copies a frame at their place, none
/// on the CPU; play-20261205-132804 (level 2): 0.1 at their place, 23.1 on
/// the CPU.
///
/// So a buffer the title copies into is no buffer for level 2: it is a copy,
/// as with level 1, and its copies are done at their place again. Buffers
/// the title fills once by a copy are among them: of some 3,300 title
/// buffers level 2 had in place, 2,300 to 2,650 stay in place, and the copies
/// of the rest take 0.09 ms a frame. play-20261205-144544 (level 2, this
/// on): 26 copies a frame at their place, none on the CPU, the sky whole;
/// the frame time is that of play-20261205-144751 (`0`) at the same load.
fn copied_stay_copies() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_INPLACE_COPIED").is_none_or(|v| v != "0"))
}

/// The title buffers (by their first byte) the title was seen to copy into
/// ([`copied_into`]): [`place_for`] turns them down.
static COPIED_INTO: std::sync::RwLock<std::collections::BTreeSet<u64>> = std::sync::RwLock::new(std::collections::BTreeSet::new());
/// Whether [`COPIED_INTO`] holds any (looked at before its lock).
static ANY_COPIED_INTO: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Whether the title buffer that begins at `start` is one the title copies
/// into ([`copied_into`]).
fn is_copied_into(start: u64) -> bool {
    ANY_COPIED_INTO.load(Ordering::Acquire) && COPIED_INTO.read().unwrap_or_else(|e| e.into_inner()).contains(&start)
}

/// The title records a copy into `[dst, dst + len)`. With level 2 the title
/// buffer those bytes lie in is not to be in place ([`copied_stay_copies`]):
/// it is remembered, so that [`place_for`] turns it down from now on, and
/// let go if it is in place already (the next ask makes its copy). Not
/// memory renderer port 1 has in place (`crate::port`): that is not placed
/// here. True if it is such a buffer: a caller that found it in place asks
/// for it anew.
pub(crate) fn copied_into(dst: u64, len: u64) -> bool {
    if level() < 2 || !copied_stay_copies() {
        return false;
    }
    let Some((start, bytes, placed)) = crate::shadow::buffer_at(dst, len) else {
        return false;
    };
    if crate::port::holds(start, bytes) {
        return false;
    }
    if !is_copied_into(start) {
        let new = COPIED_INTO.write().unwrap_or_else(|e| e.into_inner()).insert(start);
        ANY_COPIED_INTO.store(true, Ordering::Release);
        if new {
            static SAID: AtomicU64 = AtomicU64::new(0);
            let n = SAID.fetch_add(1, Ordering::Relaxed) + 1;
            if n <= 8 || n.is_power_of_two() {
                tracing::info!(
                    start = format_args!("{start:#x}"),
                    bytes,
                    placed,
                    n,
                    "title memory in place: a title buffer the title copies into stays a copy (VICTORY_INPLACE_COPIED)"
                );
            }
        }
    }
    if placed {
        let gone = crate::shadow::in_place_let_go(start, bytes);
        STATS[9].fetch_add(gone, Ordering::Relaxed);
    }
    true
}

/// A buffer placed over title memory, and its heap.
pub(crate) struct Placed {
    pub(crate) buffer: ID3D12Resource,
    pub(crate) heap: ID3D12Heap,
    /// The host GPU address of the title memory's first byte.
    pub(crate) gpu: u64,
    /// Bytes from the buffer's first byte to the title memory's first.
    pub(crate) bias: u64,
}

/// Opens the 64 KiB pages that hold title memory `[start, start + len)`
/// as a heap of their own and places one buffer over all of them. `Err`
/// with nothing if the memory is not private memory committed whole
/// (nothing was asked of the host), with the host's error if it refused.
pub(crate) fn place_part(device: &ID3D12Device, start: u64, len: u64) -> Result<Placed, Option<windows::core::Error>> {
    let at = start & !(K64 as u64 - 1);
    let bytes = (start + len.max(1)).next_multiple_of(K64 as u64) - at;
    if !private_whole(at as usize, bytes as usize) {
        return Err(None);
    }
    let heap = open(device, From::Part(at as usize, bytes as usize)).map_err(Some)?;
    let buffer = place(device, &heap, 0, bytes).map_err(Some)?;
    // SAFETY: a live buffer.
    let gpu = unsafe { buffer.GetGPUVirtualAddress() } + (start - at);
    Ok(Placed { buffer, heap, gpu, bias: start - at })
}

/// Title memory `[start, start + len)` in place, for a window outside
/// buffers or a title buffer, if [`level`] asks for it and the memory can
/// be opened; `None` leaves the caller to make a copy, as before.
pub(crate) fn place_for(start: u64, len: u64, window: bool) -> Option<Placed> {
    if level() < if window { 1 } else { 2 } {
        return None;
    }
    // A title buffer the title copies into: a copy, as with level 1.
    if !window && is_copied_into(start) {
        STATS[8].fetch_add(1, Ordering::Relaxed);
        return None;
    }
    // View memory: known from the runtime without asking Windows.
    if cover(start as usize, len as usize) != Cover::None {
        STATS[4].fetch_add(1, Ordering::Relaxed);
        return None;
    }
    if STATS[1].load(Ordering::Relaxed) + STATS[3].load(Ordering::Relaxed) + len > most() {
        STATS[6].fetch_add(1, Ordering::Relaxed);
        return None;
    }
    let host = crate::host::host()?;
    match place_part(&host.device, start, len) {
        Ok(placed) => {
            let at = if window { 0 } else { 2 };
            STATS[at].fetch_add(1, Ordering::Relaxed);
            STATS[at + 1].fetch_add(len, Ordering::Relaxed);
            Some(placed)
        }
        Err(None) => {
            STATS[4].fetch_add(1, Ordering::Relaxed);
            None
        }
        Err(Some(e)) => {
            if STATS[5].fetch_add(1, Ordering::Relaxed) < 8 {
                tracing::warn!(start = format_args!("{start:#x}"), len, error = %e, "title memory not opened in place: a copy instead");
            }
            None
        }
    }
}

/// Something placed elsewhere (`crate::port`) in the same form: counted as
/// [`place_for`] counts, so that [`gone`] takes it off again.
pub(crate) fn counted(window: bool, bytes: u64) {
    let at = if window { 0 } else { 2 };
    STATS[at].fetch_add(1, Ordering::Relaxed);
    STATS[at + 1].fetch_add(bytes, Ordering::Relaxed);
}

/// What [`place_for`] gave is gone.
pub(crate) fn gone(window: bool, bytes: u64) {
    let at = if window { 0 } else { 2 };
    STATS[at].fetch_sub(1, Ordering::Relaxed);
    STATS[at + 1].fetch_sub(bytes, Ordering::Relaxed);
}

/// Title memory `[at, at + len)` is about to show something else, or the
/// title is about to decommit, free or protect it: what is in place there
/// is let go (the tables forget it; its heap goes when the last list and
/// slot that hold it do). Called for memory the runtime maps anew; for
/// the runtime to call before the title's own `VirtualFree` once it takes
/// that call over.
pub fn title_memory_freeing(at: usize, len: usize) {
    // Renderer port 1's regions there: no longer what the title shows.
    crate::port::forget(at, len);
    if STATS[0].load(Ordering::Relaxed) + STATS[2].load(Ordering::Relaxed) == 0 {
        return;
    }
    let gone = crate::shadow::in_place_let_go(at as u64, len as u64);
    STATS[7].fetch_add(gone, Ordering::Relaxed);
}

/// The line of what is in place, every ten seconds while [`level`] is on.
fn say() {
    static LAST: AtomicU64 = AtomicU64::new(0);
    let now = crate::host::now_ms();
    let last = LAST.load(Ordering::Relaxed);
    if now < last + 10_000 || LAST.compare_exchange(last, now, Ordering::Relaxed, Ordering::Relaxed).is_err() {
        return;
    }
    let s: Vec<u64> = STATS.iter().map(|s| s.load(Ordering::Relaxed)).collect();
    tracing::info!(
        "title memory in place: {} windows {} MB, {} title buffers {} MB (no copy, no refresh, no copy-back); turned down: {} view memory or not private memory committed whole, \
         {} refused by the host, {} over VICTORY_INPLACE_MB; {} let go because their memory changed; title buffers the title copies into \
         (VICTORY_INPLACE_COPIED={}): {} asks turned down, {} let go",
        s[0],
        s[1] >> 20,
        s[2],
        s[3] >> 20,
        s[4],
        s[5],
        s[6],
        s[7],
        if copied_stay_copies() { "on: copies" } else { "0: in place" },
        s[8],
        s[9]
    );
}

/// What a heap is opened on.
pub(crate) enum From {
    /// A whole `VirtualAlloc` allocation, by its base address.
    Region(usize),
    /// A committed part of one: address and bytes.
    Part(usize, usize),
    /// A section made with `SEC_COMMIT`, by its handle.
    Section(usize),
}

/// Opens a heap on memory the process has.
pub(crate) fn open(device: &ID3D12Device, from: From) -> windows::core::Result<ID3D12Heap> {
    // SAFETY: the calls take an address or a handle and check both
    // themselves; a refusal is an error code.
    unsafe {
        match from {
            From::Region(at) => device.cast::<ID3D12Device3>()?.OpenExistingHeapFromAddress(at as *const c_void),
            From::Part(at, bytes) => device.cast::<ID3D12Device13>()?.OpenExistingHeapFromAddress1(at as *const c_void, bytes),
            From::Section(handle) => device.cast::<ID3D12Device3>()?.OpenExistingHeapFromFileMapping(HANDLE(handle as *mut c_void)),
        }
    }
}

fn buffer_desc(size: u64, flags: D3D12_RESOURCE_FLAGS) -> D3D12_RESOURCE_DESC {
    D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Width: size.max(1),
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        Flags: flags,
        ..Default::default()
    }
}

/// A buffer of `size` bytes at `offset` (a multiple of 64 KiB) of an
/// opened heap, which shaders may read and write, in the common state.
pub(crate) fn place(device: &ID3D12Device, heap: &ID3D12Heap, offset: u64, size: u64) -> windows::core::Result<ID3D12Resource> {
    let mut placed: Option<ID3D12Resource> = None;
    // The heap is cross-adapter shared, so the buffer must say so too.
    let flags = D3D12_RESOURCE_FLAG_ALLOW_CROSS_ADAPTER | D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS;
    // SAFETY: plain creation in a live heap.
    unsafe { device.CreatePlacedResource(heap, offset, &buffer_desc(size, flags), D3D12_RESOURCE_STATE_COMMON, None, &mut placed)? };
    placed.ok_or_else(windows::core::Error::empty)
}

// The title's views of its physical pages, as the runtime maps them: the
// census needs them to say which view memory is one run of a section (one
// placed buffer could show it) and which is scattered pages.
//
// The census is read on hot paths (the refreshes ask of the pages of what
// they copy, `crate::watch::guard_soft_aliases`; textures ask how much of
// them is shown, `crate::texture::mapped_bytes`) and written by every view
// the runtime maps (`xmem`; ~100,000 askings a frame). Two things keep the
// askings off the map lock:
//
// - [`SHOWN`], a seqlock-published copy of the census's coalesced spans:
//   a range the views show whole is answered with no lock and no map walk
//   ([`shown_bytes`], [`shown_runs`], [`cover`]).
// - [`SectionIndex`], one entry per view instead of one set per 64 KiB
//   block of it: whether a view being mapped shares a block with another
//   view of its section (the write guards are told of it only then,
//   `crate::watch::views_mapped`), and whether a section's views at all
//   overlap ([`shown_elsewhere_into`]'s per-page asks are needed only of
//   those sections).
//
// `VICTORY_TITLEVIEWS_SEQLOCK=0`: the lock-free askings off, as before.
// `VICTORY_TITLEVIEWS_INDEX=0`: the view-level index off (every mapped
// view tells the guards, and every page of every view is asked of), as
// before.

/// The largest number of coalesced spans [`SHOWN`] publishes; past it the
/// askings take the census lock ([`ShownCache::try_contains`]). Larger in
/// tests, whose shared census collects the views of every test of the
/// process.
const SHOWN_INLINE: usize = if cfg!(test) { 8192 } else { 64 };

/// `VICTORY_TITLEVIEWS_SEQLOCK=0`: the lock-free askings of the census off
/// (every look takes the census lock, as before; A/B-able by that name).
fn seqlock_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_TITLEVIEWS_SEQLOCK").is_none_or(|v| v != "0"))
}

/// `VICTORY_TITLEVIEWS_INDEX=0`: the view-level alias index off (every
/// mapped view tells the guards of it, and every page of every view is
/// asked of, as before; A/B-able by that name).
fn view_index_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_TITLEVIEWS_INDEX").is_none_or(|v| v != "0"))
}

/// Whether any view is mapped now ([`Views::views`] non-empty): the
/// askings' way out with no lock.
static HAS_VIEWS: AtomicBool = AtomicBool::new(false);

/// Seqlock-published coalesced `[start, end)` spans of the census: where its
/// views show all the bytes ([`shown_bytes`], [`shown_runs`], [`cover`]).
///
/// A reader checks the even sequence number, binary-searches copies and
/// checks it again, with no lock and no read-modify-write; a writer publishes
/// under the census lock ([`ShownCache::publish`]). A reader falls back to
/// the census lock while a writer updates, if the spans do not fit
/// ([`SHOWN_INLINE`]) and if views overlap each other in memory.
struct ShownCache {
    seq: AtomicUsize,
    count: AtomicUsize,
    /// The census's views overlap each other in memory (the title's own
    /// mapping never does): a span then counts bytes more than once, so the
    /// byte-counting askings cannot use it.
    overlapped: AtomicBool,
    slots: [(AtomicUsize, AtomicUsize); SHOWN_INLINE],
}

impl ShownCache {
    const fn new() -> Self {
        Self {
            seq: AtomicUsize::new(0),
            count: AtomicUsize::new(0),
            overlapped: AtomicBool::new(false),
            slots: [const { (AtomicUsize::new(0), AtomicUsize::new(0)) }; SHOWN_INLINE],
        }
    }

    /// Publishes `spans` into the lock-free snapshot (caller holds the
    /// census write lock).
    fn publish(&self, spans: &BTreeMap<usize, usize>, overlapped: bool) {
        let n = spans.len();
        // Past the inline slots and already so: nothing more to tell readers.
        if n > SHOWN_INLINE && self.count.load(Relaxed) == usize::MAX {
            return;
        }
        let s = self.seq.load(Relaxed);
        self.seq.store(s.wrapping_add(1), Relaxed);
        std::sync::atomic::fence(Release);
        if n <= SHOWN_INLINE {
            for (i, (&start, &end)) in spans.iter().enumerate() {
                self.slots[i].0.store(start, Relaxed);
                self.slots[i].1.store(end, Relaxed);
            }
            self.count.store(n, Relaxed);
        } else {
            self.count.store(usize::MAX, Relaxed);
        }
        self.overlapped.store(overlapped, Relaxed);
        self.seq.store(s.wrapping_add(2), Release);
    }

    /// Whether the census shows all of `[at, end)`, with no lock; `None`
    /// while it cannot be said (a writer updating, or spans that do not fit).
    #[inline]
    fn try_contains(&self, at: usize, end: usize) -> Option<bool> {
        let s1 = self.seq.load(Acquire);
        let count = self.count.load(Relaxed);
        if s1 & 1 != 0 || count > SHOWN_INLINE || self.overlapped.load(Relaxed) {
            return None;
        }
        let (mut lo, mut hi) = (0usize, count);
        while lo < hi {
            let mid = lo + ((hi - lo) >> 1);
            if self.slots[mid].0.load(Relaxed) <= at { lo = mid + 1 } else { hi = mid }
        }
        let found = lo > 0 && {
            let (b, e) = (self.slots[lo - 1].0.load(Relaxed), self.slots[lo - 1].1.load(Relaxed));
            b <= at && end <= e
        };
        std::sync::atomic::fence(Acquire);
        (self.seq.load(Relaxed) == s1).then_some(found)
    }
}

/// The lock-free snapshot of [`Views`]' coalesced spans.
static SHOWN: ShownCache = ShownCache::new();

/// One section's views in the view-level alias index: one entry per view
/// instead of one set per 64 KiB block of it, so mapping a view costs a few
/// `BTreeMap` operations and no heap block per page, and whether a view
/// shares a block with another is answered without walking its pages.
///
/// Views are bucketed by phase (their section offset modulo [`K64`]: views
/// of other phases never show the same block) and, within a phase, by the
/// power of two of their block count, so the views that may overlap a range
/// are found without walking every block of it.
#[derive(Default)]
struct SectionIndex {
    /// By phase: the views with that phase.
    phases: BTreeMap<u64, PhaseIndex>,
    /// Views of the section in the index.
    count: usize,
    /// True once two of its views were seen to share a block (alias): the
    /// per-page asks of the section's views are needed then. May stay set
    /// after the sharing views are gone (an asking then finds nothing).
    aliased: bool,
}

impl SectionIndex {
    fn is_empty(&self) -> bool {
        self.count == 0
    }

    /// Adds the view `[base, base + len)` of `offset` in the section;
    /// whether it shares a block with a view already indexed.
    fn insert(&mut self, offset: u64, len: usize, base: usize) -> bool {
        if len == 0 {
            return false;
        }
        let blocks = len.div_ceil(K64);
        let shared = self.phases.entry(offset % K64 as u64).or_default().insert(offset / K64 as u64, base, blocks);
        self.count += 1;
        self.aliased |= shared;
        shared
    }

    fn remove(&mut self, offset: u64, len: usize, base: usize) {
        if len == 0 {
            return;
        }
        let blocks = len.div_ceil(K64);
        let phase = offset % K64 as u64;
        if let Some(index) = self.phases.get_mut(&phase) {
            if index.remove(offset / K64 as u64, base, blocks) {
                self.count -= 1;
            }
            if index.is_empty() {
                self.phases.remove(&phase);
            }
        }
        if self.count <= 1 {
            self.aliased = false;
        }
    }
}

/// [`SectionIndex`]'s views of one phase (section offset modulo [`K64`]).
#[derive(Default)]
struct PhaseIndex {
    /// Active size classes, sorted by `blocks.ilog2()`: each mapping
    /// `(first block, view base)` to the view's block count.
    classes: Vec<(u8, BTreeMap<(u64, usize), usize>)>,
}

impl PhaseIndex {
    fn is_empty(&self) -> bool {
        self.classes.is_empty()
    }

    /// Calls `f(first block, end block, view base)` for the views that may
    /// overlap the blocks `[start, end)`; stops when `f` says so.
    fn each_overlapping(&self, start: u64, end: u64, mut f: impl FnMut(u64, u64, usize) -> bool) {
        debug_assert!(start < end);
        for &(class, ref map) in &self.classes {
            let max_len = (1u64 << (u32::from(class) + 1)) - 1;
            let lo = start.saturating_sub(max_len - 1);
            for (&(v_blk, v_at), &v_cnt) in map.range((lo, 0)..(end, 0)) {
                let v_end = v_blk.saturating_add(v_cnt as u64);
                if v_end > start && !f(v_blk, v_end, v_at) {
                    return;
                }
            }
        }
    }

    /// Adds a view and returns whether it overlapped one already there.
    fn insert(&mut self, start: u64, base: usize, blocks: usize) -> bool {
        debug_assert!(blocks > 0);
        let mut shared = false;
        if !self.classes.is_empty() {
            self.each_overlapping(start, start.saturating_add(blocks as u64), |_, _, _| {
                shared = true;
                false
            });
        }
        let class = blocks.ilog2() as u8;
        match self.classes.binary_search_by_key(&class, |&(c, _)| c) {
            Ok(i) => {
                self.classes[i].1.insert((start, base), blocks);
            }
            Err(i) => self.classes.insert(i, (class, BTreeMap::from([((start, base), blocks)]))),
        }
        shared
    }

    fn remove(&mut self, start: u64, base: usize, blocks: usize) -> bool {
        let class = blocks.ilog2() as u8;
        let Ok(i) = self.classes.binary_search_by_key(&class, |&(c, _)| c) else { return false };
        let removed = self.classes[i].1.remove(&(start, base)).is_some();
        if removed && self.classes[i].1.is_empty() {
            self.classes.remove(i);
        }
        removed
    }
}

struct Views {
    /// By address: bytes, the section's handle, the offset in it.
    views: BTreeMap<usize, (usize, usize, u64)>,
    /// By section and byte offset of a 64 KiB page: the address of that
    /// page in every view that shows it. A write through one view of a
    /// page is a write of the bytes every other view shows
    /// (`crate::watch` guards them all). Hashed, not ordered: only looked up
    /// one page at a time, and the refreshes' askings look up every page of
    /// what they copy ([`shown_elsewhere_into`]), ~100,000 a frame.
    pages: PageViews,
    /// Of those, how many are shown more than once.
    pages_twice: usize,
    /// Maximal coalesced contiguous non-empty `[start, end)` spans of
    /// [`Views::views`]: what [`SHOWN`] publishes.
    spans: BTreeMap<usize, usize>,
    /// Whether two views were mapped overlapping each other in memory (the
    /// title's own mapping never does): the snapshot's byte counting turns
    /// off then, its spans counting some bytes more than once.
    overlapped: bool,
    /// By section handle: its views, for the alias decisions of a mapping.
    by_section: BTreeMap<usize, SectionIndex>,
    /// Sections by handle: bytes, and whether made committed.
    sections: Vec<(usize, u64, bool)>,
    /// Our own view of a whole section, by its handle (0: the host gave
    /// none), made when first asked for ([`beside`]) and kept.
    whole: Vec<(usize, usize)>,
}

/// [`Views::pages`]: by section and byte offset of a 64 KiB page, every
/// address that shows it.
type PageViews = std::collections::HashMap<(usize, u64), Vec<usize>, std::hash::BuildHasherDefault<crate::host::AddressHash>>;

/// Read by many threads at once (write faults, landings), changed when the
/// runtime maps or unmaps.
static VIEWS: std::sync::RwLock<Views> = std::sync::RwLock::new(Views {
    views: BTreeMap::new(),
    pages: PageViews::with_hasher(std::hash::BuildHasherDefault::new()),
    pages_twice: 0,
    spans: BTreeMap::new(),
    overlapped: false,
    by_section: BTreeMap::new(),
    sections: Vec::new(),
    whole: Vec::new(),
});

impl Views {
    /// An empty census of its own, for tests.
    #[cfg(test)]
    fn fresh() -> Self {
        Self {
            views: BTreeMap::new(),
            pages: PageViews::default(),
            pages_twice: 0,
            spans: BTreeMap::new(),
            overlapped: false,
            by_section: BTreeMap::new(),
            sections: Vec::new(),
            whole: Vec::new(),
        }
    }

    /// Adds `[at, at + len)` to the coalesced spans; true if it changed them.
    fn add_span(&mut self, at: usize, len: usize) -> bool {
        let end = at.saturating_add(len);
        if len == 0 || end <= at {
            return false;
        }
        let (mut start, mut end) = (at, end);
        if let Some((&prev_start, &prev_end)) = self.spans.range(..=at).next_back() {
            if prev_end >= end {
                return false;
            }
            if prev_end >= at {
                self.spans.remove(&prev_start);
                start = prev_start;
            }
        }
        while let Some((&next_start, &next_end)) = self.spans.range(start..=end).next() {
            self.spans.remove(&next_start);
            end = end.max(next_end);
        }
        self.spans.insert(start, end);
        true
    }

    /// Removes the view `[at, at + len)` from the coalesced spans, cutting
    /// out the views that shared its span (overlapping views are added
    /// again); true if it changed them.
    fn remove_span(&mut self, at: usize, len: usize) -> bool {
        let end = at.saturating_add(len);
        if len == 0 || end <= at {
            return false;
        }
        let Some((&start, &span_end)) = self.spans.range(..=at).next_back().filter(|&(_, &e)| e > at) else {
            return false;
        };
        self.spans.remove(&start);
        if start < at {
            self.spans.insert(start, at);
        }
        if end < span_end {
            self.spans.insert(end, span_end);
        }
        if let Some((&view_at, &(bytes, ..))) = self.views.range(..=at).next_back()
            && view_at.saturating_add(bytes) > at
        {
            self.add_span(view_at, bytes);
        }
        let after = at.saturating_add(1);
        if after < end && self.views.range(after..end).next().is_some() {
            let rest: Vec<(usize, usize)> = self.views.range(after..end).map(|(&b, &(n, ..))| (b, n)).collect();
            for (view_at, bytes) in rest {
                self.add_span(view_at, bytes);
            }
        }
        true
    }

    /// Whether `[at, at + len)` overlaps a view mapped at another address.
    fn address_overlaps(&self, at: usize, len: usize) -> bool {
        if len == 0 || self.views.is_empty() {
            return false;
        }
        let end = at.saturating_add(len);
        if let Some((&base, &(bytes, ..))) = self.views.range(..at).next_back()
            && base.saturating_add(bytes) > at
        {
            return true;
        }
        self.views.range(at.saturating_add(1)..end).next().is_some()
    }

    /// Adds the page entries of the view `[base, base + len)` of `section`
    /// from `offset` on.
    fn add_pages(&mut self, base: usize, len: usize, section: usize, offset: u64) {
        for k in 0..len.div_ceil(K64) {
            let shown = self.pages.entry((section, offset + (k * K64) as u64)).or_default();
            shown.push(base + k * K64);
            self.pages_twice += usize::from(shown.len() == 2);
        }
    }

    /// Removes the page entries [`Views::add_pages`] added.
    fn remove_pages(&mut self, base: usize, (bytes, section, offset): (usize, usize, u64)) {
        for k in 0..bytes.div_ceil(K64) {
            let key = (section, offset + (k * K64) as u64);
            let Some(shown) = self.pages.get_mut(&key) else { continue };
            let page = base + k * K64;
            let before = shown.len();
            shown.retain(|&at| at != page);
            let after = shown.len();
            if after == 0 {
                self.pages.remove(&key);
            }
            self.pages_twice = self.pages_twice.saturating_sub(usize::from(before >= 2 && after < 2));
        }
    }

    /// Adds the view to its section's index; whether it shares a block with
    /// another view of the section.
    fn add_index(&mut self, at: usize, len: usize, section: usize, offset: u64) -> bool {
        let index = self.by_section.entry(section).or_default();
        let shared = index.insert(offset, len, at);
        if index.is_empty() {
            self.by_section.remove(&section);
        }
        shared
    }

    fn remove_index(&mut self, at: usize, (len, section, offset): (usize, usize, u64)) {
        if let Some(index) = self.by_section.get_mut(&section) {
            index.remove(offset, len, at);
            if index.is_empty() {
                self.by_section.remove(&section);
            }
        }
    }

    /// Whether two views of `section` may share a block (aliases).
    fn section_aliased(&self, section: usize) -> bool {
        self.by_section.get(&section).is_some_and(|index| index.aliased)
    }

    /// Whether the census shows all of `[at, end)` by its spans.
    fn contains_span(&self, at: usize, end: usize) -> bool {
        self.spans.range(..=at).next_back().is_some_and(|(_, &span_end)| end <= span_end)
    }

    /// Adds (or replaces) the view and its indexes; `(the lock-free
    /// snapshot changed, a view of its bytes is shown at another address)`.
    fn insert_view(&mut self, at: usize, len: usize, section: usize, offset: u64) -> (bool, bool) {
        let was_overlapped = self.overlapped;
        if !was_overlapped && self.address_overlaps(at, len) {
            self.overlapped = true;
        }
        let mut snapshot = self.overlapped != was_overlapped;
        if let Some(old) = self.views.remove(&at) {
            forget_aliases(self, at, old.0, old.1, old.2);
            self.remove_pages(at, old);
            self.remove_index(at, old);
            if old.0 != len {
                snapshot |= self.remove_span(at, old.0) | self.add_span(at, len);
            }
        } else {
            snapshot |= self.add_span(at, len);
        }
        self.views.insert(at, (len, section, offset));
        self.add_pages(at, len, section, offset);
        forget_aliases(self, at, len, section, offset);
        let aliased = self.add_index(at, len, section, offset);
        (snapshot, aliased)
    }

    /// Removes every view that touches `[at, at + len)`; `(views changed,
    /// the lock-free snapshot changed)`.
    fn remove_views(&mut self, at: usize, len: usize) -> (bool, bool) {
        if len == 0 || self.views.is_empty() {
            return (false, false);
        }
        let end = at.saturating_add(len);
        let after = at.saturating_add(1);
        let first = self.views.range(..=at).next_back().filter(|(b, w)| (**b).saturating_add(w.0) > at).map(|(&b, _)| b);
        let mut snapshot = false;
        if !(after < end && self.views.range(after..end).next().is_some()) {
            let Some(base) = first else { return (false, false) };
            let Some(view) = self.views.remove(&base) else { return (false, false) };
            forget_aliases(self, base, view.0, view.1, view.2);
            self.remove_pages(base, view);
            self.remove_index(base, view);
            snapshot |= self.remove_span(base, view.0);
            if !self.views.is_empty() {
                return (true, snapshot);
            }
            self.overlapped = false;
            return (true, true);
        }
        let gone: Vec<usize> = first.into_iter().chain(self.views.range(after..end).map(|(&b, _)| b)).collect();
        let mut views_changed = false;
        for base in gone {
            let Some(view) = self.views.remove(&base) else { continue };
            forget_aliases(self, base, view.0, view.1, view.2);
            self.remove_pages(base, view);
            self.remove_index(base, view);
            snapshot |= self.remove_span(base, view.0);
            views_changed = true;
        }
        if self.overlapped && self.views.is_empty() {
            self.overlapped = false;
            snapshot = true;
        }
        (views_changed, snapshot)
    }
}

fn views() -> std::sync::RwLockReadGuard<'static, Views> {
    #[cfg(test)]
    test_locks::forbid_check("read");
    VIEWS.read().unwrap_or_else(|e| e.into_inner())
}

fn views_mut() -> std::sync::RwLockWriteGuard<'static, Views> {
    #[cfg(test)]
    test_locks::forbid_check("write");
    VIEWS.write().unwrap_or_else(|e| e.into_inner())
}

/// Tests of the lock-free askings assert that they take no lock: while a
/// test forbids it on its thread, a look at the census is noted.
#[cfg(test)]
mod test_locks {
    use std::cell::Cell;

    thread_local! {
        /// A path that must take no lock is running on this thread.
        static FORBIDDEN: Cell<bool> = const { Cell::new(false) };
        /// A lock was taken on this thread while forbidden.
        static TAKEN: Cell<bool> = const { Cell::new(false) };
    }

    /// Forbids locks for this thread until dropped.
    pub(crate) struct Forbid(());
    impl Drop for Forbid {
        fn drop(&mut self) {
            FORBIDDEN.with(|f| f.set(false));
        }
    }
    impl Forbid {
        /// Whether a lock was taken while this forbade it.
        pub(crate) fn taken(&self) -> bool {
            TAKEN.with(|t| t.get())
        }
    }
    pub(crate) fn forbid() -> Forbid {
        TAKEN.with(|t| t.set(false));
        FORBIDDEN.with(|f| f.set(true));
        Forbid(())
    }
    pub(crate) fn forbid_check(_what: &str) {
        FORBIDDEN.with(|f| {
            if f.get() {
                TAKEN.with(|t| t.set(true));
            }
        });
    }
}

/// The runtime made a section of `bytes` for physical pages; `committed`
/// if with `SEC_COMMIT` (only such a section can be opened as a heap).
pub fn title_memory_section(section: usize, bytes: u64, committed: bool) {
    let mut v = views_mut();
    v.sections.retain(|s| s.0 != section);
    // A handle's number given out again: the view was of the section that
    // had it before (it stays mapped: someone may be writing through it).
    v.whole.retain(|w| w.0 != section);
    v.sections.push((section, bytes, committed));
}

/// The runtime lets go of a section, and of its handle: no view the title
/// sees is of it any more, and [`beside`]'s view goes.
pub fn title_memory_section_gone(section: usize) {
    let whole = {
        let mut v = views_mut();
        let at = v.whole.iter().position(|w| w.0 == section);
        at.map(|i| v.whole.swap_remove(i).1)
    };
    if let Some(base) = whole.filter(|&base| base != 0) {
        // SAFETY: a view of ours. Who writes through it found the section
        // in a view the title saw and holds off its unmapping
        // (`crate::watch::title_memory_reading`), which came before this.
        unsafe { mem::UnmapViewOfFile(mem::MEMORY_MAPPED_VIEW_ADDRESS { Value: base as *mut c_void }) };
    }
}

/// The runtime mapped `[at, at + len)` as a view of `section` from
/// `offset` on. Call after [`crate::title_memory_remapped`] of the range.
///
/// The view is writable from now on: a guard over the same bytes at another
/// view must look at them again, and the pages are noted written there
/// (`crate::watch`). Told of only when the view-level index says another
/// view shows any of its blocks (or one of its own blocks is guarded, put
/// there between [`crate::title_memory_remapped`]'s opening and this):
/// `views_mapped` finds nothing else to do otherwise.
pub fn title_memory_view(at: usize, len: usize, section: usize, offset: u64) {
    let notify = {
        let mut v = views_mut();
        let (snapshot_changed, aliased) = v.insert_view(at, len, section, offset);
        if snapshot_changed {
            SHOWN.publish(&v.spans, v.overlapped);
        }
        HAS_VIEWS.store(!v.views.is_empty(), Release);
        !view_index_on() || aliased || crate::watch::views_may_be_guarded(at, len)
    };
    if notify {
        crate::watch::views_mapped(section, offset, len);
    }
}

/// What `[at, at + len)` showed is gone ([`crate::title_memory_remapped`]):
/// the views that touch it are forgotten (the runtime tells again those it
/// maps anew).
pub(crate) fn views_gone(at: usize, len: usize) {
    if len == 0 {
        return;
    }
    let mut v = views_mut();
    let (views_changed, snapshot_changed) = v.remove_views(at, len);
    if snapshot_changed {
        SHOWN.publish(&v.spans, v.overlapped);
    }
    if views_changed {
        HAS_VIEWS.store(!v.views.is_empty(), Release);
    }
}

/// The 64 KiB pages of `[start, end)` that the title shows at other
/// addresses too, in address order, each with those; not the ones it shows
/// in very many views (`crate::watch::MANY_VIEWS`).
pub(crate) fn shown_elsewhere(start: usize, end: usize) -> Vec<(usize, Vec<usize>)> {
    shown_elsewhere_up_to(start, end, crate::watch::MANY_VIEWS)
}

/// [`shown_elsewhere`], with pages shown in up to `most` views (the runtime's
/// table of streamed pages asks for all: `crate::soft`).
pub(crate) fn shown_elsewhere_up_to(start: usize, end: usize, most: usize) -> Vec<(usize, Vec<usize>)> {
    let mut out = Vec::new();
    if start >= end || !HAS_VIEWS.load(Acquire) {
        return out;
    }
    let v = views();
    if v.pages_twice == 0 {
        return out;
    }
    let first = v.views.range(..=start).next_back().filter(|(base, view)| *base + view.0 > start).map(|(base, _)| *base);
    for (&base, &(bytes, section, offset)) in v.views.range(first.unwrap_or(start)..end) {
        // A section whose views share no block has no page shown twice: its
        // pages need no asking (the view-level index's way out).
        if view_index_on() && !v.section_aliased(section) {
            continue;
        }
        let from = start.max(base) & !(K64 - 1);
        for page in (from..end.min(base + bytes)).step_by(K64) {
            let Some(shown) = v.pages.get(&(section, offset + (page - base) as u64)) else {
                continue;
            };
            if (2..=most).contains(&shown.len()) {
                out.push((page, shown.iter().copied().filter(|&at| at != page).collect()));
            }
        }
    }
    out
}

/// What [`shown_elsewhere_up_to`] says with no bound on the views, for the
/// pages of `[start, end)` that `keep` picks (by address) and no others,
/// into the caller's buffers (cleared first): each such page shown at other
/// addresses too, in address order, as `(page, first, count)` in `pages`,
/// with those addresses at `others[first..first + count]`.
///
/// The refreshes' askings about memory the runtime's table shows ask this of
/// every page of what they copy (`crate::watch::guard_soft_aliases`): with
/// a vector made for each page and an ordered map looked up for each, it was
/// half of the refreshes' time on all threads (profile of
/// play-20261128-012521: 31 s of 90 s, a third of it the heap's allocator).
pub(crate) fn shown_elsewhere_into(
    start: usize,
    end: usize,
    keep: impl Fn(usize) -> bool,
    pages: &mut Vec<(usize, usize, usize)>,
    others: &mut Vec<usize>,
) {
    pages.clear();
    others.clear();
    if start >= end || !HAS_VIEWS.load(Acquire) {
        return;
    }
    let v = views();
    if v.pages_twice == 0 {
        return;
    }
    let first = v.views.range(..=start).next_back().filter(|(base, view)| *base + view.0 > start).map(|(base, _)| *base);
    for (&base, &(bytes, section, offset)) in v.views.range(first.unwrap_or(start)..end) {
        // A section whose views share no block has no page shown twice: its
        // pages need no asking (the view-level index's way out).
        if view_index_on() && !v.section_aliased(section) {
            continue;
        }
        let from = start.max(base) & !(K64 - 1);
        for page in (from..end.min(base + bytes)).step_by(K64) {
            if !keep(page) {
                continue;
            }
            let Some(shown) = v.pages.get(&(section, offset + (page - base) as u64)) else {
                continue;
            };
            if shown.len() >= 2 {
                let at = others.len();
                others.extend(shown.iter().copied().filter(|&at| at != page));
                pages.push((page, at, others.len() - at));
            }
        }
    }
}

/// The other addresses of a 64 KiB page, as [`alias_of`] answers.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Alias {
    /// Shown at no other address (or not a view at all).
    Alone,
    /// Shown at one other address.
    One(usize),
    /// Shown at two or more: ask [`pages_of`].
    Many,
}

/// What [`alias_of`] found of each 64 KiB page, by page number: 0 not known,
/// 1 [`Alias::Alone`], 2 [`Alias::Many`], else the other address's page
/// number plus 3. Kept by pieces of 4 GiB made when first needed and never
/// let go. A page's entry is put in holding [`VIEWS`] shared and only if
/// none is there, and cleared holding it alone whenever a view showing the
/// same physical page as the page, or the page's own view, is mapped or
/// unmapped ([`forget_aliases`]): an entry read with no lock is what the
/// census said at some moment before it changed, as a look holding the lock
/// shared would be.
struct AliasSlots([std::sync::atomic::AtomicPtr<AliasPiece>; ALIAS_PIECES]);
type AliasPiece = [std::sync::atomic::AtomicU64; ALIAS_IN_PIECE];
const ALIAS_IN_PIECE: usize = 1 << 16;
/// 128 TiB of address space.
const ALIAS_PIECES: usize = 1 << 15;

impl AliasSlots {
    fn slot(&self, page: usize, make: bool) -> Option<&std::sync::atomic::AtomicU64> {
        use std::sync::atomic::Ordering;
        let place = self.0.get(page / ALIAS_IN_PIECE)?;
        if place.load(Ordering::Acquire).is_null() {
            if !make {
                return None;
            }
            let piece: Box<AliasPiece> = (0..ALIAS_IN_PIECE)
                .map(|_| std::sync::atomic::AtomicU64::new(0))
                .collect::<Vec<_>>()
                .into_boxed_slice()
                .try_into()
                .ok()?;
            let piece = Box::into_raw(piece);
            if place.compare_exchange(std::ptr::null_mut(), piece, Ordering::AcqRel, Ordering::Acquire).is_err() {
                // SAFETY: made just now; another thread's is there.
                drop(unsafe { Box::from_raw(piece) });
            }
        }
        // SAFETY: a piece made above or by another thread, never freed.
        unsafe { place.load(Ordering::Acquire).as_ref() }.map(|piece| &piece[page % ALIAS_IN_PIECE])
    }
}

static ALIASES: AliasSlots = AliasSlots([const { std::sync::atomic::AtomicPtr::new(std::ptr::null_mut()) }; ALIAS_PIECES]);

/// The census changes for the view `[base, base + bytes)` of `section` from
/// `offset` (mapped or unmapped; called holding [`VIEWS`] alone): the
/// entries of [`ALIASES`] of every address that shows one of its physical
/// pages, its own included, are forgotten.
fn forget_aliases(v: &Views, base: usize, bytes: usize, section: usize, offset: u64) {
    use std::sync::atomic::Ordering;
    let forget = |at: usize| {
        if let Some(slot) = ALIASES.slot(at / K64, false) {
            slot.store(0, Ordering::Release);
        }
        // (After the slot: who notes a page quiet reads it under that lock.)
        crate::soft::quiet_lost_of(at / K64);
    };
    for k in 0..bytes.div_ceil(K64) {
        forget(base + k * K64);
        if let Some(shown) = v.pages.get(&(section, offset + (k * K64) as u64)) {
            shown.iter().copied().for_each(forget);
        }
    }
}

/// The other addresses of the 64 KiB page at `page`, as the census has them
/// ([`pages_of`] but `page`): from [`ALIASES`] with no lock once known.
/// The refreshes' askings about memory the runtime's table shows look up
/// every table page of what they copy, ~50,000 a frame, nearly all with the
/// same answer as the frame before (`crate::watch::guard_soft_aliases`).
pub(crate) fn alias_of(page: usize) -> Alias {
    use std::sync::atomic::Ordering;
    let decode = |n: u64| match n {
        1 => Alias::Alone,
        2 => Alias::Many,
        n => Alias::One((n as usize - 3) * K64),
    };
    let Some(slot) = ALIASES.slot(page / K64, true) else {
        return Alias::Many;
    };
    let known = slot.load(Ordering::Acquire);
    if known != 0 {
        return decode(known);
    }
    let v = views();
    let found = (|| {
        let (&base, &(bytes, section, offset)) = v.views.range(..=page).next_back()?;
        let within = page.wrapping_sub(base);
        if within >= bytes || !within.is_multiple_of(K64) {
            return None;
        }
        let shown = v.pages.get(&(section, offset + within as u64))?;
        let mut others = shown.iter().copied().filter(|&at| at != page);
        Some(match (others.next(), others.next()) {
            (None, _) => 1,
            (Some(other), None) => other as u64 / K64 as u64 + 3,
            (Some(_), Some(_)) => 2,
        })
    })()
    .unwrap_or(1);
    // (Holding the census shared: a change of it clears the entry after.)
    let _ = slot.compare_exchange(0, found, Ordering::AcqRel, Ordering::Acquire);
    decode(found)
}

/// What [`alias_of`] would say of `page`, if it is known with no lock.
pub(crate) fn alias_known(page: usize) -> Option<Alias> {
    let slot = ALIASES.slot(page / K64, false)?;
    match slot.load(std::sync::atomic::Ordering::Acquire) {
        0 => None,
        1 => Some(Alias::Alone),
        2 => Some(Alias::Many),
        n => Some(Alias::One((n as usize - 3) * K64)),
    }
}

/// The address of the 64 KiB page shown at `page` in every title view that
/// shows it, `page`'s own address included; empty if `page` is not a view.
pub(crate) fn pages_of(page: usize) -> Vec<usize> {
    let v = views();
    let Some((&base, &(bytes, section, offset))) = v.views.range(..=page).next_back() else {
        return Vec::new();
    };
    let within = page.wrapping_sub(base);
    if within >= bytes || !within.is_multiple_of(K64) {
        return Vec::new();
    }
    v.pages.get(&(section, offset + within as u64)).cloned().unwrap_or_default()
}

/// Shared read cursor over the title-views census that caches the last matched
/// view span so sequential `Alias::Many` page lookups take a single
/// `RwLock::read()`, skip repeated `BTreeMap` searches, and append directly
/// into the caller's buffer without allocating per page.
///
/// Never keep one open across a call that reads the census again
/// ([`alias_of`], [`pages_of`], [`views`]): std's `RwLock` lets no new reader
/// in ahead of a waiting writer, so a second read on this thread waits for
/// the writer, and the writer waits for this guard. That deadlocked a run at
/// loading (2026-11-28).
pub(crate) struct ViewsCursor {
    guard: std::sync::RwLockReadGuard<'static, Views>,
    cached: Option<(usize, usize, usize, u64)>,
}

impl ViewsCursor {
    pub(crate) fn open() -> Self {
        Self { guard: views(), cached: None }
    }

    pub(crate) fn other_pages_into(&mut self, page: usize, out: &mut Vec<usize>) {
        let (section, phys) = if let Some((base, bytes, section, offset)) = self.cached
            && page >= base
            && page - base < bytes
            && (page - base).is_multiple_of(K64)
        {
            (section, offset + (page - base) as u64)
        } else {
            let Some((&base, &(bytes, section, offset))) = self.guard.views.range(..=page).next_back() else {
                return;
            };
            let within = page.wrapping_sub(base);
            if within >= bytes || !within.is_multiple_of(K64) {
                return;
            }
            self.cached = Some((base, bytes, section, offset));
            (section, offset + within as u64)
        };
        if let Some(shown) = self.guard.pages.get(&(section, phys)) {
            out.extend(shown.iter().copied().filter(|&at| at != page));
        }
    }
}

/// The title views that show any of the physical bytes `[offset, offset +
/// len)` of `section`, as `(address, bytes)` ranges in address order; not
/// those of a page shown in very many views (`MANY_VIEWS`).
pub(crate) fn views_of_section(section: usize, offset: u64, len: usize) -> Vec<(usize, usize)> {
    if len == 0 {
        return Vec::new();
    }
    let v = views();
    let end = offset.saturating_add(len as u64);
    let mut pages: Vec<usize> = Vec::new();
    let mut at = offset - offset % K64 as u64;
    while at < end {
        if let Some(shown) = v.pages.get(&(section, at))
            && shown.len() <= crate::watch::MANY_VIEWS
        {
            pages.extend(shown.iter().copied());
        }
        match at.checked_add(K64 as u64) {
            Some(next) => at = next,
            None => break,
        }
    }
    pages.sort_unstable();
    pages.dedup();
    let mut runs: Vec<(usize, usize)> = Vec::with_capacity(pages.len());
    for page in pages {
        match runs.last_mut() {
            Some((first, bytes)) if *first + *bytes == page => *bytes += K64,
            _ => runs.push((page, K64)),
        }
    }
    runs
}

/// How many bytes of `[at, at + len)` views of physical pages show; `None`
/// if no view touches it (nothing is mapped there, or memory of another
/// kind). The runtime's own record of what it mapped: no question to the
/// host.
///
/// A range the coalesced spans show whole is answered with no lock and no
/// map walk ([`SHOWN`]; `VICTORY_TITLEVIEWS_SEQLOCK=0`: always under the
/// lock, as before).
pub(crate) fn shown_bytes(at: usize, len: usize) -> Option<u64> {
    if len == 0 {
        return None;
    }
    let end = at.saturating_add(len);
    if seqlock_on()
        && let Some(true) = SHOWN.try_contains(at, end)
    {
        return Some(len as u64);
    }
    if !HAS_VIEWS.load(Acquire) {
        return None;
    }
    let v = views();
    if !v.overlapped && v.contains_span(at, end) {
        return Some(len as u64);
    }
    let first = v.views.range(..=at).next_back();
    let rest = v.views.range(at.saturating_add(1)..end.max(at.saturating_add(1)));
    let (mut there, mut any) = (0u64, false);
    for (&base, view) in first.into_iter().chain(rest) {
        let (from, to) = (base.max(at), base.saturating_add(view.0).min(end));
        if from < to {
            there += (to - from) as u64;
            any = true;
        }
    }
    any.then_some(there)
}

/// What of `[at, at + len)` views of physical pages show, in order, pieces
/// that touch as one: (address, bytes). Empty: nothing, or memory of another
/// kind.
///
/// A range the coalesced spans show whole is answered with no lock and no
/// map walk ([`SHOWN`]; `VICTORY_TITLEVIEWS_SEQLOCK=0`: always under the
/// lock, as before).
pub(crate) fn shown_runs(at: usize, len: usize) -> Vec<(usize, usize)> {
    if len == 0 {
        return Vec::new();
    }
    let end = at.saturating_add(len);
    if seqlock_on()
        && let Some(true) = SHOWN.try_contains(at, end)
    {
        return vec![(at, len)];
    }
    if !HAS_VIEWS.load(Acquire) {
        return Vec::new();
    }
    let v = views();
    if !v.overlapped && v.contains_span(at, end) {
        return vec![(at, len)];
    }
    let first = v.views.range(..=at).next_back();
    let rest = v.views.range(at.saturating_add(1)..end.max(at.saturating_add(1)));
    let mut runs: Vec<(usize, usize)> = Vec::new();
    for (&base, view) in first.into_iter().chain(rest) {
        let (from, to) = (base.max(at), base.saturating_add(view.0).min(end));
        if from >= to {
            continue;
        }
        match runs.last_mut() {
            Some((run, bytes)) if *run + *bytes == from => *bytes += to - from,
            _ => runs.push((from, to - from)),
        }
    }
    runs
}

/// How the views cover `[at, at + len)`.
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub(crate) enum Cover {
    /// No view holds its first byte.
    None,
    /// Views hold a part of it only.
    Holes,
    /// Views hold all of it, from more than one place.
    Scattered,
    /// All of it is one run of one section: the section and the offset of
    /// `at` in it.
    Run(usize, u64),
}

fn cover_in(views: &BTreeMap<usize, (usize, usize, u64)>, at: usize, len: usize) -> Cover {
    let end = at + len.max(1);
    let Some((&base, &(bytes, section, offset))) = views.range(..=at).next_back().filter(|(base, view)| *base + view.0 > at) else {
        return Cover::None;
    };
    let first = (section, offset + (at - base) as u64);
    let (mut reached, mut one) = (base + bytes, true);
    while reached < end {
        let Some(&(bytes, s, o)) = views.get(&reached) else {
            return Cover::Holes;
        };
        one &= s == first.0 && o == first.1 + (reached - at) as u64;
        reached += bytes;
    }
    if one { Cover::Run(first.0, first.1) } else { Cover::Scattered }
}

/// [`Cover`] of `[at, at + len)` by the title's views as they are now.
pub(crate) fn cover(at: usize, len: usize) -> Cover {
    // Nothing the views show where `at` is: no lock needed to say so.
    if seqlock_on() && SHOWN.try_contains(at, at.saturating_add(1)) == Some(false) {
        return Cover::None;
    }
    if !HAS_VIEWS.load(Acquire) {
        return Cover::None;
    }
    cover_in(&views().views, at, len)
}

/// The whole stretch of views around `[at, at + len)` that follow one
/// another in memory and in one section alike, if the range is one run of a
/// section ([`Cover::Run`]): its first address, its bytes, the section and
/// the offset of its first byte in it.
pub(crate) fn stretch(at: usize, len: usize) -> Option<(usize, usize, usize, u64)> {
    let v = views();
    stretch_in(&v.views, at, len)
}

fn stretch_in(views: &BTreeMap<usize, (usize, usize, u64)>, at: usize, len: usize) -> Option<(usize, usize, usize, u64)> {
    let Cover::Run(section, offset) = cover_in(views, at, len) else {
        return None;
    };
    // Every view of the stretch has the same address less section offset.
    let delta = at as i128 - offset as i128;
    let follows = |a: usize, s: usize, o: u64| s == section && a as i128 - o as i128 == delta;
    let (&first, &(n, _, _)) = views.range(..=at).next_back()?;
    let mut start = first;
    for (&a, &(n, s, o)) in views.range(..first).rev() {
        if a + n != start || !follows(a, s, o) {
            break;
        }
        start = a;
    }
    let mut stop = first + n;
    for (&a, &(n, s, o)) in views.range(first + 1..) {
        if a != stop || !follows(a, s, o) {
            break;
        }
        stop = a + n;
    }
    Some((start, stop - start, section, (start as i128 - delta) as u64))
}

/// Another address of the title memory `[at, at + len)`, if it is a view of
/// the title's pages, all of it one run of a section: in a view of ours of
/// the whole section, which is never guarded (`crate::watch`) nor changed.
///
/// The section's pages are reserved and the runtime commits each before it
/// shows it, which holds for every view of the section. The caller holds
/// `crate::watch::title_memory_reading`: until it lets go the title sees
/// the same pages at `at`.
pub(crate) fn beside(at: usize, len: usize) -> Option<usize> {
    let known = {
        let v = views();
        let Cover::Run(section, offset) = cover_in(&v.views, at, len) else {
            return None;
        };
        v.whole.iter().find(|w| w.0 == section).map(|w| (w.1, offset))
    };
    if let Some((base, offset)) = known {
        return (base != 0).then(|| base + offset as usize);
    }
    let mut v = views_mut();
    let Cover::Run(section, offset) = cover_in(&v.views, at, len) else {
        return None;
    };
    let base = match v.whole.iter().find(|w| w.0 == section) {
        Some(w) => w.1,
        None => {
            let &(_, bytes, _) = v.sections.iter().find(|s| s.0 == section)?;
            // SAFETY: the whole of a section the runtime made; a view the
            // title sees is of it, so its handle is open.
            let base = unsafe { mem::MapViewOfFile(section as _, mem::FILE_MAP_WRITE, 0, 0, bytes as usize) }.Value as usize;
            if base == 0 {
                tracing::warn!(error = %std::io::Error::last_os_error(), "no view of the title's pages beside its own");
            }
            v.whole.push((section, base));
            base
        }
    };
    (base != 0).then(|| base + offset as usize)
}

/// Our own address of the 64 KiB page the title sees at `page` ([`beside`]),
/// and every address the title sees it at (0: no more); `None` if the page is
/// in no view of a section, or in very many. While the caller holds
/// `crate::watch::title_memory_reading`.
pub(crate) fn beside_page(page: usize) -> Option<(usize, [usize; 8])> {
    for asked in [false, true] {
        {
            let v = views();
            let (&base, &(bytes, section, offset)) = v.views.range(..=page).next_back()?;
            let within = page.wrapping_sub(base);
            if within >= bytes || !within.is_multiple_of(K64) {
                return None;
            }
            let offset = offset + within as u64;
            if let Some(whole) = v.whole.iter().find(|w| w.0 == section) {
                let mut shown = [0; 8];
                let all = v.pages.get(&(section, offset))?;
                shown.get_mut(..all.len())?.copy_from_slice(all);
                return (whole.1 != 0).then(|| (whole.1 + offset as usize, shown));
            }
        }
        if asked || beside(page, K64).is_none() {
            return None;
        }
    }
    None
}

/// Whether `[at, at + len)` is private memory, all committed and
/// read-write: what [`From::Part`] takes. One question to Windows (it
/// walks the page tables to the end of the pages that share the first
/// one's state: a millisecond in the title's big blocks, so ask when a
/// copy is made, not when it is used).
pub(crate) fn private_whole(at: usize, len: usize) -> bool {
    // SAFETY: plain data filled in by the query.
    let mut info: mem::MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: a valid out pointer of the right size.
    let n = unsafe { mem::VirtualQuery(at as *const c_void, &mut info, size_of_val(&info)) };
    n != 0
        && info.State == mem::MEM_COMMIT
        && info.Type == mem::MEM_PRIVATE
        && info.Protect == mem::PAGE_READWRITE
        && (info.BaseAddress as usize).saturating_add(info.RegionSize) >= at.saturating_add(len)
}

fn hr<T>(result: &windows::core::Result<T>) -> String {
    match result {
        Ok(_) => "ok".to_owned(),
        Err(e) => format!("REFUSED {:#010x} ({})", e.code().0, e.message().trim()),
    }
}

/// A queue, a list and a fence of the probe's own on `device`: nothing of
/// the host's submissions is touched.
pub(crate) struct Rig {
    device: ID3D12Device,
    queue: ID3D12CommandQueue,
    allocator: ID3D12CommandAllocator,
    list: ID3D12GraphicsCommandList,
    fence: ID3D12Fence,
    done: u64,
    event: HANDLE,
}

impl Drop for Rig {
    fn drop(&mut self) {
        // SAFETY: our event.
        unsafe {
            let _ = windows::Win32::Foundation::CloseHandle(self.event);
        }
    }
}

impl Rig {
    pub(crate) fn new(device: &ID3D12Device) -> windows::core::Result<Rig> {
        // SAFETY: plain creation of objects of our own.
        unsafe {
            let queue: ID3D12CommandQueue =
                device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC { Type: D3D12_COMMAND_LIST_TYPE_DIRECT, ..Default::default() })?;
            let allocator: ID3D12CommandAllocator = device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT)?;
            let list: ID3D12GraphicsCommandList = device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &allocator, None)?;
            list.Close()?;
            let fence: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE)?;
            let event = CreateEventW(None, false, false, None)?;
            Ok(Rig { device: device.clone(), queue, allocator, list, fence, done: 0, event })
        }
    }

    /// Records with `record`, runs it and waits (ten seconds at most).
    fn run(&mut self, record: impl FnOnce(&ID3D12GraphicsCommandList)) -> windows::core::Result<()> {
        // SAFETY: our own list and queue, one run at a time.
        unsafe {
            self.allocator.Reset()?;
            self.list.Reset(&self.allocator, None)?;
            record(&self.list);
            self.list.Close()?;
            self.queue.ExecuteCommandLists(&[Some(self.list.cast()?)]);
            self.done += 1;
            self.queue.Signal(&self.fence, self.done)?;
            self.fence.SetEventOnCompletion(self.done, self.event)?;
            if WaitForSingleObject(self.event, 10_000).0 != 0 {
                return Err(windows::core::Error::from_hresult(windows::Win32::Foundation::E_FAIL));
            }
            self.device.GetDeviceRemovedReason()
        }
    }

    fn committed(&self, kind: D3D12_HEAP_TYPE, size: u64, state: D3D12_RESOURCE_STATES) -> windows::core::Result<ID3D12Resource> {
        let heap = D3D12_HEAP_PROPERTIES { Type: kind, ..Default::default() };
        let mut buffer: Option<ID3D12Resource> = None;
        // SAFETY: plain creation.
        unsafe {
            self.device
                .CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &buffer_desc(size, D3D12_RESOURCE_FLAG_NONE), state, None, &mut buffer)?
        };
        buffer.ok_or_else(windows::core::Error::empty)
    }

    /// What the GPU reads of `size` bytes of `resource` from `offset`.
    pub(crate) fn fetch(&mut self, resource: &ID3D12Resource, offset: u64, size: usize) -> windows::core::Result<Vec<u8>> {
        let back = self.committed(D3D12_HEAP_TYPE_READBACK, size as u64, D3D12_RESOURCE_STATE_COPY_DEST)?;
        // SAFETY: two live buffers, the range inside both.
        self.run(|list| unsafe { list.CopyBufferRegion(&back, 0, resource, offset, size as u64) })?;
        let mut data = std::ptr::null_mut();
        // SAFETY: the mapping holds `size` bytes until unmapped.
        unsafe {
            back.Map(0, None, Some(&mut data))?;
            let bytes = std::slice::from_raw_parts(data.cast::<u8>(), size).to_vec();
            back.Unmap(0, None);
            Ok(bytes)
        }
    }

    /// The GPU writes `bytes` at `offset` of `resource` (a copy).
    pub(crate) fn store(&mut self, resource: &ID3D12Resource, offset: u64, bytes: &[u8]) -> windows::core::Result<()> {
        let up = self.committed(D3D12_HEAP_TYPE_UPLOAD, bytes.len() as u64, D3D12_RESOURCE_STATE_GENERIC_READ)?;
        let mut data = std::ptr::null_mut();
        // SAFETY: the mapping holds the buffer's bytes until unmapped.
        unsafe {
            up.Map(0, None, Some(&mut data))?;
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), data.cast::<u8>(), bytes.len());
            up.Unmap(0, None);
        }
        // SAFETY: two live buffers, the range inside both.
        self.run(|list| unsafe { list.CopyBufferRegion(resource, offset, &up, 0, bytes.len() as u64) })
    }

    /// A compute shader stores, through a root unordered-access view at
    /// `gpu`, the sum of the buffer's first two words in its third.
    fn shade(&mut self, gpu: u64) -> windows::core::Result<()> {
        const SOURCE: &str = "#define RS \"UAV(u0)\"\nRWByteAddressBuffer b : register(u0);\n[RootSignature(RS)]\n[numthreads(1, 1, 1)]\nvoid main() { b.Store(8, b.Load(0) + b.Load(4)); }\n";
        let mut code: Option<ID3DBlob> = None;
        // SAFETY: the source and names live through the call; then the
        // blob's own bytes, which hold the root signature too.
        let (root, pso): (ID3D12RootSignature, ID3D12PipelineState) = unsafe {
            D3DCompile(SOURCE.as_ptr().cast(), SOURCE.len(), s!("inplace"), None, None, s!("main"), s!("cs_5_1"), 0, 0, &mut code, None)?;
            let code = code.ok_or_else(windows::core::Error::empty)?;
            let bytes = std::slice::from_raw_parts(code.GetBufferPointer().cast::<u8>(), code.GetBufferSize());
            let root: ID3D12RootSignature = self.device.CreateRootSignature(0, bytes)?;
            let pso = self.device.CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
                pRootSignature: std::mem::transmute_copy(&root),
                CS: D3D12_SHADER_BYTECODE { pShaderBytecode: bytes.as_ptr().cast(), BytecodeLength: bytes.len() },
                ..Default::default()
            })?;
            (root, pso)
        };
        // SAFETY: an open list of ours; the view names a live buffer.
        self.run(|list| unsafe {
            list.SetComputeRootSignature(&root);
            list.SetPipelineState(&pso);
            list.SetComputeRootUnorderedAccessView(0, gpu);
            list.Dispatch(1, 1, 1);
        })
    }

    /// Milliseconds the card takes to copy `bytes` of `from` into its own
    /// memory, the best of three.
    fn copy_ms(&mut self, from: &ID3D12Resource, bytes: u64) -> windows::core::Result<f64> {
        let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
        let mut to: Option<ID3D12Resource> = None;
        // SAFETY: plain creation.
        unsafe {
            self.device.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &buffer_desc(bytes, D3D12_RESOURCE_FLAG_NONE), D3D12_RESOURCE_STATE_COMMON, None, &mut to)?
        };
        let to = to.ok_or_else(windows::core::Error::empty)?;
        let mut best = f64::MAX;
        for _ in 0..3 {
            let started = std::time::Instant::now();
            // SAFETY: two live buffers of `bytes` bytes or more.
            self.run(|list| unsafe { list.CopyBufferRegion(&to, 0, from, 0, bytes) })?;
            best = best.min(started.elapsed().as_secs_f64() * 1000.0);
        }
        Ok(best)
    }
}

fn fill(at: *mut u8, len: usize, seed: u8) {
    for i in 0..len {
        // SAFETY: the caller's own committed memory of `len` bytes.
        unsafe { at.add(i).write((i as u8).wrapping_mul(31).wrapping_add(seed)) };
    }
}

fn same(at: *const u8, bytes: &[u8]) -> bool {
    // SAFETY: the caller's own committed memory of that length.
    unsafe { std::slice::from_raw_parts(at, bytes.len()) == bytes }
}

/// The process's working set in MB.
fn working_set_mb() -> u64 {
    use windows_sys::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
    let mut counters = PROCESS_MEMORY_COUNTERS { cb: size_of::<PROCESS_MEMORY_COUNTERS>() as u32, ..Default::default() };
    // SAFETY: our own process and a sized structure.
    unsafe { K32GetProcessMemoryInfo(windows_sys::Win32::System::Threading::GetCurrentProcess(), &mut counters, counters.cb) };
    counters.WorkingSetSize as u64 >> 20
}

/// What the probe found. The lines are the whole account; the flags are
/// what the stages build on.
#[derive(Default)]
pub(crate) struct Probe {
    pub(crate) lines: Vec<String>,
    /// A part of private, write-watched memory opens, a buffer in it shows
    /// the memory's bytes to the GPU, also those the CPU wrote afterwards.
    pub(crate) part_reads: bool,
    /// What the GPU writes there (a copy, and a shader through unordered
    /// access) the CPU reads at the memory's address.
    pub(crate) part_writes: bool,
    /// The same two for a committed section, through a view of it.
    pub(crate) section_reads: bool,
    pub(crate) section_writes: bool,
    /// The section's heap outlives the view: the GPU's write with no view
    /// mapped shows in a view mapped afterwards.
    pub(crate) section_outlives_views: bool,
    /// A section made with `SEC_RESERVE` (as `xmem` makes the page pool)
    /// was refused.
    pub(crate) reserved_section_refused: bool,
}

/// Tries the openings on memory of the probe's own, made the way `xmem`
/// makes title memory, with a queue of its own on `device`; `memory`
/// gives the card's memory account (`Host::video_memory`) where there is
/// one. Nothing of the title's is touched. `mb` is the size of the cost
/// measurement (0 leaves it out).
pub(crate) fn probe(device: &ID3D12Device, memory: &dyn Fn() -> Option<[u64; 4]>, mb: usize) -> Probe {
    let mut p = Probe::default();
    let mut rig = match Rig::new(device) {
        Ok(rig) => rig,
        Err(e) => {
            p.lines.push(format!("no queue of its own: {e}"));
            return p;
        }
    };
    let mut options = D3D12_FEATURE_DATA_D3D12_OPTIONS::default();
    // SAFETY: a plain query that fills our structure.
    let _ = unsafe { device.CheckFeatureSupport(D3D12_FEATURE_D3D12_OPTIONS, (&raw mut options).cast(), size_of_val(&options) as u32) };
    p.lines.push(format!(
        "the device: ID3D12Device3 {}, ID3D12Device13 {} (parts of an allocation); cross-adapter row-major textures {}; heap tier {}",
        device.cast::<ID3D12Device3>().is_ok(),
        device.cast::<ID3D12Device13>().is_ok(),
        options.CrossAdapterRowMajorTextureSupported.as_bool(),
        options.ResourceHeapTier.0
    ));
    // SAFETY: memory of the probe's own, made and released here; every
    // address used lies inside it.
    unsafe {
        private(&mut p, &mut rig);
        section(&mut p, &mut rig);
        if mb > 0 {
            cost(&mut p, &mut rig, memory, mb);
        }
    }
    p.lines.push(format!(
        "VERDICT: private memory in place: reads {}, writes {}; the page pool's section in place: reads {}, writes {}, whatever the views do {}; \
         a reserved section is refused {} (the pool must be made committed to be opened)",
        p.part_reads, p.part_writes, p.section_reads, p.section_writes, p.section_outlives_views, p.reserved_section_refused
    ));
    p
}

fn describe(heap: &ID3D12Heap) -> String {
    // SAFETY: a plain query.
    let d = unsafe { heap.GetDesc() };
    format!(
        "heap of {} KiB: type {} (4 = custom), CPU pages {} (3 = write-back), pool {} (1 = the PC's memory), alignment {}, flags {:#x} (0x1 shared, 0x20 cross-adapter, 0x200 write watch, 0x400 shader atomics)",
        d.SizeInBytes >> 10,
        d.Properties.Type.0,
        d.Properties.CPUPageProperty.0,
        d.Properties.MemoryPoolPreference.0,
        d.Alignment,
        d.Flags.0
    )
}

/// Private memory, reserved as `xmem` reserves the title's heaps
/// (committed, read-write, write-watched): a part of it opened.
unsafe fn private(p: &mut Probe, rig: &mut Rig) {
    const SIZE: usize = 64 * K64;
    // SAFETY (the whole function): the allocation below, `SIZE` bytes.
    unsafe {
        let base = mem::VirtualAlloc(std::ptr::null(), SIZE, mem::MEM_RESERVE | mem::MEM_COMMIT | MEM_WRITE_WATCH, mem::PAGE_READWRITE).cast::<u8>();
        if base.is_null() {
            p.lines.push("private memory: none to try with".to_owned());
            return;
        }
        // The part: 16 pages from the 16th on.
        let (at, bytes) = (base.add(16 * K64), 16 * K64);
        let whole = open(&rig.device, From::Region(base as usize));
        p.lines.push(format!("private memory, the whole allocation (OpenExistingHeapFromAddress): {}", hr(&whole)));
        drop(whole);
        let opened = open(&rig.device, From::Part(at as usize, bytes));
        p.lines.push(format!("private memory, a part of it (OpenExistingHeapFromAddress1): {}", hr(&opened)));
        if let Ok(heap) = &opened {
            p.lines.push(format!("  {}", describe(heap)));
            let placed = place(&rig.device, heap, K64 as u64, 4 * K64 as u64);
            p.lines.push(format!("  a buffer placed in it (cross-adapter, unordered access): {}", hr(&placed)));
            if let Ok(buffer) = &placed {
                let memory = at.add(K64);
                fill(memory, 4 * K64, 1);
                let first = rig.fetch(buffer, 0, 4 * K64).is_ok_and(|got| same(memory, &got));
                fill(memory, 4 * K64, 77);
                let second = rig.fetch(buffer, 0, 4 * K64).is_ok_and(|got| same(memory, &got));
                p.part_reads = first && second;
                p.lines.push(format!("  the GPU reads the memory's bytes: {first}; and those the CPU wrote afterwards, with no call in between: {second}"));
                mem::ResetWriteWatch(base.cast(), SIZE);
                let new: Vec<u8> = (0..K64).map(|i| (i as u8) ^ 0x5a).collect();
                let copied = rig.store(buffer, 4096, &new).is_ok() && same(memory.add(4096), &new);
                let (mut found, mut count, mut granularity) = ([0usize; 64], 64usize, 0u32);
                let watched = mem::GetWriteWatch(0, base.cast(), SIZE, found.as_mut_ptr().cast(), &mut count, &mut granularity) == 0;
                memory.cast::<[u32; 3]>().write([40, 2, 0]);
                let shaded = rig.shade(buffer.GetGPUVirtualAddress());
                let shader = shaded.is_ok() && memory.cast::<[u32; 3]>().read()[2] == 42;
                p.part_writes = copied && shader;
                p.lines.push(format!(
                    "  the CPU reads at the memory's address what the GPU wrote: by a copy {copied}; by a shader through unordered access {shader} ({}); \
                     write watching saw {} of the copy's 16 pages{}",
                    hr(&shaded),
                    if watched { count } else { 0 },
                    if watched { "" } else { " (the asking failed)" }
                ));
            }
            // What the title can still do with the pages while the heap stands.
            let mut old = 0;
            let protect_in = mem::VirtualProtect(at.add(8 * K64).cast(), K64, mem::PAGE_READONLY, &mut old) != 0;
            if protect_in {
                mem::VirtualProtect(at.add(8 * K64).cast(), K64, mem::PAGE_READWRITE, &mut old);
            }
            let decommit_in = mem::VirtualFree(at.add(9 * K64).cast(), K64, mem::MEM_DECOMMIT) != 0;
            let decommit_out = mem::VirtualFree(base.add(40 * K64).cast(), K64, mem::MEM_DECOMMIT) != 0;
            p.lines.push(format!(
                "  with the heap standing, the title's own calls: read-only inside the part {protect_in}, decommit inside {decommit_in}, decommit outside {decommit_out} \
                 (false inside means the heap must go before the title frees or guards those pages)"
            ));
            drop(placed);
        }
        drop(opened);
        let freed = mem::VirtualFree(base.cast(), 0, mem::MEM_RELEASE) != 0;
        p.lines.push(format!("  released after the heap went: {freed}"));
    }
}

/// A section and a view of it in a placeholder, as `xmem` maps physical
/// pages: reserved (as it is made today) and committed.
unsafe fn section(p: &mut Probe, rig: &mut Rig) {
    const SIZE: usize = 32 * K64;
    // SAFETY (the whole function): the sections, placeholder and views
    // made below.
    unsafe {
        let process = windows_sys::Win32::System::Threading::GetCurrentProcess();
        let invalid = windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
        let reserved = mem::CreateFileMappingW(invalid, std::ptr::null(), mem::PAGE_READWRITE | mem::SEC_RESERVE, 0, SIZE as u32, std::ptr::null());
        if !reserved.is_null() {
            let opened = open(&rig.device, From::Section(reserved as usize));
            p.reserved_section_refused = opened.is_err();
            p.lines.push(format!("a section made reserved, as the page pool is today (OpenExistingHeapFromFileMapping): {}", hr(&opened)));
            drop(opened);
            windows_sys::Win32::Foundation::CloseHandle(reserved);
        }
        let handle = mem::CreateFileMappingW(invalid, std::ptr::null(), mem::PAGE_READWRITE | mem::SEC_COMMIT, 0, SIZE as u32, std::ptr::null());
        let hole = mem::VirtualAlloc2(process, std::ptr::null(), SIZE, mem::MEM_RESERVE | mem::MEM_RESERVE_PLACEHOLDER, mem::PAGE_NOACCESS, std::ptr::null_mut(), 0).cast::<u8>();
        if handle.is_null() || hole.is_null() {
            p.lines.push("a committed section: none to try with".to_owned());
            return;
        }
        // Pages 4..12 of the section at the placeholder's start.
        mem::VirtualFree(hole.cast(), 8 * K64, mem::MEM_RELEASE | mem::MEM_PRESERVE_PLACEHOLDER);
        let view = mem::MapViewOfFile3(handle, process, hole.cast(), (4 * K64) as u64, 8 * K64, mem::MEM_REPLACE_PLACEHOLDER, mem::PAGE_READWRITE, std::ptr::null_mut(), 0);
        let opened = open(&rig.device, From::Section(handle as usize));
        p.lines.push(format!("a section made committed (OpenExistingHeapFromFileMapping): {}", hr(&opened)));
        let mut unmapped = false;
        if let (Ok(heap), false) = (&opened, view.Value.is_null()) {
            p.lines.push(format!("  {}", describe(heap)));
            // The section's page 5 is the view's second page.
            let placed = place(&rig.device, heap, 5 * K64 as u64, 2 * K64 as u64);
            p.lines.push(format!("  a buffer placed at the section's offset of a view's pages: {}", hr(&placed)));
            if let Ok(buffer) = &placed {
                let memory = hole.add(K64);
                fill(memory, 2 * K64, 3);
                p.section_reads = rig.fetch(buffer, 0, 2 * K64).is_ok_and(|got| same(memory, &got));
                let new: Vec<u8> = (0..K64).map(|i| (i as u8) ^ 0x33).collect();
                p.section_writes = rig.store(buffer, 0, &new).is_ok() && same(memory, &new);
                // The guard of `watch.rs`: the view read-only.
                let mut old = 0;
                let guarded = mem::VirtualProtect(memory.cast(), K64, mem::PAGE_READONLY, &mut old) != 0;
                let new: Vec<u8> = (0..K64).map(|i| (i as u8) ^ 0x44).collect();
                let through = rig.store(buffer, 0, &new).is_ok() && same(memory, &new);
                // The view goes; the GPU writes; another view shows it.
                unmapped = mem::UnmapViewOfFile2(process, view, mem::MEM_PRESERVE_PLACEHOLDER) != 0;
                let new: Vec<u8> = (0..K64).map(|i| (i as u8) ^ 0x55).collect();
                let stored = rig.store(buffer, 0, &new).is_ok();
                let other = mem::MapViewOfFile(handle, mem::FILE_MAP_WRITE, 0, (5 * K64) as u32, K64);
                p.section_outlives_views = unmapped && stored && !other.Value.is_null() && same(other.Value.cast(), &new);
                p.lines.push(format!(
                    "  the GPU reads the view's bytes {}; the CPU reads through the view what the GPU wrote {}; the view made read-only under the heap {guarded}, \
                     and the GPU writes it all the same {through}; the view unmapped under the heap {unmapped}, the GPU's write then shows in a view mapped afterwards {}",
                    p.section_reads, p.section_writes, p.section_outlives_views
                ));
                if !other.Value.is_null() {
                    mem::UnmapViewOfFile(other);
                }
            }
        }
        drop(opened);
        if !unmapped && !view.Value.is_null() {
            mem::UnmapViewOfFile2(process, view, mem::MEM_PRESERVE_PLACEHOLDER);
        }
        windows_sys::Win32::Foundation::CloseHandle(handle);
        // The placeholder was split in two: each half is released.
        mem::VirtualFree(hole.cast(), 0, mem::MEM_RELEASE);
        mem::VirtualFree(hole.add(8 * K64).cast(), 0, mem::MEM_RELEASE);
    }
}

/// What opening costs, on `mb` MB each of private memory never touched
/// and of a committed section never touched: the time, the working set,
/// the card's account of the PC's memory shared with it; and how fast the
/// card copies out of such a heap against a shared buffer of today's kind.
unsafe fn cost(p: &mut Probe, rig: &mut Rig, memory: &dyn Fn() -> Option<[u64; 4]>, mb: usize) {
    let bytes = mb << 20;
    let shared = || memory().map_or(0, |m| m[3] >> 20);
    let ms = |speed: Option<f64>| speed.map_or("?".to_owned(), |ms| format!("{ms:.1}"));
    // SAFETY (the whole function): the allocation and the section below.
    unsafe {
        let base = mem::VirtualAlloc(std::ptr::null(), bytes, mem::MEM_RESERVE | mem::MEM_COMMIT | MEM_WRITE_WATCH, mem::PAGE_READWRITE).cast::<u8>();
        if !base.is_null() {
            let (set, account, started) = (working_set_mb(), shared(), std::time::Instant::now());
            let opened = open(&rig.device, From::Part(base as usize, bytes));
            let took = started.elapsed().as_secs_f64() * 1000.0;
            let placed = opened.as_ref().ok().and_then(|heap| place(&rig.device, heap, 0, bytes as u64).ok());
            let speed = placed.as_ref().and_then(|buffer| rig.copy_ms(buffer, bytes as u64).ok());
            p.lines.push(format!(
                "cost, {mb} MB of private memory never touched: {}; opened in {took:.1} ms; working set {set} -> {} MB; shared with the card {account} -> {} MB; \
                 the card copies it out in {} ms",
                hr(&opened),
                working_set_mb(),
                shared(),
                ms(speed)
            ));
            drop((placed, opened));
            mem::VirtualFree(base.cast(), 0, mem::MEM_RELEASE);
        }
        let invalid = windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
        let handle = mem::CreateFileMappingW(invalid, std::ptr::null(), mem::PAGE_READWRITE | mem::SEC_COMMIT, (bytes as u64 >> 32) as u32, bytes as u32, std::ptr::null());
        if !handle.is_null() {
            let (set, account, started) = (working_set_mb(), shared(), std::time::Instant::now());
            let opened = open(&rig.device, From::Section(handle as usize));
            let took = started.elapsed().as_secs_f64() * 1000.0;
            let (set_opened, account_opened) = (working_set_mb(), shared());
            let placed = opened.as_ref().ok().and_then(|heap| place(&rig.device, heap, 0, bytes as u64).ok());
            let speed = placed.as_ref().and_then(|buffer| rig.copy_ms(buffer, bytes as u64).ok());
            p.lines.push(format!(
                "cost, {mb} MB of a committed section never touched: {}; opened in {took:.1} ms; working set {set} -> {set_opened} -> after the card read all of it {} MB; \
                 shared with the card {account} -> {account_opened} -> {} MB; the card copies it out in {} ms",
                hr(&opened),
                working_set_mb(),
                shared(),
                ms(speed)
            ));
            drop((placed, opened));
            windows_sys::Win32::Foundation::CloseHandle(handle);
        }
        // Today's kind of host copy, for the comparison.
        let heap = D3D12_HEAP_PROPERTIES {
            Type: D3D12_HEAP_TYPE_CUSTOM,
            CPUPageProperty: D3D12_CPU_PAGE_PROPERTY_WRITE_BACK,
            MemoryPoolPreference: D3D12_MEMORY_POOL_L0,
            ..Default::default()
        };
        let mut buffer: Option<ID3D12Resource> = None;
        let made = rig.device.CreateCommittedResource(
            &heap,
            D3D12_HEAP_FLAG_NONE,
            &buffer_desc(bytes as u64, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS),
            D3D12_RESOURCE_STATE_COMMON,
            None,
            &mut buffer,
        );
        if let (Ok(()), Some(buffer)) = (made, buffer) {
            let speed = rig.copy_ms(&buffer, bytes as u64).ok();
            p.lines.push(format!("cost, for comparison: the card copies {mb} MB out of a shared buffer of today's kind in {} ms", ms(speed)));
        }
    }
}

// The census: which of the title memory that has host copies today could
// be opened, and by which opening.

/// Counts and bytes by kind, in the order of [`KINDS`].
#[derive(Default, Clone, Copy)]
struct Tally([(u64, u64); 6]);

const KINDS: [&str; 6] = [
    "private, committed whole (a part can be opened)",
    "view memory, one run of a section (one placed buffer)",
    "view memory, scattered pages",
    "view memory with unmapped pages",
    "private but not committed whole, or guarded",
    "other",
];

fn kind_of(at: usize, len: usize, known: &mut Vec<(usize, usize)>) -> usize {
    match cover(at, len) {
        Cover::Run(..) => return 1,
        Cover::Scattered => return 2,
        Cover::Holes => return 3,
        Cover::None => {}
    }
    let end = at + len;
    if known.iter().any(|&(from, to)| from <= at && end <= to) {
        return 0;
    }
    // SAFETY: plain data filled in by the query.
    let mut info: mem::MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: a valid out pointer of the right size.
    let n = unsafe { mem::VirtualQuery(at as *const c_void, &mut info, size_of_val(&info)) };
    if n == 0 {
        return 5;
    }
    let reach = (info.BaseAddress as usize).saturating_add(info.RegionSize);
    if info.Type == mem::MEM_PRIVATE && info.State == mem::MEM_COMMIT && info.Protect == mem::PAGE_READWRITE {
        known.push((info.BaseAddress as usize, reach));
        return if reach >= end { 0 } else { 4 };
    }
    match info.Type {
        mem::MEM_PRIVATE => 4,
        mem::MEM_MAPPED => 3,
        _ => 5,
    }
}

/// The census lines for `spans` (start, bytes, whether a window outside
/// buffers).
fn census_of(spans: &[(u64, u64, bool)]) -> Vec<String> {
    let mut known = Vec::new();
    let (mut buffers, mut windows) = (Tally::default(), Tally::default());
    for &(start, len, window) in spans {
        let kind = kind_of(start as usize, len as usize, &mut known);
        let tally = if window { &mut windows } else { &mut buffers };
        tally.0[kind].0 += 1;
        tally.0[kind].1 += len;
    }
    let mut lines = Vec::new();
    for (name, tally) in [("title buffers", buffers), ("windows outside buffers", windows)] {
        let all = tally.0.iter().fold((0, 0), |a, b| (a.0 + b.0, a.1 + b.1));
        lines.push(format!("census, {name}: {} of {} MB", all.0, all.1 >> 20));
        for (kind, &(n, bytes)) in KINDS.iter().zip(&tally.0) {
            if n > 0 {
                lines.push(format!("census,   {kind}: {n} of {} MB", bytes >> 20));
            }
        }
    }
    let v = views();
    let (count, bytes) = (v.views.len(), v.views.values().map(|view| view.0 as u64).sum::<u64>());
    let pages = v.views.values().filter(|view| view.0 == K64).count();
    let big = v.views.values().map(|view| view.0).max().unwrap_or(0);
    lines.push(format!(
        "census, the title's views of physical pages: {count} of {} MB; {pages} of them one 64 KiB page; the longest {} MB",
        bytes >> 20,
        big >> 20
    ));
    for &(_, bytes, committed) in &v.sections {
        lines.push(format!(
            "census, a section of {} MB, {}",
            bytes >> 20,
            if committed { "committed: it can be opened as one heap" } else { "reserved: refused as a heap until it is made with SEC_COMMIT" }
        ));
    }
    lines
}

/// With [`probe_level`] 2: one part of the title's own private memory
/// (the start of the biggest such title buffer, 4 MiB at most) is opened
/// for a moment, a buffer placed, 64 KiB read by the GPU and compared
/// with what the CPU reads there (the title may be writing it meanwhile:
/// the count of equal bytes is given), and all of it released. While the
/// heap stands (milliseconds) a `VirtualFree` of the title's on those
/// pages would fail.
fn real_part(spans: &[(u64, u64, bool)]) -> Vec<String> {
    let Some(host) = crate::host::host() else {
        return Vec::new();
    };
    let mut known = Vec::new();
    let found = spans
        .iter()
        .filter(|s| !s.2 && s.1 >= 2 * K64 as u64)
        .filter(|s| kind_of(s.0 as usize, s.1 as usize, &mut known) == 0)
        .max_by_key(|s| s.1);
    let Some(&(start, len, _)) = found else {
        return vec!["the title's memory: no title buffer in private, committed memory to try".to_owned()];
    };
    let at = (start as usize).next_multiple_of(K64);
    let bytes = ((start + len) as usize).saturating_sub(at).min(4 << 20) & !(K64 - 1);
    if bytes == 0 || !private_whole(at, bytes) {
        return vec!["the title's memory: the buffer found holds no whole 64 KiB page that is still committed".to_owned()];
    }
    let mut lines = Vec::new();
    let (set, started) = (working_set_mb(), std::time::Instant::now());
    let opened = open(&host.device, From::Part(at, bytes));
    lines.push(format!(
        "the title's memory, {} KiB at {at:#x} (of the title buffer {start:#x}+{len:#x}): {}; in {:.1} ms; working set {set} -> {} MB",
        bytes >> 10,
        hr(&opened),
        started.elapsed().as_secs_f64() * 1000.0,
        working_set_mb()
    ));
    if let Ok(heap) = &opened {
        let placed = place(&host.device, heap, 0, bytes as u64);
        lines.push(format!("  a buffer placed over it: {}", hr(&placed)));
        if let (Ok(buffer), Ok(mut rig)) = (&placed, Rig::new(&host.device)) {
            let mut before = vec![0u8; K64];
            crate::host::copy_mapped(before.as_mut_ptr(), at as *const u8, K64, false);
            let got = rig.fetch(buffer, 0, K64);
            let mut after = vec![0u8; K64];
            crate::host::copy_mapped(after.as_mut_ptr(), at as *const u8, K64, false);
            match got {
                Ok(got) => {
                    let equal = (0..K64).filter(|&i| got[i] == before[i] || got[i] == after[i]).count();
                    let zeros = got.iter().filter(|&&b| b == 0).count();
                    lines.push(format!(
                        "  the GPU read 64 KiB of the title's own bytes: {equal} of {K64} equal to what the CPU read just before or just after ({zeros} of them zero)"
                    ));
                }
                Err(e) => lines.push(format!("  the GPU's read failed: {e}")),
            }
        }
    }
    lines
}

/// Called once a second by the thread that submits, before a submission
/// (`host::sweep`): with [`probe_level`], the probe at the first call, the
/// census (on a thread of its own: it asks Windows about every copy) 30
/// and 150 seconds later.
pub(crate) fn tick() {
    if level() > 0 {
        say();
    }
    if probe_level() == 0 {
        return;
    }
    static STARTED: AtomicU64 = AtomicU64::new(0);
    static DONE: AtomicU64 = AtomicU64::new(0);
    let now = crate::host::now_ms().max(1);
    let started = match STARTED.compare_exchange(0, now, Ordering::Relaxed, Ordering::Relaxed) {
        Ok(_) => {
            let Some(host) = crate::host::host() else {
                return;
            };
            let mb = std::env::var("VICTORY_INPLACE_PROBE_MB").ok().and_then(|v| v.trim().parse().ok()).unwrap_or(64usize);
            let took = std::time::Instant::now();
            let probe = probe(&host.device, &|| host.video_memory(), mb.min(1024));
            for line in &probe.lines {
                tracing::info!("in place probe: {line}");
            }
            tracing::info!("in place probe: took {:.0} ms", took.elapsed().as_secs_f64() * 1000.0);
            now
        }
        Err(started) => started,
    };
    let due = match DONE.load(Ordering::Relaxed) {
        0 => now >= started + 30_000,
        1 => now >= started + 150_000,
        _ => false,
    };
    if due {
        let which = DONE.fetch_add(1, Ordering::Relaxed);
        std::thread::spawn(move || {
            let spans = crate::shadow::spans();
            for line in census_of(&spans) {
                tracing::info!("in place {line}");
            }
            if which == 0 && probe_level() >= 2 {
                for line in real_part(&spans) {
                    tracing::info!("in place probe: {line}");
                }
            }
        });
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// As the runtime tells of a view of `section`'s beginning.
    pub(crate) fn told_view(at: usize, len: usize, section: usize) {
        super::title_memory_view(at, len, section, 0);
    }

    /// Views as the runtime tells them: a range inside one view, or over
    /// views that continue each other in one section, is one run; over
    /// views from elsewhere it is scattered; over a gap it has holes.
    #[test]
    fn the_views_say_how_much_of_a_range_is_there() {
        let _one = crate::watch::one_test_at_a_time();
        const K64: usize = 64 << 10;
        // Addresses nothing has: only the record is asked.
        let at = 0x7ff1_0000_0000_usize;
        for (block, blocks) in [(0, 1), (1, 1), (4, 2)] {
            super::title_memory_view(at + block * K64, blocks * K64, 7, 0);
        }
        let shown = |from: usize, len: usize| super::shown_bytes(at + from, len);
        assert_eq!(shown(0, 8 * K64), Some(4 * K64 as u64));
        assert_eq!(shown(100, K64), Some(K64 as u64));
        assert_eq!(shown(K64 + 100, 2 * K64), Some(K64 as u64 - 100));
        assert_eq!(shown(5 * K64 + 1, 10), Some(10));
        assert_eq!(shown(2 * K64, 2 * K64), None);
        assert_eq!(shown(6 * K64, 2 * K64), None);
        // The same as runs: views that touch are one, cut to the range.
        let runs = |from: usize, len: usize| super::shown_runs(at + from, len);
        assert_eq!(runs(0, 8 * K64), vec![(at, 2 * K64), (at + 4 * K64, 2 * K64)]);
        assert_eq!(runs(100, K64), vec![(at + 100, K64)]);
        assert_eq!(runs(5 * K64 + 1, 10), vec![(at + 5 * K64 + 1, 10)]);
        assert_eq!(runs(2 * K64, 2 * K64), vec![]);
        super::views_gone(at + K64, K64);
        assert_eq!(shown(0, 2 * K64), Some(K64 as u64));
        assert_eq!(runs(0, 2 * K64), vec![(at, K64)]);
        super::views_gone(at, 8 * K64);
        assert_eq!(shown(0, 8 * K64), None);
    }

    #[test]
    fn views_say_what_one_placed_buffer_could_show() {
        let mut views = BTreeMap::new();
        let at = 0x7_0000_0000usize;
        views.insert(at, (4 * K64, 9, 16 * K64 as u64));
        // Continues the first in the section.
        views.insert(at + 4 * K64, (2 * K64, 9, 20 * K64 as u64));
        // Follows in address, from elsewhere in the section.
        views.insert(at + 6 * K64, (K64, 9, 3 * K64 as u64));
        // After a gap of one page.
        views.insert(at + 8 * K64, (K64, 9, 4 * K64 as u64));
        assert_eq!(cover_in(&views, at + K64, 2 * K64), Cover::Run(9, 17 * K64 as u64));
        assert_eq!(cover_in(&views, at + K64, 5 * K64), Cover::Run(9, 17 * K64 as u64));
        assert_eq!(cover_in(&views, at, 7 * K64), Cover::Scattered);
        assert_eq!(cover_in(&views, at + 6 * K64, 3 * K64), Cover::Holes);
        assert_eq!(cover_in(&views, at + 7 * K64, K64), Cover::None);
        assert_eq!(cover_in(&views, at - K64, 2 * K64), Cover::None);
    }

    /// The stretch around a run: views on both sides that follow in memory
    /// and in the section, up to a view from elsewhere or a gap.
    #[test]
    fn a_stretch_is_the_views_around_a_run_that_follow_in_the_section() {
        let mut views = BTreeMap::new();
        let at = 0x7_2000_0000usize;
        // From elsewhere in the section, just below.
        views.insert(at - K64, (K64, 9, 40 * K64 as u64));
        for (k, n) in [(0usize, 2usize), (2, 3), (5, 1)] {
            views.insert(at + k * K64, (n * K64, 9, ((10 + k) * K64) as u64));
        }
        // Next in memory, of another section; then a gap.
        views.insert(at + 6 * K64, (K64, 8, 16 * K64 as u64));
        views.insert(at + 8 * K64, (K64, 9, 18 * K64 as u64));
        let whole = Some((at, 6 * K64, 9, 10 * K64 as u64));
        assert_eq!(stretch_in(&views, at + 3 * K64 + 5, 10), whole);
        assert_eq!(stretch_in(&views, at, 6 * K64), whole);
        assert_eq!(stretch_in(&views, at + 5 * K64, 2 * K64), None, "into the other section");
        assert_eq!(stretch_in(&views, at + 6 * K64, K64), Some((at + 6 * K64, K64, 8, 16 * K64 as u64)));
        assert_eq!(stretch_in(&views, at + 7 * K64, K64), None, "the gap");
    }

    /// What the runtime forgets when memory is mapped anew.
    #[test]
    fn remapped_memory_forgets_its_views() {
        let _one = crate::watch::one_test_at_a_time();
        let at = 0x7_4000_0000usize;
        title_memory_view(at, 4 * K64, 77, 0);
        title_memory_view(at + 4 * K64, K64, 77, 4 * K64 as u64);
        assert_eq!(cover(at, 5 * K64), Cover::Run(77, 0));
        // One page inside the first view goes: the whole view is forgotten
        // (the runtime maps and tells again what stays of it).
        views_gone(at + K64, K64);
        assert_eq!(cover(at, K64), Cover::None);
        assert_eq!(cover(at + 4 * K64, K64), Cover::Run(77, 4 * K64 as u64));
        views_gone(at + 4 * K64, K64);
        assert_eq!(cover(at + 4 * K64, K64), Cover::None);
    }

    /// Only private memory committed whole, read-write, is taken for a part.
    #[test]
    fn only_private_memory_committed_whole_is_a_part() {
        // SAFETY: an allocation of the test's own.
        unsafe {
            let base = mem::VirtualAlloc(std::ptr::null(), 8 * K64, mem::MEM_RESERVE, mem::PAGE_NOACCESS).cast::<u8>();
            assert!(!base.is_null());
            assert!(!private_whole(base as usize, K64), "reserved only");
            mem::VirtualAlloc(base.cast(), 4 * K64, mem::MEM_COMMIT, mem::PAGE_READWRITE);
            assert!(private_whole(base as usize, 4 * K64));
            assert!(private_whole(base as usize + K64, 2 * K64));
            assert!(!private_whole(base as usize, 5 * K64), "reaches into the reserved half");
            let mut old = 0;
            mem::VirtualProtect(base.cast(), K64, mem::PAGE_READONLY, &mut old);
            assert!(!private_whole(base as usize, 2 * K64), "a guarded page");
            mem::VirtualFree(base.cast(), 0, mem::MEM_RELEASE);
        }
    }

    pub(crate) fn warp() -> Option<ID3D12Device> {
        use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_12_0;
        use windows::Win32::Graphics::Dxgi::*;
        // SAFETY: plain DXGI queries and device creation on the software
        // adapter; a card is never opened.
        unsafe {
            let factory: IDXGIFactory4 = CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0)).ok()?;
            let adapter: IDXGIAdapter = factory.EnumWarpAdapter().ok()?;
            let desc = adapter.cast::<IDXGIAdapter1>().ok()?.GetDesc1().ok()?;
            if desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 == 0 {
                return None;
            }
            let mut device: Option<ID3D12Device> = None;
            D3D12CreateDevice(&adapter, D3D_FEATURE_LEVEL_12_0, &mut device).ok()?;
            device
        }
    }

    /// The probe, whole, on the software adapter: the same calls the card
    /// gets. The runtime's and the kernel's rules hold there; the card's
    /// driver is what a run with `VICTORY_INPLACE_PROBE=1` adds.
    #[test]
    fn warp_probe_opens_title_like_memory_and_the_gpu_sees_its_bytes() {
        let _turn = crate::indirect::tests::warp_turn();
        let Some(device) = warp() else { return };
        if device.cast::<ID3D12Device13>().is_err() {
            eprintln!("no ID3D12Device13 here: parts of an allocation cannot be opened");
            return;
        }
        let probe = probe(&device, &|| None, 4);
        for line in &probe.lines {
            eprintln!("in place probe: {line}");
        }
        assert!(probe.part_reads, "the GPU reads private memory in place");
        assert!(probe.part_writes, "GPU writes land in private memory");
        assert!(probe.section_reads && probe.section_writes, "a committed section in place");
        assert!(probe.section_outlives_views, "the section's heap does not depend on views");
        assert!(probe.reserved_section_refused, "a reserved section is refused");
    }

    /// Stage 1's own call on the software adapter: a title buffer that
    /// begins and ends off the 64 KiB lines is placed over its pages, the
    /// GPU reads the buffer's bytes at the offset the views use, and its
    /// write lands at the title's address. Memory that is not committed
    /// whole is turned down without asking the host.
    #[test]
    fn warp_a_title_buffer_in_place_shows_its_bytes_at_its_offset() {
        let _turn = crate::indirect::tests::warp_turn();
        let Some(device) = warp() else { return };
        if device.cast::<ID3D12Device13>().is_err() {
            return;
        }
        // SAFETY: an allocation of the test's own.
        unsafe {
            let base = mem::VirtualAlloc(std::ptr::null(), 8 * K64, mem::MEM_RESERVE | mem::MEM_COMMIT | MEM_WRITE_WATCH, mem::PAGE_READWRITE).cast::<u8>();
            let (start, len) = (base as u64 + K64 as u64 + 0x1230, 2 * K64 as u64 + 5);
            let placed = place_part(&device, start, len).unwrap_or_else(|e| panic!("not placed: {e:?}"));
            assert_eq!(placed.bias, 0x1230);
            assert_eq!(placed.gpu, placed.buffer.GetGPUVirtualAddress() + 0x1230);
            assert_eq!(placed.buffer.GetDesc().Width, 3 * K64 as u64, "the pages that hold the buffer");
            let mut rig = Rig::new(&device).unwrap();
            fill(start as *mut u8, len as usize, 7);
            let got = rig.fetch(&placed.buffer, placed.bias, len as usize).unwrap();
            assert!(same(start as *const u8, &got), "the GPU reads the title buffer's bytes");
            rig.store(&placed.buffer, placed.bias + 16, &[0xa5; 64]).unwrap();
            assert!(same((start + 16) as *const u8, &[0xa5; 64]), "the GPU's write is at the title's address");
            drop(placed);
            // Half of it decommitted: turned down, the host not asked.
            // The heap lets go of the pages a moment after its last
            // reference, if the adapter is busy with other tests' work.
            let gone = (0..500).any(|_| {
                let done = mem::VirtualFree(base.add(2 * K64).cast(), K64, mem::MEM_DECOMMIT) != 0;
                if !done {
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                done
            });
            assert!(gone, "the heap keeps the pages");
            assert!(matches!(place_part(&device, start, len), Err(None)));
            mem::VirtualFree(base.cast(), 0, mem::MEM_RELEASE);
        }
    }

    /// The census names each kind of memory.
    #[test]
    fn census_tells_private_memory_from_views() {
        let _one = crate::watch::one_test_at_a_time();
        // SAFETY: an allocation of the test's own.
        unsafe {
            let base = mem::VirtualAlloc(std::ptr::null(), 8 * K64, mem::MEM_RESERVE | mem::MEM_COMMIT, mem::PAGE_READWRITE) as u64;
            let view = 0x7_8000_0000u64;
            title_memory_view(view as usize, 2 * K64, 5, 0);
            title_memory_view(view as usize + 2 * K64, K64, 5, 9 * K64 as u64);
            let lines = census_of(&[(base, 2 * K64 as u64, false), (base + 4 * K64 as u64, K64 as u64, true), (view, K64 as u64, true), (view, 3 * K64 as u64, false)]);
            let text = lines.join("\n");
            assert!(text.contains("census, title buffers: 2 of"), "{text}");
            assert!(text.contains("census,   private, committed whole (a part can be opened): 1 of"), "{text}");
            assert!(text.contains("census,   view memory, scattered pages: 1 of"), "{text}");
            assert!(text.contains("census,   view memory, one run of a section (one placed buffer): 1 of"), "{text}");
            views_gone(view as usize, 3 * K64);
            mem::VirtualFree(base as *mut c_void, 0, mem::MEM_RELEASE);
        }
    }

    /// The census as the port replaced it, for the randomized test and the
    /// benchmark: by address, and one set of the addresses showing each
    /// 64 KiB page (the model's answers must be the census's).
    #[derive(Default)]
    struct ReferenceViews {
        views: BTreeMap<usize, (usize, usize, u64)>,
        pages: BTreeMap<(usize, u64), Vec<usize>>,
    }

    impl ReferenceViews {
        fn add_pages(&mut self, base: usize, len: usize, section: usize, offset: u64) {
            for k in 0..len.div_ceil(K64) {
                self.pages.entry((section, offset + (k * K64) as u64)).or_default().push(base + k * K64);
            }
        }

        fn remove_pages(&mut self, base: usize, (bytes, section, offset): (usize, usize, u64)) {
            for k in 0..bytes.div_ceil(K64) {
                let key = (section, offset + (k * K64) as u64);
                let Some(shown) = self.pages.get_mut(&key) else { continue };
                shown.retain(|&at| at != base + k * K64);
                if shown.is_empty() {
                    self.pages.remove(&key);
                }
            }
        }

        /// Adds the view; whether a block of it was shown at another address
        /// already.
        fn insert_view(&mut self, at: usize, len: usize, section: usize, offset: u64) -> bool {
            if let Some(old) = self.views.remove(&at) {
                self.remove_pages(at, old);
            }
            let aliased = (0..len.div_ceil(K64))
                .any(|k| self.pages.get(&(section, offset + (k * K64) as u64)).is_some_and(|shown| !shown.is_empty()));
            self.views.insert(at, (len, section, offset));
            self.add_pages(at, len, section, offset);
            aliased
        }

        fn remove_views(&mut self, at: usize, len: usize) {
            if len == 0 || self.views.is_empty() {
                return;
            }
            let end = at.saturating_add(len);
            let after = at.saturating_add(1);
            let first = self.views.range(..=at).next_back().filter(|(b, w)| (**b).saturating_add(w.0) > at).map(|(&b, _)| b);
            let gone: Vec<usize> = first
                .into_iter()
                .chain((after < end).then(|| self.views.range(after..end).map(|(&b, _)| b)).into_iter().flatten())
                .collect();
            for base in gone {
                if let Some(view) = self.views.remove(&base) {
                    self.remove_pages(base, view);
                }
            }
        }

        /// Whether the views show all of `[at, at + len)` (the walk the fast
        /// paths replace).
        fn shown(&self, at: usize, len: usize) -> bool {
            let Some(end) = at.checked_add(len.max(1)) else { return false };
            let Some((&base, &(bytes, ..))) =
                self.views.range(..=at).next_back().filter(|(b, w)| (**b).saturating_add(w.0) > at)
            else {
                return false;
            };
            let mut reached = base.saturating_add(bytes);
            while reached < end {
                let Some(&(bytes, ..)) = self.views.get(&reached).filter(|w| w.0 > 0) else { return false };
                reached = reached.saturating_add(bytes);
            }
            true
        }

        /// The coalesced spans the model's views make.
        fn spans(&self) -> BTreeMap<usize, usize> {
            let mut spans: BTreeMap<usize, usize> = BTreeMap::new();
            for (&base, &(bytes, ..)) in &self.views {
                if bytes == 0 {
                    continue;
                }
                let (mut start, mut end) = (base, base.saturating_add(bytes));
                if let Some((&prev_start, &prev_end)) = spans.range(..=start).next_back() {
                    if prev_end >= end {
                        continue;
                    }
                    if prev_end >= start {
                        spans.remove(&prev_start);
                        start = prev_start;
                    }
                }
                while let Some((&next_start, &next_end)) = spans.range(start..=end).next() {
                    spans.remove(&next_start);
                    end = end.max(next_end);
                }
                spans.insert(start, end);
            }
            spans
        }

        fn section_aliased(&self, section: usize) -> bool {
            self.pages.iter().any(|(&(s, _), shown)| s == section && shown.len() >= 2)
        }

        fn aliases_of_block(&self, block: usize) -> Vec<usize> {
            let Some((&base, &(_, section, offset))) =
                self.views.range(..=block).next_back().filter(|(b, w)| (**b).saturating_add(w.0) > block)
            else {
                return Vec::new();
            };
            let key = (section, offset + (block - base) as u64);
            self.pages.get(&key).map(|shown| shown.iter().copied().filter(|&at| at != block).collect()).unwrap_or_default()
        }
    }

    /// The view-level index and the coalesced spans are the model's, and the
    /// mapping's alias answer is exact, over random maps and unmaps (the
    /// randomized model check of larp #1260).
    #[test]
    fn randomized_equivalence_with_the_block_model() {
        let _one = crate::watch::one_test_at_a_time();
        let (mut views, cache, mut model) = (Views::fresh(), ShownCache::new(), ReferenceViews::default());
        let mut seed = 0x9E37_79B9_7F4A_7C15u64;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        const SLOTS: usize = 48;
        const BASE: usize = 0x1_0000_0000;
        let publish = |views: &Views, cache: &ShownCache, changed: bool| {
            if changed {
                cache.publish(&views.spans, views.overlapped);
            }
        };
        for step in 0..800 {
            let unaligned = if next() % 8 == 0 { ((next() as usize) % 16) * 4096 } else { 0 };
            let at = BASE + ((next() as usize) % SLOTS) * K64 + unaligned;
            if next() % 2 == 0 {
                let len = [1, 2, 3, 4, 7, 8, 16][(next() as usize) % 7] * K64;
                let section = ((next() as usize) % 4) + 1;
                let offset = (next() % 24) * K64 as u64 + if next() % 8 == 0 { (next() % 16) * 4096 } else { 0 };
                let _ = views.remove_views(at, len);
                model.remove_views(at, len);
                let (changed, aliased) = views.insert_view(at, len, section, offset);
                let expected = model.insert_view(at, len, section, offset);
                assert_eq!(aliased, expected, "step {step}: alias at {at:#x} len {len:#x} section {section}");
                publish(&views, &cache, changed);
            } else {
                let len = ((next() as usize) % 6) * K64;
                let _ = views.remove_views(at, len);
                model.remove_views(at, len);
                publish(&views, &cache, true);
            }
            assert_eq!(views.spans, model.spans(), "step {step}: spans");
            let pages: BTreeMap<(usize, u64), Vec<usize>> =
                views.pages.iter().map(|(&key, shown)| (key, shown.clone())).collect();
            assert_eq!(pages, model.pages, "step {step}: pages");
            assert_eq!(
                views.pages_twice,
                model.pages.values().filter(|shown| shown.len() >= 2).count(),
                "step {step}: pages_twice"
            );
            for section in 1..=4 {
                if model.section_aliased(section) {
                    assert!(views.section_aliased(section), "step {step}: section {section} alias missed");
                }
            }
            if !views.overlapped {
                for _ in 0..8 {
                    let at = BASE + (next() as usize) % ((SLOTS + 4) * K64);
                    let len = [0, 1, 16, 4096, K64, 3 * K64][(next() as usize) % 6];
                    let want = model.shown(at, len);
                    let got = cache.try_contains(at, at + len.max(1)).unwrap_or_else(|| views.contains_span(at, at + len.max(1)));
                    assert_eq!(got, want, "step {step}: shown at {at:#x} len {len}");
                }
            }
        }
    }

    /// The coalesced spans, the overflow past [`SHOWN_INLINE`], the snapshot
    /// turning off for overlapping views, and the alias answer of a mapping.
    #[test]
    fn coalescing_overflow_overlap_and_aliases() {
        let (mut views, cache) = (Views::fresh(), ShownCache::new());
        let at = 0x10_0000;
        assert_eq!(views.insert_view(at, K64, 1, 0), (true, false));
        assert_eq!(views.insert_view(at + K64, K64, 2, 0), (true, false));
        cache.publish(&views.spans, views.overlapped);
        assert_eq!(views.spans.len(), 1, "adjacent views coalesce");
        assert_eq!(cache.try_contains(at, at + 2 * K64), Some(true));
        assert_eq!(cache.try_contains(at + 2 * K64, at + 2 * K64 + 1), Some(false));
        assert_eq!(cache.try_contains(at + K64, at + 2 * K64 + 1), Some(false));
        // A view of the same section bytes at another address: an alias.
        let alias_at = at + 4 * K64;
        let (changed, aliased) = views.insert_view(alias_at, K64, 1, 0);
        assert!(changed && aliased, "the alias's section block is shared");
        assert!(views.section_aliased(1));
        assert_eq!(views.pages.get(&(1, 0)).cloned(), Some(vec![at, alias_at]));
        // The same two bytes at another phase are not the same page.
        let (_, aliased) = views.insert_view(alias_at + K64, K64, 1, 4096);
        assert!(!aliased, "another phase never shows the same block");
        cache.publish(&views.spans, views.overlapped);
        // Views of one address range overlapping another: the byte-counting
        // askings turn off.
        assert!(!views.overlapped);
        let _ = views.insert_view(at + 8 * K64, 2 * K64, 3, 0);
        let (_, aliased) = views.insert_view(at + 9 * K64, K64, 4, 0);
        assert!(!aliased, "another section's view");
        assert!(views.overlapped, "one view inside another");
        cache.publish(&views.spans, views.overlapped);
        assert_eq!(cache.try_contains(at + 9 * K64, at + 9 * K64 + 1), None, "overlapping views");

        // More disjoint spans than the snapshot holds: it turns off, and back
        // on once the spans fit again.
        let mut views = Views::fresh();
        let cache = ShownCache::new();
        let first = 0x1000_0000usize;
        for i in 0..SHOWN_INLINE + 16 {
            views.insert_view(first + i * 2 * K64, K64, 10, (i * K64) as u64);
        }
        cache.publish(&views.spans, views.overlapped);
        assert_eq!(cache.count.load(Relaxed), usize::MAX);
        assert_eq!(cache.try_contains(first, first + 1), None);
        for i in 20..SHOWN_INLINE + 16 {
            let _ = views.remove_views(first + i * 2 * K64, K64);
        }
        cache.publish(&views.spans, views.overlapped);
        assert!(cache.count.load(Relaxed) <= SHOWN_INLINE);
        assert_eq!(cache.try_contains(first, first + 1), Some(true));
        assert_eq!(cache.try_contains(first + K64, first + K64 + 1), Some(false), "the gap between two views");
    }

    /// The snapshot's answer agrees with a walk of the census under a
    /// concurrent writer (the answers a reader may see are those of some
    /// moment).
    #[test]
    fn concurrent_shown_seqlock_stress() {
        use std::sync::{Barrier, RwLock};
        let (views, cache, done, start) =
            (RwLock::new(Views::fresh()), ShownCache::new(), AtomicBool::new(false), Barrier::new(5));
        let (pinned_base, pinned_len) = (0x20_0000_0000usize, 8 * K64);
        {
            let mut v = views.write().unwrap();
            v.insert_view(pinned_base, pinned_len, 1, 0);
            cache.publish(&v.spans, v.overlapped);
        }
        let check = |at: usize| {
            cache.try_contains(at, at + 1).unwrap_or_else(|| views.read().unwrap().contains_span(at, at + 1))
        };
        std::thread::scope(|s| {
            for r in 0..4usize {
                let (done, start, check) = (&done, &start, &check);
                s.spawn(move || {
                    start.wait();
                    for i in 0usize.. {
                        if done.load(Acquire) {
                            break;
                        }
                        assert!(check(pinned_base + ((i + r * 997) % pinned_len)));
                        assert!(!check(0x70_0000_0000usize + (i & 0xFFF)));
                    }
                });
            }
            let (views, cache, done, start) = (&views, &cache, &done, &start);
            s.spawn(move || {
                start.wait();
                for round in 0..400usize {
                    let mut v = views.write().unwrap();
                    let base = 0x30_0000_0000 + (round % 80) * 2 * K64;
                    let changed = if round % 3 == 0 {
                        v.remove_views(base, K64).1
                    } else {
                        v.insert_view(base, K64, 2, (round * K64) as u64).0
                    };
                    if changed {
                        cache.publish(&v.spans, v.overlapped);
                    }
                }
                done.store(true, Release);
            });
        });
    }

    /// The whole-range askings of the census (`shown_bytes`, `shown_runs`)
    /// take no lock and no map walk through the snapshot; a partial range
    /// still falls back to the lock, as before.
    #[test]
    fn the_whole_range_askings_take_no_lock() {
        let _one = crate::watch::one_test_at_a_time();
        let at = 0x6_4000_0000usize;
        title_memory_view(at, 4 * K64, 0x5EC1, 0);
        assert_eq!(shown_bytes(at, 4 * K64), Some(4 * K64 as u64));
        assert_eq!(shown_runs(at, 4 * K64), vec![(at, 4 * K64)]);
        if seqlock_on() {
            let mut lock_free = false;
            for _ in 0..512 {
                if SHOWN.try_contains(at, at + 4 * K64) != Some(true) {
                    // Another test's mapping changed the snapshot a moment
                    // ago: ask again (readers take the lock meanwhile).
                    continue;
                }
                let forbid = test_locks::forbid();
                let bytes = shown_bytes(at, 4 * K64);
                let runs = shown_runs(at, 4 * K64);
                let locked = forbid.taken();
                drop(forbid);
                assert_eq!(bytes, Some(4 * K64 as u64));
                assert_eq!(runs, vec![(at, 4 * K64)]);
                if !locked {
                    lock_free = true;
                    break;
                }
            }
            assert!(lock_free, "the whole-range askings fell back to the lock and the walk");
            // A range cut short is not the snapshot's to answer: the lock is
            // taken (the fast path is a fast path, not a second truth).
            let forbid = test_locks::forbid();
            assert_eq!(shown_bytes(at, 4 * K64 + 1), Some(4 * K64 as u64));
            assert!(forbid.taken(), "a partial range answered with no lock");
            drop(forbid);
        }
        views_gone(at, 4 * K64);
        assert_eq!(shown_bytes(at, 1), None);
        assert!(shown_runs(at, K64).is_empty());
    }

    /// The lock-free askings of the global census answer as they did, and the
    /// alias answer of a second view of the same page is the same.
    #[test]
    fn global_askings_of_a_twice_mapped_page() {
        let _one = crate::watch::one_test_at_a_time();
        let (base, alias, section) = (0x6A00_0000_0000usize, 0x6B00_0000_0000usize, 0x7FFF_1235usize);
        title_memory_view(base, 2 * K64, section, 0);
        assert_eq!(shown_bytes(base, 2 * K64), Some(2 * K64 as u64));
        assert_eq!(pages_of(base), vec![base]);
        assert!(shown_elsewhere(base, base + 2 * K64).is_empty());
        title_memory_view(alias, K64, section, K64 as u64);
        assert_eq!(pages_of(base + K64), vec![base + K64, alias]);
        assert_eq!(shown_elsewhere(base + K64, base + 2 * K64), vec![(base + K64, vec![alias])]);
        views_gone(base, 2 * K64);
        views_gone(alias, K64);
        assert!(!shown_runs(base, K64).iter().any(|&(at, _)| at == base));
        assert!(pages_of(alias).is_empty());
    }

    /// The source's benchmark, on this census (larp #1260: `shown()` 8
    /// threads x 500k queries over 1,500 adjacent 4 MiB views, 328.43 ->
    /// 3.69 ms; `map_joined` 50 x 64-page growth, 3,200 map/lift steps,
    /// 16.69 -> 0.70 ms). Not run by default; the structural tests say the
    /// fast paths are the ones measured.
    ///
    /// `cargo test --release -p victory-gpu --lib benchmark_titleviews -- --ignored --nocapture`
    #[test]
    #[ignore = "benchmark"]
    fn benchmark_titleviews_shown_and_map_joined() {
        use std::sync::{Mutex, RwLock};
        use std::time::{Duration, Instant};

        let (mut model, mut views, cache) = (ReferenceViews::default(), Views::fresh(), ShownCache::new());
        for region in 0..4usize {
            let base = 0x1_0000_0000usize * (region + 1);
            for i in 0..375usize {
                let (len, at, offset) = (64 * K64, base + i * 64 * K64, (i * 64 * K64) as u64);
                model.insert_view(at, len, region + 1, offset);
                views.insert_view(at, len, region + 1, offset);
            }
        }
        cache.publish(&views.spans, views.overlapped);
        assert_eq!(views.spans.len(), 4, "375 adjacent views a region coalesce");
        let (old, new) = (Mutex::new(model), RwLock::new(views));
        let probes = [(0x1_1234_0000usize, 0x1000usize), (0x2_3FFF_F000, 0x2000), (0x4_2000_0000, 0x4000), (0x9_0000_0000, 0x1000)];
        let run_8t = |f: &(dyn Fn(usize, usize) -> bool + Sync)| -> Duration {
            let t = Instant::now();
            std::thread::scope(|s| {
                for _ in 0..8usize {
                    s.spawn(|| {
                        let mut hits = 0usize;
                        for i in 0..500_000usize {
                            hits += usize::from(f(probes[i & 3].0, probes[i & 3].1));
                        }
                        std::hint::black_box(hits);
                    });
                }
            });
            t.elapsed()
        };
        let old_shown = run_8t(&|at, len| old.lock().unwrap().shown(at, len));
        let new_shown = run_8t(&|at, len| {
            cache.try_contains(at, at + len.max(1)).unwrap_or_else(|| new.read().unwrap().contains_span(at, at + len.max(1)))
        });
        // `map_joined`: a view grown one page at a time, each growth followed
        // by the refresh's alias asks of every page of it.
        let run_map = |f: &mut dyn FnMut(usize, u64, usize)| -> Duration {
            let t = Instant::now();
            for chunk in 0..50usize {
                let (base, offset) = (0x10_0000_0000usize + chunk * 64 * K64, (chunk * 64 * K64) as u64);
                for pages in 1..=64usize {
                    f(base, offset, pages);
                }
            }
            t.elapsed()
        };
        let mut reference = ReferenceViews::default();
        let old_map = run_map(&mut |base, offset, pages| {
            if pages > 1 {
                reference.remove_views(base, (pages - 1) * K64);
            }
            reference.insert_view(base, pages * K64, 1, offset);
            for p in 0..pages {
                std::hint::black_box(reference.aliases_of_block(base + p * K64));
            }
        });
        let mut grown = Views::fresh();
        let new_map = run_map(&mut |base, offset, pages| {
            if pages > 1 {
                let _ = grown.remove_views(base, (pages - 1) * K64);
            }
            let _ = grown.insert_view(base, pages * K64, 1, offset);
            if grown.section_aliased(1) {
                for p in 0..pages {
                    std::hint::black_box(grown.pages.get(&(1, offset + (p * K64) as u64)).map(|shown| shown.len()));
                }
            }
        });
        // The map and lift alone, without the refresh's alias asks: what the
        // view-level index and the coalesced spans cost to keep.
        let mut reference = ReferenceViews::default();
        let old_keep = run_map(&mut |base, offset, pages| {
            if pages > 1 {
                reference.remove_views(base, (pages - 1) * K64);
            }
            reference.insert_view(base, pages * K64, 1, offset);
        });
        let mut kept = Views::fresh();
        let new_keep = run_map(&mut |base, offset, pages| {
            if pages > 1 {
                let _ = kept.remove_views(base, (pages - 1) * K64);
            }
            let _ = kept.insert_view(base, pages * K64, 1, offset);
        });
        eprintln!(
            "shown() 8T x 500k (1,500 adjacent 4 MiB views / 6 GiB): old={:.2} ms -> new={:.2} ms ({:.2}x)\n\
             map_joined 50x64 growth (3,200 map/lift steps): old={:.2} ms -> new={:.2} ms ({:.2}x)\n\
             the map and lift alone (no refresh asks): old={:.2} ms -> new={:.2} ms ({:.2}x)",
            old_shown.as_secs_f64() * 1e3,
            new_shown.as_secs_f64() * 1e3,
            old_shown.as_secs_f64() / new_shown.as_secs_f64(),
            old_map.as_secs_f64() * 1e3,
            new_map.as_secs_f64() * 1e3,
            old_map.as_secs_f64() / new_map.as_secs_f64(),
            old_keep.as_secs_f64() * 1e3,
            new_keep.as_secs_f64() * 1e3,
            old_keep.as_secs_f64() / new_keep.as_secs_f64(),
        );
    }
}
