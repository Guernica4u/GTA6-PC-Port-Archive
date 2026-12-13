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
use std::sync::atomic::{AtomicPtr, AtomicU64, AtomicUsize, Ordering};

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

static INPLACE_LO: AtomicU64 = AtomicU64::new(u64::MAX);
static INPLACE_HI: AtomicU64 = AtomicU64::new(0);

#[inline]
fn note_placed_bounds(start: u64, len: u64) {
    if len == 0 {
        return;
    }
    INPLACE_LO.fetch_min(start, Ordering::Release);
    INPLACE_HI.fetch_max(start.saturating_add(len), Ordering::Release);
}

#[inline]
fn overlaps_placed_bounds(at: usize, len: usize) -> bool {
    if len == 0 {
        return false;
    }
    let lo = INPLACE_LO.load(Ordering::Acquire);
    let hi = INPLACE_HI.load(Ordering::Acquire);
    let at = at as u64;
    let end = at.saturating_add(len as u64);
    lo < hi && at < hi && end > lo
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
            note_placed_bounds(start, len);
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
pub(crate) fn counted(window: bool, start: u64, bytes: u64) {
    note_placed_bounds(start, bytes);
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
    if STATS[0].load(Ordering::Relaxed) + STATS[2].load(Ordering::Relaxed) == 0 || !overlaps_placed_bounds(at, len) {
        return;
    }
    let gone = crate::shadow::in_place_let_go(at as u64, len as u64);
    STATS[7].fetch_add(gone, Ordering::Relaxed);
}

/// Batched [`title_memory_freeing`]: updates `crate::port::forget` per non-empty run
/// and skips `shadow::in_place_let_go_batch` entirely when no run overlaps `[INPLACE_LO, INPLACE_HI)`.
pub(crate) fn title_memory_freeing_batch(runs: &[(usize, usize)]) {
    let has_placed = STATS[0].load(Ordering::Relaxed) + STATS[2].load(Ordering::Relaxed) != 0;
    let mut hits: Vec<(u64, u64)> = Vec::new();
    for &(at, len) in runs {
        if len == 0 {
            continue;
        }
        crate::port::forget(at, len);
        if has_placed && overlaps_placed_bounds(at, len) {
            hits.push((at as u64, len as u64));
        }
    }
    if !hits.is_empty() {
        let gone = crate::shadow::in_place_let_go_batch(&hits);
        STATS[7].fetch_add(gone, Ordering::Relaxed);
    }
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
    /// Sections by handle: bytes, and whether made committed.
    sections: Vec<(usize, u64, bool)>,
    /// Our own view of a whole section, by its handle (0: the host gave
    /// none), made when first asked for ([`beside`]) and kept.
    whole: Vec<(usize, usize)>,
}

/// Compact inline-2 address list for `PageViews` (avoids per-page heap allocs).
#[derive(Clone, Debug, PartialEq, Eq)]
enum SmallAddrs {
    Inline([usize; 2], u8),
    Heap(Vec<usize>),
    #[allow(clippy::box_collection)] // Keep SmallAddrs compact (32 bytes vs 56 bytes).
    Large(Box<std::collections::HashSet<usize, std::hash::BuildHasherDefault<crate::host::AddressHash>>>),
}

impl Default for SmallAddrs {
    #[inline]
    fn default() -> Self {
        Self::Inline([0; 2], 0)
    }
}

enum SmallAddrsIter<'a> {
    Slice(std::slice::Iter<'a, usize>),
    Set(std::collections::hash_set::Iter<'a, usize>),
}

impl<'a> Iterator for SmallAddrsIter<'a> {
    type Item = &'a usize;

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        match self {
            Self::Slice(it) => it.next(),
            Self::Set(it) => it.next(),
        }
    }

    #[inline]
    fn size_hint(&self) -> (usize, Option<usize>) {
        match self {
            Self::Slice(it) => it.size_hint(),
            Self::Set(it) => it.size_hint(),
        }
    }
}

impl SmallAddrs {
    #[inline]
    fn len(&self) -> usize {
        match self {
            Self::Inline(_, n) => usize::from(*n),
            Self::Heap(v) => v.len(),
            Self::Large(set) => set.len(),
        }
    }

    #[inline]
    fn first_addr(&self) -> usize {
        match self {
            Self::Inline(a, _) => a[0],
            Self::Heap(v) => v[0],
            Self::Large(set) => *set.iter().next().unwrap_or(&0),
        }
    }

    #[inline]
    fn push(&mut self, addr: usize) {
        match self {
            Self::Inline(a, n) if (*n as usize) < 2 => {
                a[*n as usize] = addr;
                *n += 1;
            }
            Self::Inline(a, _) => {
                *self = Self::Heap(vec![a[0], a[1], addr]);
            }
            Self::Heap(v) if v.len() < crate::watch::MANY_VIEWS + 16 => v.push(addr),
            Self::Heap(v) => {
                let mut set = std::collections::HashSet::with_capacity_and_hasher(
                    v.len() + 1,
                    std::hash::BuildHasherDefault::default(),
                );
                for a in v.drain(..) {
                    set.insert(a);
                }
                set.insert(addr);
                *self = Self::Large(Box::new(set));
            }
            Self::Large(set) => {
                set.insert(addr);
            }
        }
    }

    #[inline]
    fn remove_value(&mut self, addr: usize) {
        match self {
            Self::Inline(a, n) => {
                let mut i = 0usize;
                while i < usize::from(*n) {
                    if a[i] == addr {
                        let last = usize::from(*n) - 1;
                        a[i] = a[last];
                        *n -= 1;
                    } else {
                        i += 1;
                    }
                }
            }
            Self::Heap(v) => {
                let mut i = 0usize;
                while i < v.len() {
                    if v[i] == addr {
                        v.swap_remove(i);
                    } else {
                        i += 1;
                    }
                }
                if v.len() <= 2 {
                    let mut inline = [0usize; 2];
                    let n = v.len();
                    for (idx, &val) in v.iter().enumerate() {
                        inline[idx] = val;
                    }
                    *self = Self::Inline(inline, n as u8);
                }
            }
            Self::Large(set) => {
                if set.remove(&addr) && set.len() <= crate::watch::MANY_VIEWS {
                    if set.len() <= 2 {
                        let mut inline = [0usize; 2];
                        let mut n = 0usize;
                        for &val in set.iter() {
                            inline[n] = val;
                            n += 1;
                        }
                        *self = Self::Inline(inline, n as u8);
                    } else {
                        *self = Self::Heap(set.iter().copied().collect());
                    }
                }
            }
        }
    }

    #[inline]
    fn remove_sorted_pairs(&mut self, remove_slice: &[((usize, u64), usize)]) {
        match self {
            Self::Large(set) => {
                for &(_, r) in remove_slice {
                    set.remove(&r);
                }
                if set.len() <= crate::watch::MANY_VIEWS {
                    if set.len() <= 2 {
                        let mut inline = [0usize; 2];
                        let mut n = 0usize;
                        for &val in set.iter() {
                            inline[n] = val;
                            n += 1;
                        }
                        *self = Self::Inline(inline, n as u8);
                    } else {
                        *self = Self::Heap(set.iter().copied().collect());
                    }
                }
            }
            _ => self.retain(|p| remove_slice.binary_search_by_key(p, |&(_, r)| r).is_err()),
        }
    }

    #[inline]
    fn retain(&mut self, mut keep: impl FnMut(&usize) -> bool) {
        match self {
            Self::Inline(a, n) => {
                let mut write = 0usize;
                for read in 0..usize::from(*n) {
                    if keep(&a[read]) {
                        a[write] = a[read];
                        write += 1;
                    }
                }
                *n = write as u8;
            }
            Self::Heap(v) => {
                v.retain(keep);
                if v.len() <= 2 {
                    let mut inline = [0usize; 2];
                    let n = v.len();
                    for (i, &val) in v.iter().enumerate() {
                        inline[i] = val;
                    }
                    *self = Self::Inline(inline, n as u8);
                }
            }
            Self::Large(set) => {
                set.retain(keep);
                if set.len() <= 2 {
                    let mut inline = [0usize; 2];
                    let mut n = 0usize;
                    for &val in set.iter() {
                        inline[n] = val;
                        n += 1;
                    }
                    *self = Self::Inline(inline, n as u8);
                } else if set.len() <= 32 {
                    *self = Self::Heap(set.iter().copied().collect());
                }
            }
        }
    }

    #[inline]
    fn iter(&self) -> SmallAddrsIter<'_> {
        match self {
            Self::Inline(a, n) => SmallAddrsIter::Slice(a[..usize::from(*n)].iter()),
            Self::Heap(v) => SmallAddrsIter::Slice(v.iter()),
            Self::Large(set) => SmallAddrsIter::Set(set.iter()),
        }
    }

    #[inline]
    fn to_vec(&self) -> Vec<usize> {
        self.iter().copied().collect()
    }
}

/// [`Views::pages`]: by section and byte offset of a 64 KiB page, every
/// address that shows it.
type PageViews = std::collections::HashMap<(usize, u64), SmallAddrs, std::hash::BuildHasherDefault<crate::host::AddressHash>>;

/// Read by many threads at once (write faults, landings), changed when the
/// runtime maps or unmaps.
static VIEWS: std::sync::RwLock<Views> = std::sync::RwLock::new(Views {
    views: BTreeMap::new(),
    pages: PageViews::with_hasher(std::hash::BuildHasherDefault::new()),
    pages_twice: 0,
    sections: Vec::new(),
    whole: Vec::new(),
});
/// Monotonically incremented on every [`views_mut`] write-lock acquisition so
/// chunked [`ViewsCursor`] scans can reuse cached `(section, phys)` results
/// whenever no mutation intervened between chunks.
static VIEWS_GEN: AtomicU64 = AtomicU64::new(0);

fn views() -> std::sync::RwLockReadGuard<'static, Views> {
    VIEWS.read().unwrap_or_else(|e| e.into_inner())
}

fn views_mut() -> std::sync::RwLockWriteGuard<'static, Views> {
    let guard = VIEWS.write().unwrap_or_else(|e| e.into_inner());
    VIEWS_GEN.fetch_add(1, Ordering::SeqCst);
    guard
}

#[inline]
pub(crate) fn views_gen_unchanged(before: u64) -> bool {
    VIEWS_GEN.load(Ordering::SeqCst) == before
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

/// Temporarily raises the calling thread's Windows priority to
/// `THREAD_PRIORITY_HIGHEST` while holding [`VIEWS`] or `descriptor::VIEWS`
/// Boosts the current thread to `THREAD_PRIORITY_HIGHEST` on Windows while held,
/// restoring the prior priority on drop. Re-entrant via a thread-local nesting
/// counter so outer remap scopes suppress inner `SetThreadPriority` drops.
///
/// Used around `inplace::VIEWS` write sections on CCD0+1 streaming threads (`+1` / `0`)
/// so they are never preempted mid-write-lock by the 18 `HIGHEST` (`+2`) threads pinned
/// exclusively on CCD0, preventing priority-inversion preemptions mid-lock or
/// mid-`RtlReleaseSRWLockExclusive`.
pub struct HighPriorityGuard {
    #[cfg(windows)]
    prev: Option<i32>,
}

#[cfg(windows)]
thread_local! {
    static HIGH_PRIO_DEPTH: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

impl HighPriorityGuard {
    /// Boosts the current thread to `THREAD_PRIORITY_HIGHEST` while this guard
    /// lives, nesting safely on the same thread.
    #[inline]
    pub fn enter() -> Self {
        #[cfg(windows)]
        {
            use windows_sys::Win32::System::Threading::{
                GetCurrentThread, GetThreadPriority, SetThreadPriority, THREAD_PRIORITY_HIGHEST,
            };
            // Win32 `THREAD_PRIORITY_ERROR_RETURN` equals `LONG_MAX` (`i32::MAX`).
            const PRIORITY_ERROR: i32 = i32::MAX;
            let depth = HIGH_PRIO_DEPTH.get();
            HIGH_PRIO_DEPTH.set(depth + 1);
            let prev = if depth == 0 {
                // SAFETY: valid pseudo-handle and plain Win32 priority query/set on the current thread.
                unsafe {
                    let thread = GetCurrentThread();
                    let cur = GetThreadPriority(thread);
                    if cur != PRIORITY_ERROR && cur < THREAD_PRIORITY_HIGHEST {
                        let _ = SetThreadPriority(thread, THREAD_PRIORITY_HIGHEST);
                        Some(cur)
                    } else {
                        None
                    }
                }
            } else {
                None
            };
            Self { prev }
        }
        #[cfg(not(windows))]
        Self {}
    }
}

impl Drop for HighPriorityGuard {
    #[inline]
    fn drop(&mut self) {
        #[cfg(windows)]
        {
            HIGH_PRIO_DEPTH.set(HIGH_PRIO_DEPTH.get().saturating_sub(1));
            if let Some(prev) = self.prev {
                use windows_sys::Win32::System::Threading::{GetCurrentThread, SetThreadPriority};
                // SAFETY: restoring prior thread priority saved in outer `enter()`.
                unsafe {
                    let _ = SetThreadPriority(GetCurrentThread(), prev);
                }
            }
        }
    }
}

/// The runtime mapped `[at, at + len)` as a view of `section` from
/// `offset` on. Call after [`crate::title_memory_remapped`] of the range.
pub fn title_memory_view(at: usize, len: usize, section: usize, offset: u64) {
    let mut forget_pages: Vec<usize> = Vec::new();
    {
        let _prio = HighPriorityGuard::enter();
        let mut v = views_mut();
        if let Some(&(bytes, old_section, old_offset)) = v.views.get(&at) {
            forget_aliases(&v, at, bytes, old_section, old_offset, &mut forget_pages);
            shown_bits_note_remove(at, bytes);
        }
        v.views.insert(at, (len, section, offset));
        shown_bits_note_insert(at, len);
        sync_shown_view_count(&v);
        for k in 0..len.div_ceil(K64) {
            let shown = v.pages.entry((section, offset + (k * K64) as u64)).or_default();
            shown.push(at + k * K64);
            let twice = shown.len() == 2;
            v.pages_twice += usize::from(twice);
        }
        forget_aliases(&v, at, len, section, offset, &mut forget_pages);
    }
    if !forget_pages.is_empty() {
        forget_pages.sort_unstable();
        forget_pages.dedup();
        crate::soft::quiet_lost_if_soft(&forget_pages);
    }
    // This view is writable from now on: a guard over the same bytes at
    // another view must look at them again, and the pages are noted written
    // there (`crate::watch`).
    crate::watch::views_mapped(at, len, section, offset);
}

/// Batched [`title_memory_view`] for scattered page-table updates: registers
/// every `(at, len, section, offset)` under a single `VIEWS` write lock and
/// issues one coalesced [`crate::watch::views_mapped_ranges`] notification
/// instead of taking `VIEWS` and `GUARDS` once per 64 KiB page.
pub fn title_memory_views_batch(items: &[(usize, usize, usize, u64)]) {
    if items.is_empty() {
        return;
    }
    let runs = register_views_batch(items, false);
    let new_ranges: Vec<(usize, usize)> = items.iter().map(|&(at, len, _, _)| (at, len)).collect();
    crate::watch::views_mapped_ranges(runs, &new_ranges);
}

/// Batched view registration for soft-table (`mapped: false`) batches where the
/// newly added virtual addresses are still unmapped placeholders until a real
/// CPU fault creates a writable OS view via [`title_memory_soft_mapped`].
/// Registers every `(at, len, section, offset)` under one `VIEWS` write lock
/// and marks already-`PROTECTED` peer views as `aliased` without unguarding them.
pub fn title_memory_soft_views_batch(items: &[(usize, usize, usize, u64)]) {
    let runs = register_views_batch(items, true);
    if !runs.is_empty() {
        crate::watch::views_soft_aliased_ranges(runs);
    }
}

fn register_views_batch(items: &[(usize, usize, usize, u64)], peers_only: bool) -> Vec<(usize, usize)> {
    if items.is_empty() {
        return Vec::new();
    }
    let mut watch_pages: Vec<usize> = Vec::new();
    let mut forget_pages: Vec<usize> = Vec::new();
    {
        let _prio = HighPriorityGuard::enter();
        let mut v = views_mut();
        if v.pages.capacity() < 65_536 {
            let need = 65_536usize.saturating_sub(v.pages.len());
            v.pages.reserve(need);
        }
        for &(at, len, section, offset) in items {
            if let Some(&(bytes, old_section, old_offset)) = v.views.get(&at) {
                forget_aliases(&v, at, bytes, old_section, old_offset, &mut forget_pages);
                shown_bits_note_remove(at, bytes);
            }
            v.views.insert(at, (len, section, offset));
            shown_bits_note_insert(at, len);
            for k in 0..len.div_ceil(K64) {
                let page_at = at + k * K64;
                let page_off = offset + (k * K64) as u64;
                let shown = v.pages.entry((section, page_off)).or_default();
                shown.push(page_at);
                let twice = shown.len() == 2;
                if shown.len() <= crate::watch::MANY_VIEWS {
                    if peers_only {
                        watch_pages.extend(shown.iter().copied().filter(|&p| p != page_at));
                    } else {
                        watch_pages.extend(shown.iter().copied());
                    }
                }
                v.pages_twice += usize::from(twice);
            }
            forget_aliases(&v, at, len, section, offset, &mut forget_pages);
        }
        sync_shown_view_count(&v);
    }
    if !forget_pages.is_empty() {
        forget_pages.sort_unstable();
        forget_pages.dedup();
        crate::soft::quiet_lost_if_soft(&forget_pages);
    }
    if watch_pages.is_empty() {
        return Vec::new();
    }
    watch_pages.sort_unstable();
    watch_pages.dedup();
    let mut runs: Vec<(usize, usize)> = Vec::with_capacity(watch_pages.len());
    for page in watch_pages {
        match runs.last_mut() {
            Some((first, bytes)) if *first + *bytes == page => *bytes += K64,
            _ => runs.push((page, K64)),
        }
    }
    runs
}

const ALIAS_TAG_MASK: u64 = 3u64 << 62;
const ALIAS_TAG_ONE: u64 = 1u64 << 62;
const ALIAS_TAG_TWO: u64 = 2u64 << 62;
const ALIAS_PAGE31_MASK: u64 = (1u64 << 31) - 1;

fn encode_alias_one(other: usize) -> u64 {
    let p = (other / K64) as u64;
    if p > ALIAS_PAGE31_MASK { 2 } else { ALIAS_TAG_ONE | p }
}

fn encode_alias_two(a: usize, b: usize) -> u64 {
    let pa = (a / K64) as u64;
    let pb = (b / K64) as u64;
    if pa > ALIAS_PAGE31_MASK || pb > ALIAS_PAGE31_MASK {
        2
    } else {
        ALIAS_TAG_TWO | (pa << 31) | pb
    }
}

fn decode_alias_code(code: u64) -> Option<Alias> {
    match code {
        0 => None,
        1 => Some(Alias::Alone),
        2 => Some(Alias::Many),
        n => match n & ALIAS_TAG_MASK {
            ALIAS_TAG_ONE => Some(Alias::One(((n & ALIAS_PAGE31_MASK) as usize) * K64)),
            ALIAS_TAG_TWO => {
                let a = (((n >> 31) & ALIAS_PAGE31_MASK) as usize) * K64;
                let b = ((n & ALIAS_PAGE31_MASK) as usize) * K64;
                Some(Alias::Two(a, b))
            }
            _ => Some(Alias::Many),
        },
    }
}

fn encode_alias_from_shown(shown: &SmallAddrs, page_addr: usize) -> u64 {
    if matches!(shown, SmallAddrs::Large(_)) {
        return 2;
    }
    let mut others = shown.iter().copied().filter(|&at| at != page_addr);
    match (others.next(), others.next(), others.next()) {
        (None, _, _) => 1,
        (Some(a), None, _) => encode_alias_one(a),
        (Some(a), Some(b), None) => encode_alias_two(a, b),
        (Some(_), Some(_), Some(_)) => 2,
    }
}

/// Computes the encoded [`ALIASES`] slot value for `page_addr` (`1` = `Alone`,
/// `2` = `Many`, tagged `One(other)` or `Two(a, b)`). Caller holds `VIEWS`.
fn alias_code_for_page(v: &Views, page_addr: usize) -> u64 {
    let Some((&base, &(bytes, section, offset))) = v.views.range(..=page_addr).next_back() else {
        return 1;
    };
    let within = page_addr.wrapping_sub(base);
    if within >= bytes || !within.is_multiple_of(K64) {
        return 1;
    }
    let Some(shown) = v.pages.get(&(section, offset + within as u64)) else {
        return 1;
    };
    encode_alias_from_shown(shown, page_addr)
}

/// Coalesced view-census update for soft-table remapping batches: under a single
/// `VIEWS.write()` acquisition, collects old alias pages touching `unmapped_runs`
/// (before removing those views), removes every view touching `unmapped_runs`,
/// inserts new soft views `items`, updates affected `ALIASES` slots directly with
/// exact post-update alias codes and clears `QUIET` bits before dropping `VIEWS.write()`,
/// and returns `(old_alias_pages, peer_runs)`.
/// Variant of [`replace_soft_views_batch`] allowing callers that do not
/// inspect `old_alias_pages` (e.g. soft remaps) to skip collecting, sorting,
/// and deduplicating peer aliases across removed pages.
pub(crate) fn replace_soft_views_batch_with(
    unmapped_runs: &[(usize, usize)],
    items: &[(usize, usize, usize, u64)],
    collect_old_aliases: bool,
) -> (Vec<usize>, Vec<(usize, usize)>) {
    let _stall = crate::StallProbe::begin("views_replace_soft", unmapped_runs.len(), items.len());
    if unmapped_runs.is_empty() && items.is_empty() {
        return (Vec::new(), Vec::new());
    }
    let panel = crate::panel_log_enabled();
    let total_t0 = panel.then(std::time::Instant::now);
    #[derive(Default)]
    struct ReplaceScratch {
        merged_unmap: Vec<(usize, usize)>,
        peer_pages: Vec<usize>,
        removed_addrs: Vec<usize>,
        quiet_peer_keys: Vec<(usize, u64)>,
        bulk_removals: Vec<((usize, u64), usize)>,
        forget_pages: Vec<usize>,
        gone_bases: Vec<usize>,
        frags: Vec<(usize, usize, usize, u64)>,
        removed_subranges: Vec<(usize, usize)>,
        in_place_items: Vec<bool>,
    }
    impl ReplaceScratch {
        fn reset_capped(&mut self) {
            self.merged_unmap.clear();
            if self.merged_unmap.capacity() > 8192 {
                self.merged_unmap.shrink_to(8192);
            }
            self.peer_pages.clear();
            if self.peer_pages.capacity() > 8192 {
                self.peer_pages.shrink_to(8192);
            }
            self.removed_addrs.clear();
            if self.removed_addrs.capacity() > 8192 {
                self.removed_addrs.shrink_to(8192);
            }
            self.quiet_peer_keys.clear();
            if self.quiet_peer_keys.capacity() > 8192 {
                self.quiet_peer_keys.shrink_to(8192);
            }
            self.bulk_removals.clear();
            if self.bulk_removals.capacity() > 8192 {
                self.bulk_removals.shrink_to(8192);
            }
            self.forget_pages.clear();
            if self.forget_pages.capacity() > 8192 {
                self.forget_pages.shrink_to(8192);
            }
            self.gone_bases.clear();
            if self.gone_bases.capacity() > 8192 {
                self.gone_bases.shrink_to(8192);
            }
            self.frags.clear();
            if self.frags.capacity() > 8192 {
                self.frags.shrink_to(8192);
            }
            self.removed_subranges.clear();
            if self.removed_subranges.capacity() > 8192 {
                self.removed_subranges.shrink_to(8192);
            }
            self.in_place_items.clear();
            if self.in_place_items.capacity() > 8192 {
                self.in_place_items.shrink_to(8192);
            }
        }
    }
    struct ScratchGuard<'a>(&'a mut ReplaceScratch);
    impl Drop for ScratchGuard<'_> {
        fn drop(&mut self) {
            self.0.reset_capped();
        }
    }
    thread_local! {
        static REPLACE_SCRATCH: std::cell::RefCell<ReplaceScratch> =
            std::cell::RefCell::new(ReplaceScratch::default());
    }
    REPLACE_SCRATCH.with_borrow_mut(|scratch| {
        let guard = ScratchGuard(scratch);
        let s = &mut *guard.0;
        s.reset_capped();
        for &(at, len) in unmapped_runs {
            if len == 0 {
                continue;
            }
            let from = at & !(K64 - 1);
            let stop = at.saturating_add(len).next_multiple_of(K64);
            s.merged_unmap.push((from, stop));
        }
        if s.merged_unmap.len() > 1 {
            s.merged_unmap.sort_unstable();
            let mut write = 0usize;
            for i in 0..s.merged_unmap.len() {
                let (st, en) = s.merged_unmap[i];
                if write > 0 && st <= s.merged_unmap[write - 1].1 {
                    s.merged_unmap[write - 1].1 = s.merged_unmap[write - 1].1.max(en);
                } else {
                    s.merged_unmap[write] = (st, en);
                    write += 1;
                }
            }
            s.merged_unmap.truncate(write);
        }
        let mut old_alias_pages: Vec<usize> = Vec::new();
        {
            struct RemoveViewState<'a> {
                pages: &'a mut PageViews,
                pages_twice: &'a mut usize,
                collect_old_aliases: bool,
                old_alias_pages: &'a mut Vec<usize>,
                removed_addrs: &'a mut Vec<usize>,
                bulk_removals: &'a mut Vec<((usize, u64), usize)>,
                forget_pages: &'a mut Vec<usize>,
            }
            fn update_peers_alias_inline(pages: &SmallAddrs, forget_pages: &mut Vec<usize>) {
                if pages.len() == 1 {
                    let peer_page = pages.first_addr() / K64;
                    if let Some(slot) = ALIASES.slot(peer_page, true)
                        && slot.load(Ordering::Relaxed) != 1
                    {
                        slot.store(1, Ordering::Release);
                    }
                    if crate::soft::is_soft_page(peer_page) {
                        forget_pages.push(peer_page);
                    }
                } else {
                    for &peer_addr in pages.iter() {
                        let page = peer_addr / K64;
                        let code = encode_alias_from_shown(pages, peer_addr);
                        if let Some(slot) = ALIASES.slot(page, true)
                            && slot.load(Ordering::Relaxed) != code
                        {
                            slot.store(code, Ordering::Release);
                        }
                        if crate::soft::is_soft_page(page) {
                            forget_pages.push(page);
                        }
                    }
                }
            }
            fn remove_view_pages_in(
                state: &mut RemoveViewState<'_>,
                view_base: usize,
                page_from: usize,
                page_stop: usize,
                section: usize,
                view_offset: u64,
            ) {
                use std::collections::hash_map::Entry;
                for page in (page_from..page_stop).step_by(K64) {
                    state.removed_addrs.push(page);
                    let key = (section, view_offset + (page - view_base) as u64);
                    if let Entry::Occupied(mut occ) = state.pages.entry(key) {
                        let pages = occ.get_mut();
                        let before = pages.len();
                        if before > crate::watch::MANY_VIEWS {
                            state.bulk_removals.push((key, page));
                            continue;
                        }
                        if state.collect_old_aliases
                            && *state.pages_twice != 0
                            && (2..=crate::watch::MANY_VIEWS).contains(&before)
                        {
                            state.old_alias_pages.extend(pages.iter().copied().filter(|&p| p != page));
                        }
                        pages.remove_value(page);
                        let after = pages.len();
                        *state.pages_twice = state.pages_twice.saturating_sub(usize::from(before >= 2 && after < 2));
                        if after == 0 {
                            occ.remove();
                        } else if before < 4 || after < 4 {
                            update_peers_alias_inline(pages, state.forget_pages);
                        }
                    }
                }
            }
            fn flush_bulk_removals(
                pages_map: &mut PageViews,
                pages_twice: &mut usize,
                bulk_removals: &mut Vec<((usize, u64), usize)>,
                forget_pages: &mut Vec<usize>,
            ) {
                use std::collections::hash_map::Entry;
                if bulk_removals.is_empty() {
                    return;
                }
                bulk_removals.sort_unstable();
                let mut k0 = 0usize;
                while k0 < bulk_removals.len() {
                    let key = bulk_removals[k0].0;
                    let mut k1 = k0 + 1;
                    while k1 < bulk_removals.len() && bulk_removals[k1].0 == key {
                        k1 += 1;
                    }
                    if let Entry::Occupied(mut occ) = pages_map.entry(key) {
                        let pages = occ.get_mut();
                        let before = pages.len();
                        let remove_slice = &bulk_removals[k0..k1];
                        pages.remove_sorted_pairs(remove_slice);
                        let after = pages.len();
                        *pages_twice = pages_twice.saturating_sub(usize::from(before >= 2 && after < 2));
                        if after == 0 {
                            occ.remove();
                        } else if after < 4 {
                            update_peers_alias_inline(pages, forget_pages);
                        }
                    }
                    k0 = k1;
                }
                bulk_removals.clear();
            }
            fn flush_removed_addrs(removed_addrs: &mut Vec<usize>, forget_pages: &mut Vec<usize>) {
                for addr in removed_addrs.drain(..) {
                    let page = addr / K64;
                    if let Some(slot) = ALIASES.slot(page, false)
                        && slot.load(Ordering::Relaxed) != 1
                    {
                        slot.store(1, Ordering::Release);
                    }
                    if crate::soft::is_soft_page(page) {
                        forget_pages.push(page);
                    }
                }
            }

            let _prio = HighPriorityGuard::enter();
            let t_lock0 = panel.then(std::time::Instant::now);
            let mut v_guard = views_mut();
            let t_lock_us = t_lock0.map_or(0, |t| t.elapsed().as_micros() as u64);
            let t_work0 = panel.then(std::time::Instant::now);
            let v = &mut *v_guard;
            if v.pages.capacity() < 65_536 {
                let need = 65_536usize.saturating_sub(v.pages.len());
                v.pages.reserve(need);
            }
            let items_sorted = items.len() <= 1 || items.windows(2).all(|w| w[0].0 < w[1].0);
            if items_sorted && !items.is_empty() && !v.views.is_empty() && !s.merged_unmap.is_empty() {
                s.in_place_items.resize(items.len(), false);
                s.in_place_items.fill(false);
            }
            let mut clear_bits = ShownWordAccum::new(&SHOWN_BITS, false);
            let mut clear_starts = ShownWordAccum::new(&SHOWN_STARTS, false);
            let mut frag_starts = ShownWordAccum::new(&SHOWN_STARTS, true);
            if !v.views.is_empty() && !s.merged_unmap.is_empty() {
                s.gone_bases.clear();
                for &(u_from, u_stop) in &s.merged_unmap {
                    if let Some((&base, _)) = v
                        .views
                        .range(..=u_from)
                        .next_back()
                        .filter(|(base, view)| (*base).saturating_add(view.0) > u_from)
                        && s.gone_bases.last() != Some(&base)
                    {
                        s.gone_bases.push(base);
                    }
                    for (&base, _) in v.views.range(u_from.saturating_add(1)..u_stop) {
                        if s.gone_bases.last() != Some(&base) {
                            s.gone_bases.push(base);
                        }
                    }
                }
                debug_assert!(s.gone_bases.windows(2).all(|w| w[0] < w[1]));
                let mut merge_cursor = 0usize;
                for base_idx in 0..s.gone_bases.len() {
                    let base = s.gone_bases[base_idx];
                    let Some(&(bytes, section, offset)) = v.views.get(&base) else {
                        continue;
                    };
                    let base_end = base.saturating_add(bytes);
                    while merge_cursor < s.merged_unmap.len() && s.merged_unmap[merge_cursor].1 <= base {
                        merge_cursor += 1;
                    }
                    let mut k_idx = merge_cursor;
                    let mut cursor = base;
                    s.frags.clear();
                    s.removed_subranges.clear();
                    while k_idx < s.merged_unmap.len() {
                        let (u_from, u_stop) = s.merged_unmap[k_idx];
                        if u_from >= base_end {
                            break;
                        }
                        if u_from > cursor {
                            s.frags.push((cursor, u_from - cursor, section, offset + (cursor - base) as u64));
                        }
                        let rem_from = u_from.max(cursor) & !(K64 - 1);
                        let rem_stop = u_stop.min(base_end);
                        if rem_from < rem_stop {
                            s.removed_subranges.push((rem_from, rem_stop));
                        }
                        cursor = u_stop.min(base_end);
                        k_idx += 1;
                    }
                    if cursor < base_end {
                        s.frags.push((cursor, base_end - cursor, section, offset + (cursor - base) as u64));
                    }
                    let in_place_idx = if items_sorted && !items.is_empty() && s.frags.is_empty() && is_k64_trackable(base, bytes) {
                        items
                            .binary_search_by_key(&base, |&(at, _, _, _)| at)
                            .ok()
                            .filter(|&idx| items[idx].1 == bytes && !s.in_place_items[idx])
                    } else {
                        None
                    };
                    if let Some(idx) = in_place_idx {
                        s.in_place_items[idx] = true;
                        let (_, _, new_sec, new_off) = items[idx];
                        if let Some(slot) = v.views.get_mut(&base) {
                            *slot = (bytes, new_sec, new_off);
                        }
                    } else {
                        let _ = v.views.remove(&base);
                        // Preserve un-unmapped prefix/gap/suffix slices of coalesced views without mutating their `v.pages` entries.
                        for &(f_at, f_len, f_sec, f_off) in &s.frags {
                            v.views.insert(f_at, (f_len, f_sec, f_off));
                        }
                        let exact_subranges = is_k64_trackable(base, bytes)
                            && s.frags.iter().all(|&(fa, fl, _, _)| is_k64_trackable(fa, fl))
                            && s.removed_subranges
                                .iter()
                                .all(|&(rf, rs)| rf < rs && is_k64_trackable(rf, rs - rf));
                        if exact_subranges {
                            for &(r_from, r_stop) in &s.removed_subranges {
                                clear_bits.push_page_range(r_from / K64, r_stop / K64);
                                clear_starts.push_page_range(r_from / K64, r_stop / K64);
                            }
                            for &(f_at, _, _, _) in &s.frags {
                                let f_p = f_at / K64;
                                frag_starts.push_page_range(f_p, f_p + 1);
                            }
                        } else {
                            clear_bits.flush();
                            clear_starts.flush();
                            frag_starts.flush();
                            shown_bits_note_remove(base, bytes);
                            for &(f_at, f_len, _, _) in &s.frags {
                                shown_bits_note_insert(f_at, f_len);
                            }
                        }
                    }
                    for &(r_from, r_stop) in &s.removed_subranges {
                        let mut state = RemoveViewState {
                            pages: &mut v.pages,
                            pages_twice: &mut v.pages_twice,
                            collect_old_aliases,
                            old_alias_pages: &mut old_alias_pages,
                            removed_addrs: &mut s.removed_addrs,
                            bulk_removals: &mut s.bulk_removals,
                            forget_pages: &mut s.forget_pages,
                        };
                        remove_view_pages_in(&mut state, base, r_from, r_stop, section, offset);
                    }
                }
            }
            clear_bits.flush();
            clear_starts.flush();
            frag_starts.flush();
            flush_bulk_removals(
                &mut v.pages,
                &mut v.pages_twice,
                &mut s.bulk_removals,
                &mut s.forget_pages,
            );
            flush_removed_addrs(&mut s.removed_addrs, &mut s.forget_pages);
            let mut add_bits = ShownWordAccum::new(&SHOWN_BITS, true);
            let mut add_starts = ShownWordAccum::new(&SHOWN_STARTS, true);
            let mut clear_ins_starts = ShownWordAccum::new(&SHOWN_STARTS, false);
            let mut dirty_keys_n = 0usize;
            for (item_idx, &(at, len, section, offset)) in items.iter().enumerate() {
                let in_place = s.in_place_items.get(item_idx).copied().unwrap_or(false);
                if !in_place {
                    if let Some((bytes, old_section, old_offset)) = v.views.insert(at, (len, section, offset)) {
                        clear_ins_starts.flush();
                        add_bits.flush();
                        add_starts.flush();
                        shown_bits_note_remove(at, bytes);
                        let mut state = RemoveViewState {
                            pages: &mut v.pages,
                            pages_twice: &mut v.pages_twice,
                            collect_old_aliases,
                            old_alias_pages: &mut old_alias_pages,
                            removed_addrs: &mut s.removed_addrs,
                            bulk_removals: &mut s.bulk_removals,
                            forget_pages: &mut s.forget_pages,
                        };
                        remove_view_pages_in(&mut state, at, at, at.saturating_add(bytes), old_section, old_offset);
                        flush_bulk_removals(
                            &mut v.pages,
                            &mut v.pages_twice,
                            &mut s.bulk_removals,
                            &mut s.forget_pages,
                        );
                        flush_removed_addrs(&mut s.removed_addrs, &mut s.forget_pages);
                    }
                    if is_k64_trackable(at, len) {
                        let first = at / K64;
                        let end = (at + len) / K64;
                        add_bits.push_page_range(first, end);
                        add_starts.push_page_range(first, first + 1);
                        if first + 1 < end {
                            clear_ins_starts.push_page_range(first + 1, end);
                        }
                    } else {
                        SHOWN_SUBPAGE_VIEWS.fetch_add(1, Ordering::Release);
                    }
                }
                for k in 0..len.div_ceil(K64) {
                    let page_at = at + k * K64;
                    let page_off = offset + (k * K64) as u64;
                    let key = (section, page_off);
                    let shown = v.pages.entry(key).or_default();
                    shown.push(page_at);
                    let shown_len = shown.len();
                    if shown_len == 1 {
                        let page = page_at / K64;
                        if let Some(slot) = ALIASES.slot(page, false) {
                            slot.store(1, Ordering::Release);
                        }
                        if crate::soft::is_soft_page(page) {
                            s.forget_pages.push(page);
                        }
                    } else if shown_len >= 5 {
                        // Existing peers (>= 4 before this push) already hold `2` (`Many`) in `ALIASES`.
                        let page = page_at / K64;
                        if let Some(slot) = ALIASES.slot(page, false) {
                            slot.store(2, Ordering::Release);
                        }
                        if crate::soft::is_soft_page(page) {
                            s.forget_pages.push(page);
                        }
                        if !crate::soft::any(page_at, page_at + K64) {
                            s.quiet_peer_keys.push(key);
                        }
                        if shown_len <= crate::watch::MANY_VIEWS {
                            s.peer_pages.extend(
                                shown
                                    .iter()
                                    .copied()
                                    .filter(|&p| p != page_at && !crate::soft::is_soft_page(p / K64)),
                            );
                        }
                    } else {
                        if shown_len <= crate::watch::MANY_VIEWS {
                            s.peer_pages.extend(
                                shown
                                    .iter()
                                    .copied()
                                    .filter(|&p| p != page_at && !crate::soft::is_soft_page(p / K64)),
                            );
                        }
                        v.pages_twice += usize::from(shown_len == 2);
                        dirty_keys_n += 1;
                        update_peers_alias_inline(shown, &mut s.forget_pages);
                    }
                }
            }
            clear_ins_starts.flush();
            add_bits.flush();
            add_starts.flush();
            if !s.quiet_peer_keys.is_empty() {
                s.quiet_peer_keys.sort_unstable();
                s.quiet_peer_keys.dedup();
                for &key in &s.quiet_peer_keys {
                    if let Some(shown) = v.pages.get(&key) {
                        for &peer_addr in shown.iter() {
                            let page = peer_addr / K64;
                            if crate::soft::is_soft_page(page) {
                                s.forget_pages.push(page);
                            }
                        }
                    }
                }
            }
            let quiet_keys_n = s.quiet_peer_keys.len();
            sync_shown_view_count(v);
            let t_work_us = t_work0.map_or(0, |t| t.elapsed().as_micros() as u64);
            let t_drop0 = panel.then(std::time::Instant::now);
            drop(v_guard);
            let t_drop_us = t_drop0.map_or(0, |t| t.elapsed().as_micros() as u64);
            let t_quiet0 = panel.then(std::time::Instant::now);
            let mut forget_n = 0usize;
            if !s.forget_pages.is_empty() {
                s.forget_pages.sort_unstable();
                s.forget_pages.dedup();
                forget_n = s.forget_pages.len();
                crate::soft::quiet_lost_if_soft(&s.forget_pages);
            }
            let t_quiet_us = t_quiet0.map_or(0, |t| t.elapsed().as_micros() as u64);
            if let Some(t0) = total_t0 {
                let total_us = t0.elapsed().as_micros() as u64;
                if total_us >= 1_500 {
                    tracing::warn!(
                        frame = crate::frame::current(),
                        unmapped_n = unmapped_runs.len(),
                        items_n = items.len(),
                        t_lock_us,
                        t_work_us,
                        t_drop_us,
                        t_quiet_us,
                        forget_n,
                        dirty_keys_n,
                        quiet_keys_n,
                        total_us,
                        "VIEWS_REPLACE_SUB"
                    );
                }
            }
        }
        if !old_alias_pages.is_empty() {
            old_alias_pages.sort_unstable();
            old_alias_pages.dedup();
        }
        if s.peer_pages.is_empty() {
            return (old_alias_pages, Vec::new());
        }
        s.peer_pages.sort_unstable();
        s.peer_pages.dedup();
        let mut peer_runs: Vec<(usize, usize)> = Vec::with_capacity(s.peer_pages.len());
        for &page in &s.peer_pages {
            match peer_runs.last_mut() {
                Some((first, bytes)) if *first + *bytes == page => *bytes += K64,
                _ => peer_runs.push((page, K64)),
            }
        }
        (old_alias_pages, peer_runs)
    })
}

/// [`replace_soft_views_batch_with`] collecting old alias pages for callers and
/// tests that inspect every prior peer address.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn replace_soft_views_batch(
    unmapped_runs: &[(usize, usize)],
    items: &[(usize, usize, usize, u64)],
) -> (Vec<usize>, Vec<(usize, usize)>) {
    replace_soft_views_batch_with(unmapped_runs, items, true)
}

/// Scans lock-free `SHOWN_BITS`/`SHOWN_STARTS` to split 64 KiB block range `[from, to)`
/// at registered view/gap boundaries and VAD start boundaries.
fn push_lock_free_shown_range<T>(
    from: usize,
    to: usize,
    out: &mut Vec<T>,
    mut emit: impl FnMut(usize, usize, bool) -> T,
) {
    let mut cur = from;
    let mut cur_in_view = SHOWN_BITS.is_page_set(cur);
    for b in (from + 1)..to {
        let in_view = SHOWN_BITS.is_page_set(b);
        if in_view != cur_in_view || (in_view && SHOWN_STARTS.is_page_set(b)) {
            out.push(emit(cur, b, cur_in_view));
            cur = b;
            cur_in_view = in_view;
        }
    }
    out.push(emit(cur, to, cur_in_view));
}

/// Splits contiguous 64 KiB block ranges `[from, to)` along registered
/// `inplace::VIEWS` VAD boundaries under a single `VIEWS.read()` lock,
/// annotating every sub-range (including single-block ranges) with whether it
/// falls inside a registered view (`true`) or a gap (`false`).
pub(crate) fn split_block_runs_by_views_annotated(runs: &[(usize, usize)], out: &mut Vec<(usize, usize, bool)>) {
    out.clear();
    if runs.is_empty() {
        return;
    }
    if SHOWN_VIEW_COUNT.load(Ordering::Acquire) == 0 {
        for &(from, to) in runs {
            if from < to {
                out.push((from, to, true));
            }
        }
        return;
    }
    if SHOWN_SUBPAGE_VIEWS.load(Ordering::Acquire) == 0
        && runs.iter().all(|&(_, to)| to <= SHOWN_MAX_PAGES)
    {
        for &(from, to) in runs {
            if from < to {
                push_lock_free_shown_range(from, to, out, |a, b, in_view| (a, b, in_view));
            }
        }
        return;
    }
    let v = views();
    if v.views.is_empty() {
        for &(from, to) in runs {
            if from < to {
                out.push((from, to, true));
            }
        }
        return;
    }
    for &(from, to) in runs {
        let mut cur = from;
        while cur < to {
            let addr = cur * K64;
            let (next, in_view) = if let Some((&base, &(bytes, _, _))) = v.views.range(..=addr).next_back()
                && addr < base.saturating_add(bytes)
            {
                let view_end = base.saturating_add(bytes).div_ceil(K64);
                (to.min(view_end.max(cur + 1)), true)
            } else if let Some((&next_base, _)) = v.views.range(addr.saturating_add(1)..).next() {
                let next_view = next_base / K64;
                (to.min(next_view.max(cur + 1)), false)
            } else {
                (to, false)
            };
            out.push((cur, next, in_view));
            cur = next;
        }
    }
}

/// Splits contiguous 64 KiB block range `[from, to)` along registered
/// `inplace::VIEWS` VAD boundaries so multi-block `VirtualProtect` calls never
/// intentionally span multiple Windows `MapViewOfFile` regions, annotating each
/// sub-range with whether it falls inside a registered view (`true`) or a gap (`false`).
pub(crate) fn split_block_range_by_views_annotated(from: usize, to: usize) -> Vec<(usize, usize, bool)> {
    let mut out = Vec::new();
    split_block_runs_by_views_annotated(&[(from, to)], &mut out);
    out
}

/// Splits contiguous 64 KiB block range `[from, to)` along registered
/// `inplace::VIEWS` VAD boundaries so multi-block `VirtualProtect` calls never
/// intentionally span multiple Windows `MapViewOfFile` regions.
pub(crate) fn split_block_range_by_views(from: usize, to: usize) -> Vec<(usize, usize)> {
    if from >= to {
        return Vec::new();
    }
    if to - from <= 1 || SHOWN_VIEW_COUNT.load(Ordering::Acquire) == 0 {
        return vec![(from, to)];
    }
    if SHOWN_SUBPAGE_VIEWS.load(Ordering::Acquire) == 0 && to <= SHOWN_MAX_PAGES {
        let mut out = Vec::new();
        push_lock_free_shown_range(from, to, &mut out, |a, b, _| (a, b));
        return out;
    }
    let v = views();
    if v.views.is_empty() {
        return vec![(from, to)];
    }
    let mut out = Vec::new();
    let mut cur = from;
    while cur < to {
        let addr = cur * K64;
        let next = if let Some((&base, &(bytes, _, _))) = v.views.range(..=addr).next_back()
            && addr < base.saturating_add(bytes)
        {
            let view_end = base.saturating_add(bytes).div_ceil(K64);
            to.min(view_end.max(cur + 1))
        } else if let Some((&next_base, _)) = v.views.range(addr.saturating_add(1)..).next() {
            let next_view = next_base / K64;
            to.min(next_view.max(cur + 1))
        } else {
            to
        };
        out.push((cur, next));
        cur = next;
    }
    out
}

/// What `[at, at + len)` showed is gone ([`crate::title_memory_remapped`]):
/// the views that touch it are forgotten (the runtime tells again those it
/// maps anew).
pub(crate) fn views_gone(at: usize, len: usize) {
    let _stall = crate::StallProbe::begin("views_gone", len, 0);
    let mut forget_pages: Vec<usize> = Vec::new();
    {
        let _prio = HighPriorityGuard::enter();
        let mut v = views_mut();
        if v.views.is_empty() {
            sync_shown_view_count(&v);
            return;
        }
        let end = at.saturating_add(len);
        let first = v.views.range(..=at).next_back().filter(|(base, view)| *base + view.0 > at).map(|(base, _)| *base);
        let gone: Vec<usize> = first.into_iter().chain(v.views.range(at.saturating_add(1)..end).map(|(base, _)| *base)).collect();
        for base in gone {
            if let Some(&(bytes, section, offset)) = v.views.get(&base) {
                forget_aliases(&v, base, bytes, section, offset, &mut forget_pages);
            }
            let Some((bytes, section, offset)) = v.views.remove(&base) else {
                continue;
            };
            shown_bits_note_remove(base, bytes);
            for k in 0..bytes.div_ceil(K64) {
                let key = (section, offset + (k * K64) as u64);
                if let Some(pages) = v.pages.get_mut(&key) {
                    let page = base + k * K64;
                    let before = pages.len();
                    pages.remove_value(page);
                    let after = pages.len();
                    if after == 0 {
                        v.pages.remove(&key);
                    }
                    v.pages_twice = v.pages_twice.saturating_sub(usize::from(before >= 2 && after < 2));
                }
            }
        }
        sync_shown_view_count(&v);
    }
    if !forget_pages.is_empty() {
        forget_pages.sort_unstable();
        forget_pages.dedup();
        crate::soft::quiet_lost_if_soft(&forget_pages);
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
    if start >= end || most < 2 || SHOWN_VIEW_COUNT.load(Ordering::Acquire) == 0 {
        return Vec::new();
    }
    let first_page = start / K64;
    let end_page = end.div_ceil(K64);
    if SHOWN_SUBPAGE_VIEWS.load(Ordering::Acquire) == 0 && end_page <= SHOWN_MAX_PAGES {
        let mut out = Vec::new();
        let mut all_known = true;
        'words: for word_idx in first_page / 64..end_page.div_ceil(64) {
            let Some(word) = shown_word_lockfree(word_idx) else {
                all_known = false;
                break;
            };
            let bit_lo = first_page.saturating_sub(word_idx * 64);
            let bit_hi = (end_page - word_idx * 64).min(64);
            let mask = if bit_hi - bit_lo == 64 {
                u64::MAX
            } else {
                ((1u64 << (bit_hi - bit_lo)) - 1) << bit_lo
            };
            let mut bits = word & mask;
            while bits != 0 {
                let bit = bits.trailing_zeros() as usize;
                bits &= bits - 1;
                let page = (word_idx * 64 + bit) * K64;
                match alias_known(page) {
                    Some(Alias::Alone) => {}
                    Some(Alias::One(other)) => {
                        if 2 <= most {
                            out.push((page, vec![other]));
                        }
                    }
                    Some(Alias::Two(a, b)) => {
                        if 3 <= most {
                            out.push((page, vec![a, b]));
                        }
                    }
                    Some(Alias::Many) | None => {
                        all_known = false;
                        break 'words;
                    }
                }
            }
        }
        if all_known {
            return out;
        }
    }
    let _prio = HighPriorityGuard::enter();
    shown_elsewhere_up_to_locked(&views(), start, end, most)
}

fn shown_elsewhere_up_to_locked(v: &Views, start: usize, end: usize, most: usize) -> Vec<(usize, Vec<usize>)> {
    let mut out = Vec::new();
    if start >= end || v.pages_twice == 0 {
        return out;
    }
    let first = v.views.range(..=start).next_back().filter(|(base, view)| *base + view.0 > start).map(|(base, _)| *base);
    for (&base, &(bytes, section, offset)) in v.views.range(first.unwrap_or(start)..end) {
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
    let v = views();
    if start >= end || v.pages_twice == 0 {
        return;
    }
    let first = v.views.range(..=start).next_back().filter(|(base, view)| *base + view.0 > start).map(|(base, _)| *base);
    for (&base, &(bytes, section, offset)) in v.views.range(first.unwrap_or(start)..end) {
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

/// Batched [`shown_elsewhere_up_to`] returning all peer 64 KiB-aligned addresses
/// across `runs` (`(at, bytes)`) under a single `VIEWS` read lock.
pub(crate) fn shown_elsewhere_batch(runs: &[(usize, usize)]) -> Vec<usize> {
    if runs.is_empty() {
        return Vec::new();
    }
    let v = views();
    if v.pages_twice == 0 {
        return Vec::new();
    }
    let mut out = Vec::new();
    for &(start, len) in runs {
        if len == 0 {
            continue;
        }
        let end = start.saturating_add(len);
        let first = v.views.range(..=start).next_back().filter(|(base, view)| *base + view.0 > start).map(|(base, _)| *base);
        for (&base, &(bytes, section, offset)) in v.views.range(first.unwrap_or(start)..end) {
            let from = start.max(base) & !(K64 - 1);
            for page in (from..end.min(base + bytes)).step_by(K64) {
                let Some(shown) = v.pages.get(&(section, offset + (page - base) as u64)) else {
                    continue;
                };
                if shown.len() >= 2 {
                    out.extend(shown.iter().copied().filter(|&at| at != page));
                }
            }
        }
    }
    out
}

/// The other addresses of a 64 KiB page, as [`alias_of`] answers.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Alias {
    /// Shown at no other address (or not a view at all).
    Alone,
    /// Shown at one other address.
    One(usize),
    /// Shown at two other addresses.
    Two(usize, usize),
    /// Shown at three or more: ask [`pages_of`].
    Many,
}

/// What [`alias_of`] found of each 64 KiB page, by page number: 0 not known,
/// 1 [`Alias::Alone`], 2 [`Alias::Many`], else tagged [`Alias::One`] or
/// [`Alias::Two`]. Kept by pieces of 4 GiB made when first needed and never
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
        let mut ptr = place.load(Ordering::Acquire);
        if ptr.is_null() {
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
            ptr = match place.compare_exchange(std::ptr::null_mut(), piece, Ordering::AcqRel, Ordering::Acquire) {
                Ok(_) => piece,
                Err(existing) => {
                    // SAFETY: made just now; another thread's is there.
                    drop(unsafe { Box::from_raw(piece) });
                    existing
                }
            };
        }
        // SAFETY: a piece made above or by another thread, never freed.
        unsafe { ptr.as_ref() }.map(|piece| &piece[page % ALIAS_IN_PIECE])
    }
}

static ALIASES: AliasSlots = AliasSlots([const { std::sync::atomic::AtomicPtr::new(std::ptr::null_mut()) }; ALIAS_PIECES]);

const SHOWN_WORDS_IN_PIECE: usize = 1024;
const SHOWN_PAGES_IN_PIECE: usize = SHOWN_WORDS_IN_PIECE * 64;
const SHOWN_PIECES: usize = 1 << 15;
const SHOWN_MAX_PAGES: usize = SHOWN_PIECES * SHOWN_PAGES_IN_PIECE;
type ShownPiece = [AtomicU64; SHOWN_WORDS_IN_PIECE];

/// Lock-free 1-bit-per-64-KiB-page membership bitmap over `inplace::VIEWS`
/// (128 TiB sparse two-level table matching `ALIASES`), allowing hot readers
/// (`shown_bytes`, `is_block_shown`, `cover` miss fast path) to avoid `VIEWS.read()`.
struct ShownBits([AtomicPtr<ShownPiece>; SHOWN_PIECES]);

impl ShownBits {
    #[inline]
    fn word(&self, word_idx: usize, make: bool) -> Option<&AtomicU64> {
        let piece_idx = word_idx / SHOWN_WORDS_IN_PIECE;
        let place = self.0.get(piece_idx)?;
        if place.load(Ordering::Acquire).is_null() {
            if !make {
                return None;
            }
            let piece: Box<ShownPiece> = (0..SHOWN_WORDS_IN_PIECE)
                .map(|_| AtomicU64::new(0))
                .collect::<Vec<_>>()
                .into_boxed_slice()
                .try_into()
                .ok()?;
            let piece = Box::into_raw(piece);
            if place.compare_exchange(std::ptr::null_mut(), piece, Ordering::AcqRel, Ordering::Acquire).is_err() {
                // SAFETY: newly allocated piece lost race; another thread initialized `place`.
                drop(unsafe { Box::from_raw(piece) });
            }
        }
        // SAFETY: `place` points to a leaked `ShownPiece` never freed for process lifetime.
        unsafe { place.load(Ordering::Acquire).as_ref() }.map(|p| &p[word_idx % SHOWN_WORDS_IN_PIECE])
    }

    fn set_page_range(&self, first_page: usize, end_page: usize, set: bool) {
        if first_page >= end_page || end_page > SHOWN_MAX_PAGES {
            return;
        }
        let mut page = first_page;
        while page < end_page {
            let word_idx = page / 64;
            let bit_lo = page % 64;
            let word_end_page = (word_idx + 1) * 64;
            let bit_hi = end_page.min(word_end_page) - word_idx * 64;
            let count = bit_hi - bit_lo;
            let mask = if count == 64 {
                u64::MAX
            } else {
                ((1u64 << count) - 1) << bit_lo
            };
            if let Some(word) = self.word(word_idx, set) {
                if set {
                    word.fetch_or(mask, Ordering::Release);
                } else {
                    word.fetch_and(!mask, Ordering::Release);
                }
            }
            page = (word_idx + 1) * 64;
        }
    }

    #[inline]
    fn is_page_set(&self, page: usize) -> bool {
        if page >= SHOWN_MAX_PAGES {
            return false;
        }
        let Some(word) = self.word(page / 64, false) else {
            return false;
        };
        (word.load(Ordering::Acquire) & (1u64 << (page % 64))) != 0
    }

    fn count_pages_set(&self, first_page: usize, end_page: usize) -> u64 {
        if first_page >= end_page || end_page > SHOWN_MAX_PAGES {
            return 0;
        }
        let mut total = 0u64;
        let mut page = first_page;
        while page < end_page {
            let word_idx = page / 64;
            let bit_lo = page % 64;
            let word_end_page = (word_idx + 1) * 64;
            let bit_hi = end_page.min(word_end_page) - word_idx * 64;
            if let Some(word) = self.word(word_idx, false) {
                let count = bit_hi - bit_lo;
                let mask = if count == 64 {
                    u64::MAX
                } else {
                    ((1u64 << count) - 1) << bit_lo
                };
                total += u64::from((word.load(Ordering::Acquire) & mask).count_ones());
                page = (word_idx + 1) * 64;
            } else {
                // Jump over the entire unallocated 4 GiB piece when `word` is absent.
                let piece_idx = word_idx / SHOWN_WORDS_IN_PIECE;
                page = (piece_idx + 1) * SHOWN_PAGES_IN_PIECE;
            }
        }
        total
    }
}

static SHOWN_BITS: ShownBits = ShownBits([const { AtomicPtr::new(std::ptr::null_mut()) }; SHOWN_PIECES]);
static SHOWN_STARTS: ShownBits = ShownBits([const { AtomicPtr::new(std::ptr::null_mut()) }; SHOWN_PIECES]);

struct ShownWordAccum {
    bits: &'static ShownBits,
    set: bool,
    cur_word: usize,
    mask: u64,
}

impl ShownWordAccum {
    fn new(bits: &'static ShownBits, set: bool) -> Self {
        Self { bits, set, cur_word: usize::MAX, mask: 0 }
    }

    fn flush(&mut self) {
        if self.mask != 0 {
            if let Some(word) = self.bits.word(self.cur_word, self.set) {
                if self.set {
                    word.fetch_or(self.mask, Ordering::Release);
                } else {
                    word.fetch_and(!self.mask, Ordering::Release);
                }
            }
            self.mask = 0;
        }
    }

    fn push_page_range(&mut self, first_page: usize, end_page: usize) {
        if first_page >= end_page || end_page > SHOWN_MAX_PAGES {
            return;
        }
        let mut page = first_page;
        while page < end_page {
            let word_idx = page / 64;
            if self.cur_word != word_idx {
                self.flush();
                self.cur_word = word_idx;
            }
            let bit_lo = page % 64;
            let word_end_page = (word_idx + 1) * 64;
            let bit_hi = end_page.min(word_end_page) - word_idx * 64;
            let count = bit_hi - bit_lo;
            let mask = if count == 64 { u64::MAX } else { ((1u64 << count) - 1) << bit_lo };
            self.mask |= mask;
            page = word_end_page;
        }
    }
}
static SHOWN_SUBPAGE_VIEWS: AtomicUsize = AtomicUsize::new(0);
static SHOWN_VIEW_COUNT: AtomicUsize = AtomicUsize::new(0);

#[inline]
fn is_k64_trackable(base: usize, len: usize) -> bool {
    len > 0 && base.is_multiple_of(K64) && len.is_multiple_of(K64) && base.saturating_add(len) / K64 <= SHOWN_MAX_PAGES
}

#[inline]
fn shown_bits_note_insert(base: usize, len: usize) {
    if is_k64_trackable(base, len) {
        let first = base / K64;
        let end = (base + len) / K64;
        SHOWN_BITS.set_page_range(first, end, true);
        SHOWN_STARTS.set_page_range(first, first + 1, true);
        if first + 1 < end {
            SHOWN_STARTS.set_page_range(first + 1, end, false);
        }
    } else {
        SHOWN_SUBPAGE_VIEWS.fetch_add(1, Ordering::Release);
    }
}

#[inline]
fn shown_bits_note_remove(base: usize, len: usize) {
    if is_k64_trackable(base, len) {
        let first = base / K64;
        let end = (base + len) / K64;
        SHOWN_BITS.set_page_range(first, end, false);
        SHOWN_STARTS.set_page_range(first, end, false);
    } else {
        SHOWN_SUBPAGE_VIEWS.fetch_sub(1, Ordering::Release);
    }
}

#[inline]
fn sync_shown_view_count(v: &Views) {
    SHOWN_VIEW_COUNT.store(v.views.len(), Ordering::Release);
}

/// Lock-free check of whether 64 KiB `block` is unshown (`Some(true)`), shown
/// (`Some(false)`), or unknown (`None` when subpage views exist or no views
/// are registered or `block >= SHOWN_MAX_PAGES`).
#[inline]
pub(crate) fn is_block_unshown_lockfree(block: usize) -> Option<bool> {
    if SHOWN_SUBPAGE_VIEWS.load(Ordering::Acquire) == 0
        && SHOWN_VIEW_COUNT.load(Ordering::Acquire) > 0
        && block < SHOWN_MAX_PAGES
    {
        Some(!SHOWN_BITS.is_page_set(block))
    } else {
        None
    }
}

/// Lock-free 64-block word lookup over `SHOWN_BITS` (`None` when subpage views
/// exist, no views are registered, or `word_idx` exceeds `SHOWN_MAX_PAGES / 64`).
#[inline]
pub(crate) fn shown_word_lockfree(word_idx: usize) -> Option<u64> {
    if SHOWN_SUBPAGE_VIEWS.load(Ordering::Acquire) == 0
        && SHOWN_VIEW_COUNT.load(Ordering::Acquire) > 0
        && word_idx < SHOWN_MAX_PAGES / 64
    {
        Some(SHOWN_BITS.word(word_idx, false).map_or(0, |w| w.load(Ordering::Acquire)))
    } else {
        None
    }
}

/// Lock-free check of whether 64 KiB `block` falls in any registered view
/// (returns `true` when no views are registered at all, matching
/// [`split_block_runs_by_views_annotated`]).
pub(crate) fn is_block_shown(block: usize) -> bool {
    if SHOWN_VIEW_COUNT.load(Ordering::Acquire) == 0 {
        return true;
    }
    if SHOWN_SUBPAGE_VIEWS.load(Ordering::Acquire) == 0 && block < SHOWN_MAX_PAGES {
        return SHOWN_BITS.is_page_set(block);
    }
    let addr = block * K64;
    let v = views();
    if v.views.is_empty() {
        return true;
    }
    v.views
        .range(..=addr)
        .next_back()
        .is_some_and(|(&base, &(bytes, _, _))| addr < base.saturating_add(bytes))
}

/// The census changes for the view `[base, base + bytes)` of `section` from
/// `offset` (mapped or unmapped; called holding [`VIEWS`] alone): the
/// entries of [`ALIASES`] of every address that shows one of its physical
/// pages, its own included, are forgotten.
fn forget_aliases(
    v: &Views,
    base: usize,
    bytes: usize,
    section: usize,
    offset: u64,
    forget_pages: &mut Vec<usize>,
) {
    use std::sync::atomic::Ordering;
    let mut forget = |at: usize| {
        let page = at / K64;
        if let Some(slot) = ALIASES.slot(page, false) {
            slot.store(0, Ordering::Release);
        }
        forget_pages.push(page);
    };
    for k in 0..bytes.div_ceil(K64) {
        forget(base + k * K64);
        if let Some(shown) = v.pages.get(&(section, offset + (k * K64) as u64)) {
            shown.iter().copied().for_each(&mut forget);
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
    let Some(slot) = ALIASES.slot(page / K64, true) else {
        return Alias::Many;
    };
    let known = slot.load(Ordering::Acquire);
    if let Some(decoded) = decode_alias_code(known) {
        return decoded;
    }
    let v = views();
    let found = alias_code_for_page(&v, page);
    // (Holding the census shared: a change of it clears the entry after.)
    let _ = slot.compare_exchange(0, found, Ordering::AcqRel, Ordering::Acquire);
    drop(v);
    decode_alias_code(found).unwrap_or(Alias::Many)
}

/// What [`alias_of`] would say of `page`, if it is known with no lock.
pub(crate) fn alias_known(page: usize) -> Option<Alias> {
    let slot = ALIASES.slot(page / K64, false)?;
    decode_alias_code(slot.load(std::sync::atomic::Ordering::Acquire))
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
    v.pages.get(&(section, offset + within as u64)).map(SmallAddrs::to_vec).unwrap_or_default()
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
#[derive(Clone, Copy)]
pub(crate) struct KeyPeerScan {
    pub(crate) peer_count: usize,
    pub(crate) first_addr: usize,
    pub(crate) all_guarded: bool,
    pub(crate) only_unguarded: Option<usize>,
    pub(crate) non_soft: [usize; 16],
    pub(crate) non_soft_len: u8,
    pub(crate) non_soft_overflow: bool,
}

pub(crate) struct ViewsCursor {
    guard: std::sync::RwLockReadGuard<'static, Views>,
    cached: Option<(usize, usize, usize, u64)>,
    gen_stamp: u64,
}

impl ViewsCursor {
    pub(crate) fn open() -> Self {
        let guard = views();
        let gen_stamp = VIEWS_GEN.load(Ordering::Acquire);
        Self { guard, cached: None, gen_stamp }
    }

    pub(crate) fn views_gen(&self) -> u64 {
        self.gen_stamp
    }

    pub(crate) fn phys_key(&mut self, page: usize) -> Option<(usize, u64)> {
        if let Some((base, bytes, section, offset)) = self.cached
            && page >= base
            && page - base < bytes
            && (page - base).is_multiple_of(K64)
        {
            Some((section, offset + (page - base) as u64))
        } else {
            let (&base, &(bytes, section, offset)) = self.guard.views.range(..=page).next_back()?;
            let within = page.wrapping_sub(base);
            if within >= bytes || !within.is_multiple_of(K64) {
                return None;
            }
            self.cached = Some((base, bytes, section, offset));
            Some((section, offset + within as u64))
        }
    }

    pub(crate) fn peers_for_key(&self, key: (usize, u64), out: &mut Vec<usize>) {
        if let Some(shown) = self.guard.pages.get(&key) {
            out.extend(shown.iter().copied());
        }
    }

    /// Scans `key`'s peer addresses zero-copy using `pred`, returning
    /// `KeyPeerScan` (peer count, guard summary, plus up to 16 non-soft peer
    /// addresses for O(1) `note_quiet` verification).
    pub(crate) fn scan_key_peers_detailed(
        &self,
        key: (usize, u64),
        mut pred: impl FnMut(usize) -> bool,
    ) -> KeyPeerScan {
        let Some(shown) = self.guard.pages.get(&key) else {
            return KeyPeerScan {
                peer_count: 0,
                first_addr: 0,
                all_guarded: true,
                only_unguarded: None,
                non_soft: [0; 16],
                non_soft_len: 0,
                non_soft_overflow: false,
            };
        };
        let count = shown.len();
        if count == 0 {
            return KeyPeerScan {
                peer_count: 0,
                first_addr: 0,
                all_guarded: true,
                only_unguarded: None,
                non_soft: [0; 16],
                non_soft_len: 0,
                non_soft_overflow: false,
            };
        }
        let first_addr = shown.first_addr();
        let mut failed_count = 0u8;
        let mut only_failed = None;
        let mut non_soft = [0usize; 16];
        let mut non_soft_len = 0u8;
        let mut non_soft_overflow = false;
        let mut early_stopped = false;
        for &addr in shown.iter() {
            if !pred(addr) {
                failed_count += 1;
                if failed_count == 1 {
                    only_failed = Some(addr);
                } else {
                    only_failed = None;
                    early_stopped = true;
                    break;
                }
            }
            if !crate::soft::any(addr, addr + K64) {
                if usize::from(non_soft_len) < non_soft.len() {
                    non_soft[usize::from(non_soft_len)] = addr;
                    non_soft_len += 1;
                } else {
                    non_soft_overflow = true;
                }
            }
        }
        if early_stopped {
            non_soft_overflow = true;
        }
        KeyPeerScan {
            peer_count: count,
            first_addr,
            all_guarded: failed_count == 0,
            only_unguarded: only_failed,
            non_soft,
            non_soft_len,
            non_soft_overflow,
        }
    }

    /// Scans `key`'s peer addresses zero-copy using `pred`, returning
    /// `(peer_count, first_addr, all_matched, only_failed)`.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn scan_key_peers(
        &self,
        key: (usize, u64),
        mut pred: impl FnMut(usize) -> bool,
    ) -> (usize, usize, bool, Option<usize>) {
        let Some(shown) = self.guard.pages.get(&key) else {
            return (0, 0, true, None);
        };
        let count = shown.len();
        if count == 0 {
            return (0, 0, true, None);
        }
        let first_addr = shown.first_addr();
        let mut failed_count = 0u8;
        let mut only_failed = None;
        for &addr in shown.iter() {
            if !pred(addr) {
                failed_count += 1;
                if failed_count == 1 {
                    only_failed = Some(addr);
                } else {
                    only_failed = None;
                    break;
                }
            }
        }
        (count, first_addr, failed_count == 0, only_failed)
    }

    /// Zero-allocation check that `key` has at least one peer other than
    /// `self_page` and every such peer satisfies `pred`.
    pub(crate) fn all_other_peers_match(
        &self,
        key: (usize, u64),
        self_page: usize,
        mut pred: impl FnMut(usize) -> bool,
    ) -> bool {
        let Some(shown) = self.guard.pages.get(&key) else {
            return false;
        };
        let mut any_other = false;
        for addr in shown.iter().copied().filter(|&o| o != self_page) {
            any_other = true;
            if !pred(addr) {
                return false;
            }
        }
        any_other
    }
}

pub(crate) fn views_of_page_checked(
    at: usize,
    section: usize,
    offset: u64,
) -> (Vec<(usize, usize)>, bool) {
    let page = at & !(K64 - 1);
    match alias_known(page) {
        Some(Alias::Alone) => (vec![(page, K64)], false),
        Some(Alias::One(other)) => {
            let other = other & !(K64 - 1);
            if other == page {
                (vec![(page, K64)], false)
            } else if page < other {
                if page + K64 == other {
                    (vec![(page, 2 * K64)], false)
                } else {
                    (vec![(page, K64), (other, K64)], false)
                }
            } else if other + K64 == page {
                (vec![(other, 2 * K64)], false)
            } else {
                (vec![(other, K64), (page, K64)], false)
            }
        }
        Some(Alias::Two(a, b)) => {
            let mut pages = [page, a & !(K64 - 1), b & !(K64 - 1)];
            pages.sort_unstable();
            let mut runs: Vec<(usize, usize)> = Vec::with_capacity(3);
            for p in pages {
                match runs.last_mut() {
                    Some((first, bytes)) if *first + *bytes == p => *bytes += K64,
                    Some((first, bytes)) if *first + *bytes > p => {}
                    _ => runs.push((p, K64)),
                }
            }
            (runs, false)
        }
        Some(Alias::Many) | None => views_of_section_checked(section, offset, K64),
    }
}

/// The title views that show any of the physical bytes `[offset, offset +
/// len)` of `section`, as `(address, bytes)` ranges in address order (skipping
/// pages shown in very many views `> MANY_VIEWS`), also returning whether any
/// page exceeded `MANY_VIEWS` so callers can invoke the uncapped fallback.
pub(crate) fn views_of_section_checked(
    section: usize,
    offset: u64,
    len: usize,
) -> (Vec<(usize, usize)>, bool) {
    if len == 0 {
        return (Vec::new(), false);
    }
    let v = views();
    let end = offset.saturating_add(len as u64);
    let mut pages: Vec<usize> = Vec::new();
    let mut exceeded_many_views = false;
    let mut at = offset - offset % K64 as u64;
    while at < end {
        if let Some(shown) = v.pages.get(&(section, at)) {
            if shown.len() <= crate::watch::MANY_VIEWS {
                pages.extend(shown.iter().copied());
            } else {
                exceeded_many_views = true;
            }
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
    (runs, exceeded_many_views)
}

/// How many bytes of `[at, at + len)` views of physical pages show; `None`
/// if no view touches it (nothing is mapped there, or memory of another
/// kind). The runtime's own record of what it mapped: no question to the
/// host.
pub(crate) fn shown_bytes(at: usize, len: usize) -> Option<u64> {
    if len == 0 || SHOWN_VIEW_COUNT.load(Ordering::Acquire) == 0 {
        return None;
    }
    let end = at.saturating_add(len);
    if SHOWN_SUBPAGE_VIEWS.load(Ordering::Acquire) == 0 && end.div_ceil(K64) <= SHOWN_MAX_PAGES {
        let first_page = at / K64;
        let last_page = (end - 1) / K64;
        let mut there = 0u64;
        if first_page == last_page {
            if SHOWN_BITS.is_page_set(first_page) {
                there = (end - at) as u64;
            }
        } else {
            let first_end = (first_page + 1) * K64;
            if SHOWN_BITS.is_page_set(first_page) {
                there += (first_end - at) as u64;
            }
            if first_page + 1 < last_page {
                there += SHOWN_BITS.count_pages_set(first_page + 1, last_page) * (K64 as u64);
            }
            let last_base = last_page * K64;
            if SHOWN_BITS.is_page_set(last_page) {
                there += (end - last_base) as u64;
            }
        }
        return (there > 0).then_some(there);
    }
    let v = views();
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
pub(crate) fn shown_runs(at: usize, len: usize) -> Vec<(usize, usize)> {
    if len == 0 || SHOWN_VIEW_COUNT.load(Ordering::Acquire) == 0 {
        return Vec::new();
    }
    let end = at.saturating_add(len);
    let first_page = at / K64;
    let end_page = end.div_ceil(K64);
    if SHOWN_SUBPAGE_VIEWS.load(Ordering::Acquire) == 0 && end_page <= SHOWN_MAX_PAGES {
        let mut runs: Vec<(usize, usize)> = Vec::new();
        let mut all_words = true;
        for word_idx in first_page / 64..end_page.div_ceil(64) {
            let Some(word) = shown_word_lockfree(word_idx) else {
                all_words = false;
                break;
            };
            let bit_lo = first_page.saturating_sub(word_idx * 64);
            let bit_hi = (end_page - word_idx * 64).min(64);
            let mask = if bit_hi - bit_lo == 64 {
                u64::MAX
            } else {
                ((1u64 << (bit_hi - bit_lo)) - 1) << bit_lo
            };
            let mut bits = word & mask;
            while bits != 0 {
                let bit = bits.trailing_zeros() as usize;
                let run_len = (!(bits >> bit)).trailing_zeros() as usize;
                let run_mask = if run_len == 64 {
                    u64::MAX
                } else {
                    ((1u64 << run_len) - 1) << bit
                };
                bits &= !run_mask;
                let from = (word_idx * 64 + bit).saturating_mul(K64).max(at);
                let to = (word_idx * 64 + bit + run_len).saturating_mul(K64).min(end);
                if from < to {
                    match runs.last_mut() {
                        Some((run, bytes)) if *run + *bytes == from => *bytes += to - from,
                        _ => runs.push((from, to - from)),
                    }
                }
            }
        }
        if all_words {
            return runs;
        }
    }
    let _prio = HighPriorityGuard::enter();
    shown_runs_locked(&views(), at, len)
}

fn shown_runs_locked(v: &Views, at: usize, len: usize) -> Vec<(usize, usize)> {
    let end = at.saturating_add(len);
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
    if SHOWN_VIEW_COUNT.load(Ordering::Acquire) == 0 {
        return Cover::None;
    }
    let end = at.saturating_add(len.max(1));
    if SHOWN_SUBPAGE_VIEWS.load(Ordering::Acquire) == 0
        && end.div_ceil(K64) <= SHOWN_MAX_PAGES
        && !SHOWN_BITS.is_page_set(at / K64)
    {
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
    let (section, offset, section_bytes) = {
        let v = views();
        let Cover::Run(section, offset) = cover_in(&v.views, at, len) else {
            return None;
        };
        if let Some(w) = v.whole.iter().find(|w| w.0 == section) {
            return (w.1 != 0).then(|| w.1 + offset as usize);
        }
        let &(_, bytes, _) = v.sections.iter().find(|s| s.0 == section)?;
        (section, offset, bytes)
    };
    // Map outside `VIEWS.write()` so a kernel VAD operation never blocks readers.
    // SAFETY: the whole of a section the runtime made; a view the title sees
    // is of it, so its handle is open.
    let mapped = unsafe { mem::MapViewOfFile(section as _, mem::FILE_MAP_WRITE, 0, 0, section_bytes as usize) };
    let mapped_addr = mapped.Value as usize;
    if mapped_addr == 0 {
        tracing::warn!(error = %std::io::Error::last_os_error(), "no view of the title's pages beside its own");
    }
    let mut duplicate = None;
    let base = {
        let mut v = views_mut();
        if let Some(w) = v.whole.iter().find(|w| w.0 == section) {
            if mapped_addr != 0 {
                duplicate = Some(mapped);
            }
            w.1
        } else {
            v.whole.push((section, mapped_addr));
            mapped_addr
        }
    };
    if let Some(dup) = duplicate {
        // SAFETY: duplicate mapping raced with another caller; drop it outside lock.
        unsafe { mem::UnmapViewOfFile(dup) };
    }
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
                if all.len() > shown.len() {
                    return None;
                }
                for (slot, &addr) in shown.iter_mut().zip(all.iter()) {
                    *slot = addr;
                }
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

    #[test]
    fn replace_soft_views_batch_coalesces_unmaps_peers_and_aliases() {
        let _one = crate::watch::one_test_at_a_time();
        let peer = 0x7_a000_0000usize;
        let old_a = 0x7_a100_0000usize;
        let old_b = 0x7_a200_0000usize;
        let new_a = 0x7_a300_0000usize;
        title_memory_view(peer, K64, 91, 0);
        title_memory_view(old_a, 2 * K64, 91, 0);
        title_memory_view(old_b, K64, 91, K64 as u64);

        // Prime `ALIASES` cache on `peer` and `old_a`.
        assert_eq!(alias_of(peer), Alias::One(old_a));
        assert_eq!(alias_of(old_a), Alias::One(peer));

        let (old_aliases, peer_runs) = replace_soft_views_batch(
            &[(old_a, K64), (old_b, K64)],
            &[(new_a, K64, 91, 0), (old_b, K64, 91, 2 * K64 as u64)],
        );
        // `old_a` (even though part of a 2-page old view) and `old_b` had old aliases `peer` and `old_a + K64`.
        assert!(old_aliases.contains(&peer), "old_aliases={old_aliases:#x?}");
        assert!(old_aliases.contains(&(old_a + K64)), "old_aliases={old_aliases:#x?}");
        // `new_a` shares physical offset 0 with `peer`, while `old_b`'s new offset 2*K64 has no peer.
        assert_eq!(peer_runs, vec![(peer, K64)]);
        // `old_a` unmaps only its first page; its surviving suffix `old_a + K64` pairs back down to `Alone`.
        assert_eq!(alias_of(peer), Alias::One(new_a));
        assert_eq!(alias_of(old_a + K64), Alias::Alone);
        assert_eq!(cover(old_a, K64), Cover::None);
        assert_eq!(cover(old_a + K64, K64), Cover::Run(91, K64 as u64));
        assert_eq!(cover(new_a, K64), Cover::Run(91, 0));
        assert_eq!(cover(old_b, K64), Cover::Run(91, 2 * K64 as u64));

        views_gone(peer, K64);
        views_gone(old_a + K64, K64);
        views_gone(new_a, K64);
        views_gone(old_b, K64);
    }

    #[test]
    fn replace_soft_views_batch_partial_unmap_preserves_prefix_and_suffix() {
        let _one = crate::watch::one_test_at_a_time();
        let base = 0x7_b100_0000usize;
        let alias = 0x7_b200_0000usize;
        title_memory_view(base, 4 * K64, 92, 0);
        // Alias the surviving suffix page so we verify `ALIASES` and `v.pages` remain intact.
        title_memory_view(alias, K64, 92, 3 * K64 as u64);
        assert_eq!(alias_of(base + 3 * K64), Alias::One(alias));
        assert_eq!(alias_of(alias), Alias::One(base + 3 * K64));

        // Partial unmap of the middle `[base + K64, base + 3*K64)` with no new items.
        let (old_aliases, peer_runs) = replace_soft_views_batch(&[(base + K64, 2 * K64)], &[]);
        assert!(old_aliases.is_empty());
        assert!(peer_runs.is_empty());

        // Prefix `[base, base + K64)` and suffix `[base + 3*K64, base + 4*K64)` stay intact.
        assert_eq!(cover(base, K64), Cover::Run(92, 0));
        assert_eq!(cover(base + K64, 2 * K64), Cover::None);
        assert_eq!(cover(base + 3 * K64, K64), Cover::Run(92, 3 * K64 as u64));
        assert_eq!(alias_of(base), Alias::Alone);
        assert_eq!(alias_of(base + 3 * K64), Alias::One(alias));
        assert_eq!(alias_of(alias), Alias::One(base + 3 * K64));

        views_gone(base, 4 * K64);
        views_gone(alias, K64);
    }

    #[test]
    fn replace_soft_views_batch_updates_aliases_on_unmap_and_remap() {
        let _one = crate::watch::one_test_at_a_time();
        let a = 0x7_c100_0000usize;
        let b = 0x7_c200_0000usize;
        let c = 0x7_c300_0000usize;
        replace_soft_views_batch(&[], &[(a, 2 * K64, 93, 0), (b, K64, 93, 0)]);
        assert_eq!(alias_of(a), Alias::One(b));
        assert_eq!(alias_of(b), Alias::One(a));
        assert_eq!(alias_of(a + K64), Alias::Alone);

        // Unmap `a`'s first page and map `c` onto `(93, 0)` in the same batch: `peer_runs` sees `b`.
        let (old_aliases, peer_runs) = replace_soft_views_batch(&[(a, K64)], &[(c, K64, 93, 0)]);
        assert!(old_aliases.contains(&b));
        assert_eq!(peer_runs, vec![(b, K64)]);
        assert_eq!(alias_of(b), Alias::One(c));
        assert_eq!(alias_of(c), Alias::One(b));
        assert_eq!(alias_of(a + K64), Alias::Alone);
        assert_eq!(cover(a + K64, K64), Cover::Run(93, K64 as u64));

        // Unmap `c` alone (`items.is_empty()` fast path): `b` returns to `Alias::Alone`.
        let (old_aliases, peer_runs) = replace_soft_views_batch(&[(c, K64)], &[]);
        assert_eq!(old_aliases, vec![b]);
        assert!(peer_runs.is_empty());
        assert_eq!(alias_of(b), Alias::Alone);

        views_gone(a, 2 * K64);
        views_gone(b, K64);
    }

    #[test]
    fn title_memory_freeing_batch_fast_rejects_outside_placed_bounds() {
        let _one = crate::watch::one_test_at_a_time();
        let saved_lo = INPLACE_LO.swap(u64::MAX, Ordering::SeqCst);
        let saved_hi = INPLACE_HI.swap(0, Ordering::SeqCst);
        let saved_c0 = STATS[0].load(Ordering::Relaxed);
        let saved_b0 = STATS[1].load(Ordering::Relaxed);
        let saved_c2 = STATS[2].load(Ordering::Relaxed);
        let saved_b2 = STATS[3].load(Ordering::Relaxed);
        let saved_g = STATS[7].load(Ordering::Relaxed);

        assert!(!overlaps_placed_bounds(0x187d_0000, K64));
        counted(false, 0x187d_0000, K64 as u64);
        assert!(!overlaps_placed_bounds(0x5_0000_0000, K64));
        assert!(!overlaps_placed_bounds(0x187d_0000 - K64, K64));
        assert!(!overlaps_placed_bounds(0x187d_0000 + K64, K64));
        assert!(overlaps_placed_bounds(0x187d_0000, K64));
        assert!(overlaps_placed_bounds(0x187d_0000 - 4096, K64));
        title_memory_freeing_batch(&[(0x5_0000_0000, K64), (0x6_0000_0000, 0), (0x187d_0000, K64)]);
        title_memory_freeing(0x5_0000_0000, K64);

        INPLACE_LO.store(saved_lo, Ordering::SeqCst);
        INPLACE_HI.store(saved_hi, Ordering::SeqCst);
        STATS[0].store(saved_c0, Ordering::Relaxed);
        STATS[1].store(saved_b0, Ordering::Relaxed);
        STATS[2].store(saved_c2, Ordering::Relaxed);
        STATS[3].store(saved_b2, Ordering::Relaxed);
        STATS[7].store(saved_g, Ordering::Relaxed);
    }

    #[test]
    fn replace_soft_views_batch_handles_many_views_bulk_removals_and_transitions() {
        let _one = crate::watch::one_test_at_a_time();
        let section = 94usize;
        let base_items: Vec<(usize, usize, usize, u64)> = (0..70).map(|i| (0x7_d000_0000usize + i * K64, K64, section, 0)).collect();
        replace_soft_views_batch(&[], &base_items);
        for &(addr, _, _, _) in &base_items {
            assert_eq!(alias_of(addr), Alias::Many);
        }

        // Remove 66 peers in bulk while keeping 4 -> surviving 4 remain Alias::Many.
        let unmap_66: Vec<(usize, usize)> = base_items[..66].iter().map(|&(a, _, _, _)| (a, K64)).collect();
        replace_soft_views_batch(&unmap_66, &[]);
        for &(addr, _, _, _) in &base_items[66..] {
            assert_eq!(alias_of(addr), Alias::Many);
        }

        // Remove one -> 3 remain -> transitions to Alias::Two (order-agnostic due to `swap_remove`).
        replace_soft_views_batch(&[(base_items[66].0, K64)], &[]);
        assert!(
            matches!(
                alias_of(base_items[67].0),
                Alias::Two(a, b) if (a == base_items[68].0 && b == base_items[69].0)
                    || (a == base_items[69].0 && b == base_items[68].0)
            ),
            "expected Two({:#x}, {:#x}), got {:?}",
            base_items[68].0,
            base_items[69].0,
            alias_of(base_items[67].0)
        );

        // Remove one -> 2 remain -> transitions to Alias::One.
        replace_soft_views_batch(&[(base_items[67].0, K64)], &[]);
        assert_eq!(alias_of(base_items[68].0), Alias::One(base_items[69].0));
        assert_eq!(alias_of(base_items[69].0), Alias::One(base_items[68].0));

        // Remove one -> 1 remains -> transitions to Alias::Alone.
        replace_soft_views_batch(&[(base_items[68].0, K64)], &[]);
        assert_eq!(alias_of(base_items[69].0), Alias::Alone);

        views_gone(base_items[69].0, K64);

        // Explicitly exercise 3-tier SmallAddrs > 80 Large promotion, O(M) bulk removal,
        // and <= 64 (MANY_VIEWS) -> Heap -> <= 2 -> Inline demotions.
        let mut sa = SmallAddrs::default();
        for k in 0..85usize {
            sa.push(0x4_0000_0000 + k * K64);
        }
        assert!(matches!(sa, SmallAddrs::Large(_)));
        assert_eq!(sa.len(), 85);
        let bulk: Vec<((usize, u64), usize)> = (66..85)
            .map(|k| ((0, 0), 0x4_0000_0000 + k * K64))
            .collect();
        sa.remove_sorted_pairs(&bulk);
        assert_eq!(sa.len(), 66);
        assert!(matches!(sa, SmallAddrs::Large(_)));
        let bulk2: Vec<((usize, u64), usize)> = (64..66)
            .map(|k| ((0, 0), 0x4_0000_0000 + k * K64))
            .collect();
        sa.remove_sorted_pairs(&bulk2);
        assert_eq!(sa.len(), 64);
        assert!(matches!(sa, SmallAddrs::Heap(_)));
        let bulk3: Vec<((usize, u64), usize)> = (2..64)
            .map(|k| ((0, 0), 0x4_0000_0000 + k * K64))
            .collect();
        sa.remove_sorted_pairs(&bulk3);
        assert_eq!(sa.len(), 2);
        assert!(matches!(sa, SmallAddrs::Inline(_, 2)));
    }

    #[test]
    fn views_cursor_zero_copy_peer_scans_handle_inline_heap_and_large() {
        let _one = crate::watch::one_test_at_a_time();
        let section = 97usize;
        let base_inline = 0x8_1000_0000usize;
        let base_heap = 0x8_2000_0000usize;
        let base_large = 0x8_3000_0000usize;

        let mut items = Vec::new();
        for i in 0..2usize {
            items.push((base_inline + i * K64, K64, section, 0));
        }
        for i in 0..5usize {
            items.push((base_heap + i * K64, K64, section, K64 as u64));
        }
        for i in 0..85usize {
            items.push((base_large + i * K64, K64, section, 2 * K64 as u64));
        }
        replace_soft_views_batch(&[], &items);

        {
            let mut cursor = ViewsCursor::open();
            let k_inline = cursor.phys_key(base_inline).unwrap();
            let k_heap = cursor.phys_key(base_heap).unwrap();
            let k_large = cursor.phys_key(base_large).unwrap();

            assert_eq!(cursor.scan_key_peers(k_inline, |_| true).0, 2);
            assert_eq!(cursor.scan_key_peers(k_heap, |_| true).0, 5);
            assert_eq!(cursor.scan_key_peers(k_large, |_| true).0, 85);

            // `scan_key_peers_detailed` records up to 16 non-soft peers and flags overflow above 16.
            let det_heap = cursor.scan_key_peers_detailed(k_heap, |_| true);
            assert_eq!(det_heap.peer_count, 5);
            assert_eq!(det_heap.non_soft_len, 5);
            assert!(!det_heap.non_soft_overflow);
            assert!(det_heap.all_guarded);

            let det_large = cursor.scan_key_peers_detailed(k_large, |_| true);
            assert_eq!(det_large.peer_count, 85);
            assert!(det_large.non_soft_overflow);

            // Exactly 1 mismatch -> `all_matched == false` and `only_failed == Some(target)`.
            let target_large = base_large + 17 * K64;
            let (cnt, _, all, only) = cursor.scan_key_peers(k_large, |a| a != target_large);
            assert_eq!(cnt, 85);
            assert!(!all);
            assert_eq!(only, Some(target_large));
            assert!(cursor.all_other_peers_match(k_large, target_large, |a| a != target_large));
            assert!(!cursor.all_other_peers_match(k_large, base_large, |a| a != target_large));

            // 2+ mismatches -> `only_failed == None`.
            let t2 = base_large + 3 * K64;
            let (_, _, all2, only2) = cursor.scan_key_peers(k_large, |a| a != target_large && a != t2);
            assert!(!all2);
            assert_eq!(only2, None);

            // Solo page cannot match any other peers.
            let k_missing = (section, 99 * K64 as u64);
            assert_eq!(cursor.scan_key_peers(k_missing, |_| true), (0, 0, true, None));
            assert!(!cursor.all_other_peers_match(k_missing, base_inline, |_| true));
        }

        let unmaps: Vec<(usize, usize)> = items.iter().map(|&(a, l, _, _)| (a, l)).collect();
        replace_soft_views_batch(&unmaps, &[]);
    }

    #[test]
    fn shown_bits_lock_free_queries_match_views_through_inserts_splits_and_unmaps() {
        let _one = crate::watch::one_test_at_a_time();
        let section = 98usize;
        let base = 0x8_4000_0000usize;
        let p0 = base / K64;
        let initially_empty = SHOWN_VIEW_COUNT.load(Ordering::Acquire) == 0;

        // Clean initial state with zero registered views at `base`.
        assert_eq!(shown_bytes(base, 4 * K64), None);
        assert_eq!(cover(base, 4 * K64), Cover::None);
        assert_eq!(is_block_shown(p0), initially_empty);

        // Insert a 6-page view [p0 .. p0 + 6).
        replace_soft_views_batch(&[], &[(base, 6 * K64, section, 0)]);
        assert_eq!(shown_bytes(base + 123, 2 * K64), Some(2 * K64 as u64));
        assert_eq!(shown_bytes(base + 5 * K64 + 100, 2 * K64), Some((K64 - 100) as u64));
        assert_eq!(shown_bytes(base + 6 * K64, K64), None);
        assert!(is_block_shown(p0));
        assert!(is_block_shown(p0 + 5));
        assert!(!is_block_shown(p0 + 6));
        assert_eq!(cover(base + K64, 2 * K64), Cover::Run(section, K64 as u64));
        assert_eq!(cover(base + 6 * K64, K64), Cover::None);

        let mut split = Vec::new();
        split_block_runs_by_views_annotated(&[(p0, p0 + 8)], &mut split);
        assert_eq!(split, vec![(p0, p0 + 6, true), (p0 + 6, p0 + 8, false)]);
        assert_eq!(
            split_block_range_by_views(p0, p0 + 8),
            vec![(p0, p0 + 6), (p0 + 6, p0 + 8)]
        );

        // Partial middle unmap splits into [p0, p0+2) and [p0+4, p0+6) without flickering fragments.
        replace_soft_views_batch(&[(base + 2 * K64, 2 * K64)], &[]);
        assert_eq!(shown_bytes(base, 6 * K64), Some(4 * K64 as u64));
        assert!(!is_block_shown(p0 + 2));
        assert!(!is_block_shown(p0 + 3));
        assert!(is_block_shown(p0 + 1));
        assert!(is_block_shown(p0 + 4));
        assert_eq!(cover(base + 2 * K64, K64), Cover::None);
        assert_eq!(cover(base + 4 * K64, 2 * K64), Cover::Run(section, 4 * K64 as u64));

        split_block_runs_by_views_annotated(&[(p0, p0 + 6)], &mut split);
        assert_eq!(
            split,
            vec![(p0, p0 + 2, true), (p0 + 2, p0 + 4, false), (p0 + 4, p0 + 6, true)]
        );
        assert_eq!(
            split_block_range_by_views(p0, p0 + 6),
            vec![(p0, p0 + 2), (p0 + 2, p0 + 4), (p0 + 4, p0 + 6)]
        );

        // Overwrite existing start key with shorter view, then test adjacent distinct VADs.
        title_memory_view(base, K64, section, 10 * K64 as u64);
        assert!(is_block_shown(p0));
        assert!(!is_block_shown(p0 + 1));
        views_gone(base, 6 * K64);
        assert_eq!(shown_bytes(base, 6 * K64), None);
        assert_eq!(cover(base, K64), Cover::None);
        assert_eq!(is_block_shown(p0), initially_empty);

        // Adjacent distinct 1-page mappings must preserve the VAD boundary in `split_block_runs_by_views_annotated`.
        title_memory_view(base, K64, section, 0);
        title_memory_view(base + K64, K64, section, K64 as u64);
        split_block_runs_by_views_annotated(&[(p0, p0 + 2)], &mut split);
        assert_eq!(split, vec![(p0, p0 + 1, true), (p0 + 1, p0 + 2, true)]);
        assert_eq!(
            split_block_range_by_views(p0, p0 + 2),
            vec![(p0, p0 + 1), (p0 + 1, p0 + 2)]
        );
        views_gone(base, 2 * K64);
        assert_eq!(shown_bytes(base, 2 * K64), None);
    }

    #[test]
    fn replace_soft_views_batch_inplace_same_va_and_partial_preserve_bitmaps_and_aliases() {
        let _one = crate::watch::one_test_at_a_time();
        let base = 0x7_e000_0000usize;
        let peer = 0x7_e100_0000usize;
        let sec_old = 95usize;
        let sec_new = 96usize;
        let sec_split = 97usize;
        let p0 = base / K64;

        // Register a peer view at `peer` for `sec_new` page 0, plus initial multi-page views at `base`.
        replace_soft_views_batch(
            &[],
            &[
                (peer, K64, sec_new, 0),
                (base, 3 * K64, sec_old, 0),
                (base + 3 * K64, 2 * K64, sec_split, 0),
            ],
        );
        assert!(SHOWN_STARTS.is_page_set(p0));
        assert!(!SHOWN_STARTS.is_page_set(p0 + 1));
        assert!(SHOWN_STARTS.is_page_set(p0 + 3));

        // Exact same-VA replacement of `[base, base + 3*K64)` (in-place update of `v.views`, keeps `SHOWN_BITS`/`SHOWN_STARTS` intact)
        // paired with a partial replacement on `[base + 3*K64, base + 4*K64)` (splits old `[p0+3, p0+5)` and marks `p0+4` as a new start).
        let (old_aliases, peer_runs) = replace_soft_views_batch(
            &[(base, 4 * K64)],
            &[
                (base, 3 * K64, sec_new, 0),
                (base + 3 * K64, K64, sec_new, 3 * K64 as u64),
            ],
        );
        assert!(old_aliases.is_empty());
        assert_eq!(peer_runs, vec![(peer, K64)]);
        assert_eq!(cover(base, 3 * K64), Cover::Run(sec_new, 0));
        assert_eq!(cover(base + 3 * K64, K64), Cover::Run(sec_new, 3 * K64 as u64));
        assert_eq!(cover(base + 4 * K64, K64), Cover::Run(sec_split, K64 as u64));
        assert!(SHOWN_BITS.is_page_set(p0));
        assert!(SHOWN_BITS.is_page_set(p0 + 2));
        assert!(SHOWN_STARTS.is_page_set(p0));
        assert!(!SHOWN_STARTS.is_page_set(p0 + 1));
        assert!(!SHOWN_STARTS.is_page_set(p0 + 2));
        assert!(SHOWN_STARTS.is_page_set(p0 + 3));
        assert!(SHOWN_STARTS.is_page_set(p0 + 4));
        assert_eq!(alias_of(base), Alias::One(peer));
        assert_eq!(alias_of(peer), Alias::One(base));
        assert_eq!(alias_of(base + K64), Alias::Alone);

        // Cleanup old mappings.
        views_gone(base, 5 * K64);
        views_gone(peer, K64);
        assert_eq!(shown_bytes(base, 5 * K64), None);
        assert_eq!(shown_bytes(peer, K64), None);
    }

    #[test]
    fn replace_soft_views_batch_inline_peer_aliases_across_counts_one_to_five_and_back() {
        let _one = crate::watch::one_test_at_a_time();
        let sec = 98usize;
        let p = [
            0x7_f000_0000usize,
            0x7_f010_0000usize,
            0x7_f020_0000usize,
            0x7_f030_0000usize,
            0x7_f040_0000usize,
        ];
        let assert_views_match = |addr: usize| {
            let (mut by_page, page_multi) = views_of_page_checked(addr, sec, 0);
            let (mut by_sec, sec_multi) = views_of_section_checked(sec, 0, K64);
            by_page.sort_unstable();
            by_sec.sort_unstable();
            assert_eq!(by_page, by_sec);
            assert_eq!(page_multi, sec_multi);
        };

        // 1 peer -> Alone
        replace_soft_views_batch(&[], &[(p[0], K64, sec, 0)]);
        assert_eq!(alias_of(p[0]), Alias::Alone);
        assert_views_match(p[0]);

        // 2 peers -> One
        replace_soft_views_batch(&[], &[(p[1], K64, sec, 0)]);
        assert_eq!(alias_of(p[0]), Alias::One(p[1]));
        assert_eq!(alias_of(p[1]), Alias::One(p[0]));
        assert_views_match(p[0]);

        // 3 peers -> Two
        replace_soft_views_batch(&[], &[(p[2], K64, sec, 0)]);
        assert!(
            matches!(
                alias_of(p[0]),
                Alias::Two(a, b) if (a == p[1] && b == p[2]) || (a == p[2] && b == p[1])
            ),
            "expected Two(p1, p2), got {:?}",
            alias_of(p[0])
        );
        assert_views_match(p[0]);

        // 4 -> 5 peers -> Many
        replace_soft_views_batch(&[], &[(p[3], K64, sec, 0)]);
        for addr in &p[..4] {
            assert_eq!(alias_of(*addr), Alias::Many);
        }
        assert_views_match(p[0]);

        replace_soft_views_batch(&[], &[(p[4], K64, sec, 0)]);
        for addr in &p {
            assert_eq!(alias_of(*addr), Alias::Many);
        }
        assert_views_match(p[0]);

        // 5 -> 3 peers -> Two
        replace_soft_views_batch(&[(p[3], K64), (p[4], K64)], &[]);
        assert!(
            matches!(
                alias_of(p[0]),
                Alias::Two(a, b) if (a == p[1] && b == p[2]) || (a == p[2] && b == p[1])
            ),
            "expected Two(p1, p2) after unmapping peers 3..5, got {:?}",
            alias_of(p[0])
        );
        assert_views_match(p[0]);

        // 3 -> 1 peer -> Alone
        replace_soft_views_batch(&[(p[1], K64), (p[2], K64)], &[]);
        assert_eq!(alias_of(p[0]), Alias::Alone);
        assert_views_match(p[0]);

        views_gone(p[0], K64);
    }

    #[test]
    fn replace_soft_views_batch_with_false_skips_old_aliases_and_bumps_views_gen() {
        let _one = crate::watch::one_test_at_a_time();
        let sec = 99usize;
        let a = 0x7_f100_0000usize;
        let b = 0x7_f110_0000usize;
        let c = 0x7_f120_0000usize;
        let g0 = ViewsCursor::open().views_gen();
        let (_, pr0) = replace_soft_views_batch_with(&[], &[(a, K64, sec, 0), (b, K64, sec, 0)], false);
        let g1 = ViewsCursor::open().views_gen();
        assert!(g1 > g0);
        assert_eq!(alias_of(a), Alias::One(b));
        assert_eq!(pr0, vec![(a, K64)]);

        let (old_aliases, pr1) = replace_soft_views_batch_with(&[(a, K64)], &[(c, K64, sec, 0)], false);
        let g2 = ViewsCursor::open().views_gen();
        assert!(g2 > g1);
        assert!(old_aliases.is_empty(), "collect_old_aliases=false must skip collecting old aliases");
        assert_eq!(alias_of(b), Alias::One(c));
        assert_eq!(alias_of(c), Alias::One(b));
        assert_eq!(pr1, vec![(b, K64)]);

        views_gone(b, K64);
        views_gone(c, K64);
    }

    #[test]
    fn shown_elsewhere_and_shown_runs_lockfree_match_views_oracle() {
        let _one = crate::watch::one_test_at_a_time();
        let sec = 101usize;
        let base = 0x7_f200_0000usize;
        let p_alone = base;
        let p_one_a = base + 2 * K64;
        let p_one_b = base + 10 * K64;
        let p_two_a = base + 4 * K64;
        let p_two_b = base + 11 * K64;
        let p_two_c = base + 12 * K64;
        let p_many_a = base + 6 * K64;
        let p_many_b = base + 13 * K64;
        let p_many_c = base + 14 * K64;
        let p_many_d = base + 15 * K64;

        replace_soft_views_batch(
            &[],
            &[
                (p_alone, K64, sec, 0),
                (p_one_a, K64, sec, K64 as u64),
                (p_one_b, K64, sec, K64 as u64),
                (p_two_a, K64, sec, (2 * K64) as u64),
                (p_two_b, K64, sec, (2 * K64) as u64),
                (p_two_c, K64, sec, (2 * K64) as u64),
                (p_many_a, K64, sec, (3 * K64) as u64),
                (p_many_b, K64, sec, (3 * K64) as u64),
                (p_many_c, K64, sec, (3 * K64) as u64),
                (p_many_d, K64, sec, (3 * K64) as u64),
                // Adjacent page for `shown_runs` coalescing.
                (base + 3 * K64, K64, sec, (4 * K64) as u64),
            ],
        );

        // Warm `ALIASES` slots on the non-Many pages, then test `most = 1, 2, 3` lock-free fast path.
        assert_eq!(alias_of(p_alone), Alias::Alone);
        assert_eq!(alias_of(p_one_a), Alias::One(p_one_b));
        assert!(matches!(alias_of(p_two_a), Alias::Two(_, _)));
        assert_eq!(alias_of(base + 3 * K64), Alias::Alone);

        for (q_start, q_end) in [
            (base + 128, base + 5 * K64 - 64),
            (base + K64, base + 5 * K64 + 100),
            (base + 7 * K64, base + 9 * K64),
        ] {
            for most in [1usize, 2, 3, usize::MAX] {
                let got = shown_elsewhere_up_to(q_start, q_end, most);
                let oracle = shown_elsewhere_up_to_locked(&views(), q_start, q_end, most);
                assert_eq!(got, oracle, "range {q_start:#x}..{q_end:#x} most={most}");
            }
        }
        // Range touching `Alias::Many` falls back safely and still matches oracle.
        let got_many = shown_elsewhere_up_to(base, base + 8 * K64, usize::MAX);
        let oracle_many = shown_elsewhere_up_to_locked(&views(), base, base + 8 * K64, usize::MAX);
        assert_eq!(got_many, oracle_many);

        for (r_at, r_len) in [
            (base + 128, 7 * K64 - 200),
            (base + 2 * K64, 3 * K64),
            (base + 7 * K64, 2 * K64),
            (base + 10 * K64 + 17, 6 * K64),
        ] {
            assert_eq!(
                shown_runs(r_at, r_len),
                shown_runs_locked(&views(), r_at, r_len),
                "shown_runs mismatch for {r_at:#x}+{r_len:#x}"
            );
        }

        views_gone(base, 16 * K64);
        assert!(shown_elsewhere_up_to(base, base + 16 * K64, usize::MAX).is_empty());
        assert!(shown_runs(base, 16 * K64).is_empty());
    }
}
