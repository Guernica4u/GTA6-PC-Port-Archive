//! Windows held tile by tile (`VICTORY_PAGE_WINDOWS=1`; off by default):
//! the page buffers of longroad `bb6d6ec` (themselves Darner's
//! `DARNER_PAGE_BUFFERS=3`, lab-darner `crates/darner-gpu/src/pagebuf.rs`),
//! ported onto this runtime's windows of title memory outside buffers.
//!
//! A window that would be one buffer in the PC's memory (`crate::shadow`
//! `loose`, after the windows the card maps and the ones with a side on the
//! card) takes all of its bytes there, though most of them are zeros the
//! title never wrote. Meant to be tried with a VRAM hog: on longroad's
//! RTX 5080 with 2.5 GB held, 287-470 windows were paged, 616-940 MB of
//! private bytes saved, average fps 16.3 -> 17.2-17.7.
//!
//! Such a window is a reserved buffer (`CreateReservedResource`): its whole
//! size and its address for shaders, and no memory. Its tiles come from a
//! pool of heaps in the PC's memory (64 MiB each, as [`crate::host`]'s
//! shared buffers: custom, write-back pages, L0), each with one buffer
//! placed over the whole heap and mapped by the CPU once, so the CPU writes
//! title bytes straight into a tile and shaders read the same memory through
//! the window's tile mapping:
//! - a refresh ([`Paged::write`], from `Shadow::copy`) writes into the tiles
//!   that have memory; a tile without it gets a tile of the pool only if the
//!   refresh's bytes for it are not all zeros (the rest of the new tile is
//!   made zeros: what the window held there before), and its mapping goes to
//!   the queue at once. The refresh runs before the submission whose lists
//!   read the bytes goes to the queue, so the mapping is ahead of them; a
//!   list sent earlier may see the new bytes, as it saw a shared buffer's
//!   that the CPU wrote for the next submission;
//! - a tile without memory reads zeros (tiled resources tier 2 and up; the
//!   switch does nothing below that), which is what the window holds there;
//! - nothing is unmapped while the window lives; its tiles go back to the
//!   pool when the buffer goes (held by the buffer itself, as Darner's:
//!   [`held`]), so not while a list in the air still reads through them;
//! - a window a shader write is declared for (`Shadow::writing`) is made
//!   whole first ([`Paged::make_whole`]): a heap of its own over all its
//!   tiles, mapped by the CPU, the bytes of the tiles it had copied in, the
//!   whole buffer mapped onto it on the queue. From then on its CPU side is
//!   one run of bytes, as any window's, for the snapshot, the compare and
//!   the copy back.
//!
//! Not done as in Darner: no tile on the card (its mode 4), no unmapping of
//! tiles whose bytes are zeros again (its mode 2: 54 `UpdateTileMappings` a
//! frame), and the pool's heaps are never given back to the system.
//!
//! Adapted for this tree: the environment names are `VICTORY_*`, the pool
//! is not counted by longroad's `two_queues` (that module does not exist
//! here), windows of memory only the GPU uses (`crate::watch::gpu_only`)
//! are not paged (their bytes never pass through `Shadow::copy`, so tiles
//! without memory would drop what shaders write there), and no heap is made
//! while the PC is critically short of commit (`crate::commit`'s line,
//! through [`crate::residency::critical_commit`]).
//!
//! DEBUG: `VICTORY_PAGE_WINDOWS_ALL=1` (every tile gets memory at once),
//! `VICTORY_PAGE_WINDOWS_KEEP=1` (tiles never go back), and
//! `VICTORY_PAGE_WINDOWS_MIN_KB` (the smallest window paged; 1 MiB).

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock};

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC;
use windows::core::Interface;

/// The card's tile.
pub(crate) const TILE: usize = 64 << 10;

/// Tiles in one heap of the pool (64 MiB).
const HEAP_TILES: u32 = 1024;
const HEAP_BYTES: u64 = HEAP_TILES as u64 * TILE as u64;

/// A tile of the window without one of the pool.
const NOWHERE: u32 = u32::MAX;

/// 0 windows alive; 1 the bytes they would take whole; 2 tiles of the pool
/// they hold now; 3 the pool's heaps' bytes; 4 tiles given in all; 5
/// `UpdateTileMappings` calls; 6 their microseconds; 7 windows made whole
/// alive; 8 their bytes; 9 windows made whole in all; 10 tiles that could not
/// be had (shaders read zeros there: 0 is expected); 11 windows that could
/// not be made this way.
pub(crate) static STATS: [AtomicU64; 12] = [const { AtomicU64::new(0) }; 12];

fn asked() -> bool {
    static ASKED: OnceLock<bool> = OnceLock::new();
    *ASKED.get_or_init(|| std::env::var_os("VICTORY_PAGE_WINDOWS").is_some_and(|v| v == "1"))
}

/// The smallest window held this way (`VICTORY_PAGE_WINDOWS_MIN_KB`; 1 MiB,
/// as Darner's `DARNER_PAGE_BUFFERS_MIN_KB`): a smaller one has few tiles to
/// leave without memory.
fn floor() -> u64 {
    static BYTES: OnceLock<u64> = OnceLock::new();
    *BYTES.get_or_init(|| {
        std::env::var("VICTORY_PAGE_WINDOWS_MIN_KB")
            .ok()
            .and_then(|v| v.trim().parse::<u64>().ok())
            .map_or(1 << 20, |kb| kb.max(64).saturating_mul(1024))
    })
}

/// Diagnostics (`VICTORY_PAGE_WINDOWS_ALL=1`; off): every tile of a window is
/// given memory of the pool when the window is made, zeros or not, so that a
/// window differs from a whole buffer only in being reserved and mapped tile
/// by tile. (To tell a fault of the tiles left without memory from one of the
/// way.)
fn all_tiles() -> bool {
    static ALL: OnceLock<bool> = OnceLock::new();
    *ALL.get_or_init(|| std::env::var_os("VICTORY_PAGE_WINDOWS_ALL").is_some_and(|v| v == "1"))
}

/// Diagnostics (`VICTORY_PAGE_WINDOWS_KEEP=1`; off): the tiles of a window
/// that goes are not given back to the pool (no tile is ever another
/// window's).
fn keep_tiles() -> bool {
    static KEEP: OnceLock<bool> = OnceLock::new();
    *KEEP.get_or_init(|| std::env::var_os("VICTORY_PAGE_WINDOWS_KEEP").is_some_and(|v| v == "1"))
}

/// The card's tiled resources tier.
pub(crate) fn tier(device: &ID3D12Device) -> i32 {
    let mut options = D3D12_FEATURE_DATA_D3D12_OPTIONS::default();
    // SAFETY: a plain query into a struct of its own size.
    let asked = unsafe {
        device.CheckFeatureSupport(
            D3D12_FEATURE_D3D12_OPTIONS,
            (&raw mut options).cast(),
            size_of_val(&options) as u32,
        )
    };
    if asked.is_ok() {
        options.TiledResourcesTier.0
    } else {
        0
    }
}

/// Whether windows are held this way: the switch, and a card whose tiles
/// without memory read zeros (tier 2 and up). Found once the host is there.
pub(crate) fn on() -> bool {
    if !asked() {
        return false;
    }
    static ON: OnceLock<bool> = OnceLock::new();
    let Some(host) = crate::host::host() else {
        return false;
    };
    *ON.get_or_init(|| {
        let tier = tier(&host.device);
        if tier >= 2 {
            tracing::info!(
                tier,
                floor_kb = floor() >> 10,
                all_tiles = all_tiles(),
                keep_tiles = keep_tiles(),
                "windows held tile by tile (VICTORY_PAGE_WINDOWS=1)"
            );
        } else {
            tracing::warn!(
                tier,
                "VICTORY_PAGE_WINDOWS=1 asked, but the card's tiled resources tier is under 2: windows stay whole"
            );
        }
        tier >= 2
    })
}

/// A heap of the pool: its tiles that are free, where the CPU sees its first
/// tile (through `_placed`, a buffer placed over the whole heap and mapped
/// once), and its device.
struct Heap {
    device: usize,
    heap: ID3D12Heap,
    cpu: usize,
    free: Vec<u32>,
    _placed: ID3D12Resource,
}

// SAFETY: D3D12 objects are free-threaded; the rest are plain numbers behind
// `POOL`'s lock.
unsafe impl Send for Heap {}

/// The pool's heaps, never removed (a tile is named by its heap's place here).
static POOL: Mutex<Vec<Heap>> = Mutex::new(Vec::new());

fn pack(place: usize, tile: u32) -> u32 {
    debug_assert!(tile < HEAP_TILES);
    (place as u32) << 10 | tile
}

fn unpack(at: u32) -> (usize, u32) {
    ((at >> 10) as usize, at & (HEAP_TILES - 1))
}

/// A heap of `bytes` in the PC's memory, as `Host::shared_buffer`'s, and a
/// buffer placed over all of it, mapped: where the CPU sees its first byte.
fn heap_in_pc(device: &ID3D12Device, bytes: u64) -> Option<(ID3D12Heap, ID3D12Resource, usize)> {
    let desc = D3D12_HEAP_DESC {
        SizeInBytes: bytes,
        Properties: D3D12_HEAP_PROPERTIES {
            Type: D3D12_HEAP_TYPE_CUSTOM,
            CPUPageProperty: D3D12_CPU_PAGE_PROPERTY_WRITE_BACK,
            MemoryPoolPreference: D3D12_MEMORY_POOL_L0,
            ..Default::default()
        },
        Alignment: 0,
        Flags: D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS,
    };
    let mut made: Option<ID3D12Heap> = None;
    // SAFETY: plain creation; the out pointer is ours.
    if let Err(e) = unsafe { device.CreateHeap::<ID3D12Heap>(&raw const desc, &raw mut made) } {
        tracing::warn!(error = %e, bytes, "page windows: no heap in the PC's memory");
        return None;
    }
    let heap = made?;
    let mut placed: Option<ID3D12Resource> = None;
    let mut data = std::ptr::null_mut();
    let desc = buffer_desc(bytes, D3D12_RESOURCE_FLAG_NONE);
    // SAFETY: a buffer over the whole of a live heap of that size, then its
    // mapping (a heap the CPU sees: custom, write-back pages).
    let mapped = unsafe {
        device
            .CreatePlacedResource(
                &heap,
                0,
                &raw const desc,
                D3D12_RESOURCE_STATE_COMMON,
                None,
                &mut placed,
            )
            .and_then(|()| {
                let b = placed.as_ref().ok_or_else(windows::core::Error::empty)?;
                b.Map(
                    0,
                    Some(&D3D12_RANGE { Begin: 0, End: 0 }),
                    Some(&mut data),
                )
            })
    };
    match mapped {
        Ok(()) if !data.is_null() => Some((heap, placed?, data as usize)),
        other => {
            tracing::warn!(
                error = ?other.err(),
                bytes,
                "page windows: no mapped buffer over a heap in the PC's memory"
            );
            None
        }
    }
}

fn buffer_desc(width: u64, flags: D3D12_RESOURCE_FLAGS) -> D3D12_RESOURCE_DESC {
    D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Width: width.max(1),
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        Flags: flags,
        ..Default::default()
    }
}

/// `count` tiles of the pool on `device` (packed, [`pack`]), from the heaps
/// there are and new ones; `None` (nothing taken) if a heap could not be made.
fn take(device: &ID3D12Device, count: usize) -> Option<Vec<u32>> {
    let key = device.as_raw() as usize;
    let mut pool = POOL.lock().unwrap_or_else(|e| e.into_inner());
    let mut got = Vec::with_capacity(count);
    for (place, heap) in pool.iter_mut().enumerate() {
        if heap.device != key {
            continue;
        }
        while got.len() < count
            && let Some(tile) = heap.free.pop()
        {
            got.push(pack(place, tile));
        }
        if got.len() == count {
            return Some(got);
        }
    }
    while got.len() < count {
        let Some((heap, placed, cpu)) = heap_in_pc(device, HEAP_BYTES) else {
            give_back_locked(&mut pool, &got);
            return None;
        };
        STATS[3].fetch_add(HEAP_BYTES, Ordering::Relaxed);
        // Popped from the end: tiles in order, so that runs of a window's
        // tiles are runs of the heap's.
        let mut free: Vec<u32> = (0..HEAP_TILES).rev().collect();
        let place = pool.len();
        while got.len() < count
            && let Some(tile) = free.pop()
        {
            got.push(pack(place, tile));
        }
        pool.push(Heap {
            device: key,
            heap,
            cpu,
            free,
            _placed: placed,
        });
    }
    Some(got)
}

fn give_back_locked(pool: &mut [Heap], tiles: &[u32]) {
    for &at in tiles {
        let (place, tile) = unpack(at);
        if let Some(heap) = pool.get_mut(place) {
            heap.free.push(tile);
        }
    }
}

/// Whether all of `bytes` are zeros.
pub(crate) fn zeros(bytes: &[u8]) -> bool {
    let (head, words, tail) = {
        // SAFETY: u64 has no invalid values; the parts cover `bytes`.
        unsafe { bytes.align_to::<u64>() }
    };
    head.iter().all(|&b| b == 0)
        && words.iter().all(|&w| w == 0)
        && tail.iter().all(|&b| b == 0)
}

// The window's tiles as the bookkeeping has them, and what a refresh writes:
// the pure part of this module, without a device (the tests below).

/// The first and last tile a byte range `[from, to)` of a window of `len`
/// bytes touches, and whether there is one at all.
pub(crate) fn tile_range(len: usize, from: usize, to: usize) -> Option<(usize, usize)> {
    if from >= to || from >= len {
        return None;
    }
    let to = to.min(len);
    Some((from / TILE, (to - 1) / TILE))
}

/// The bytes `[from, to)` of tile `tile` of a window of `len` bytes.
pub(crate) fn tile_span(len: usize, tile: usize, from: usize, to: usize) -> (usize, usize) {
    let a = tile * TILE;
    let b = ((tile + 1) * TILE).min(len);
    (from.max(a), to.min(b))
}

/// A refresh of `[from, to)` as the bookkeeping gives it: where the bytes go
/// into tiles that have memory (`copies`: the window's offset, this refresh's
/// first byte for it, bytes) and the tiles without memory whose bytes there
/// are not all zeros (which get a tile of the pool: `holes`).
#[cfg(test)]
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Plan {
    pub(crate) copies: Vec<(usize, usize, usize)>,
    pub(crate) holes: Vec<usize>,
}

/// The tiles of a window, pure: which tile of the pool each has ([`NOWHERE`]
/// for none) and where the CPU sees it there, and the whole window once a
/// shader write was declared for it. What the device side adds is the pool
/// and the mapping calls.
pub(crate) struct Pages {
    len: usize,
    at: Vec<u32>,
    cpu: Vec<usize>,
    /// Where the CPU sees the window once a shader write made it whole, and
    /// the bytes there.
    whole: Option<usize>,
}

impl Pages {
    fn new(len: usize) -> Pages {
        let tiles = len.div_ceil(TILE);
        Pages {
            len,
            at: vec![NOWHERE; tiles],
            cpu: vec![0; tiles],
            whole: None,
        }
    }

    /// Tiles in all.
    fn tiles(&self) -> usize {
        self.at.len()
    }

    /// Tiles given memory, now.
    #[cfg(test)]
    fn given(&self) -> usize {
        self.at.iter().filter(|&&at| at != NOWHERE).count()
    }

    /// The pool's tiles it holds, now.
    fn held(&self) -> Vec<u32> {
        self.at.iter().copied().filter(|&at| at != NOWHERE).collect()
    }

    /// Where the CPU sees the window once made whole (`None`: not made whole).
    fn whole(&self) -> Option<usize> {
        self.whole
    }

    /// The tiles without memory.
    fn holes(&self) -> Vec<usize> {
        (0..self.tiles())
            .filter(|&tile| self.cpu[tile] == 0)
            .collect()
    }

    /// What a refresh of `[from, to)` writes into the tiles that have memory:
    /// (where the CPU sees the refresh's first byte there, the refresh's first
    /// byte in the window, bytes).
    fn copies_in(&self, from: usize, to: usize) -> Vec<(usize, usize, usize)> {
        let mut copies = Vec::new();
        let Some((first, last)) = tile_range(self.len, from, to) else {
            return copies;
        };
        let to = to.min(self.len);
        for tile in first..=last {
            let (a, b) = tile_span(self.len, tile, from, to);
            if self.cpu[tile] != 0 {
                copies.push((self.cpu[tile] + (a - tile * TILE), a, b - a));
            }
        }
        copies
    }

    /// The tiles without memory that a refresh of `[from, to)` would write:
    /// (tile, the refresh's first byte of it in the window, bytes).
    fn holes_in(&self, from: usize, to: usize) -> Vec<(usize, usize, usize)> {
        let mut holes = Vec::new();
        let Some((first, last)) = tile_range(self.len, from, to) else {
            return holes;
        };
        let to = to.min(self.len);
        for tile in first..=last {
            let (a, b) = tile_span(self.len, tile, from, to);
            if self.cpu[tile] == 0 {
                holes.push((tile, a, b - a));
            }
        }
        holes
    }

    /// What a refresh of `[from, to)` writes: where in the tiles that have
    /// memory (the CPU's address is `self.cpu[tile] + (byte - tile's start)`),
    /// and the tiles without memory whose bytes here are not all zeros.
    /// `nonzero(the refresh's first byte of the tile, bytes)` answers whether
    /// those bytes are not all zeros.
    #[cfg(test)]
    fn plan(&self, from: usize, to: usize, mut nonzero: impl FnMut(usize, usize) -> bool) -> Plan {
        let mut plan = Plan {
            copies: self.copies_in(from, to),
            holes: Vec::new(),
        };
        for (tile, a, n) in self.holes_in(from, to) {
            if nonzero(a, n) {
                plan.holes.push(tile);
            }
        }
        plan
    }

    /// Marks `tiles` (the window's, each with a pooled tile and where the CPU
    /// sees it there) as given; `None` if one of them was given meanwhile (by
    /// another refresh): that one is left as it is.
    fn give(&mut self, tiles: &[(usize, u32, usize)]) -> Vec<(usize, u32, usize)> {
        let mut given = Vec::with_capacity(tiles.len());
        for &(tile, at, cpu) in tiles {
            if tile >= self.at.len() || self.at[tile] != NOWHERE {
                continue;
            }
            self.at[tile] = at;
            self.cpu[tile] = cpu;
            given.push((tile, at, cpu));
        }
        given
    }

    /// The window made whole: `cpu` where the CPU sees it. True if made now,
    /// false if it was already (or if it has no tiles).
    fn make_whole(&mut self, cpu: usize) -> bool {
        if self.whole.is_some() {
            return false;
        }
        self.whole = Some(cpu);
        true
    }
}

/// What a window held tile by tile has: by tile, the pool's tile it has (or
/// [`NOWHERE`]) and where the CPU sees it; and once made whole, its heap of
/// its own.
struct State {
    pages: Pages,
    /// The window made whole.
    whole: Option<Whole>,
}

/// The window made whole: a heap of its own over all of its tiles, over the
/// bytes the CPU sees there ([`Pages::whole`]).
struct Whole {
    _heap: ID3D12Heap,
    _placed: ID3D12Resource,
}

/// The tiles of one window held tile by tile.
pub(crate) struct Paged {
    /// The window's bytes, and its tiles.
    len: usize,
    /// Held shared while bytes go into the tiles, alone while the window is
    /// made whole.
    gate: RwLock<()>,
    state: Mutex<State>,
    /// The device its tiles are of.
    device: ID3D12Device,
}

// SAFETY: D3D12 objects are free-threaded; the CPU addresses are of heaps that
// live as long as the pool (or as `whole`), behind the locks.
unsafe impl Send for Paged {}
// SAFETY: as above.
unsafe impl Sync for Paged {}

impl Paged {
    /// Tiles given memory, now.
    #[cfg(test)]
    fn given(&self) -> usize {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .pages
            .at
            .iter()
            .filter(|&&at| at != NOWHERE)
            .count()
    }

    /// Whether it was made whole.
    #[cfg(test)]
    fn is_whole(&self) -> bool {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .pages
            .whole()
            .is_some()
    }

    /// [`Paged::write_on`] with the host's device and queue.
    pub(crate) fn write(&self, buffer: &ID3D12Resource, from: usize, to: usize, title: usize) {
        if let Some(host) = crate::host::host() {
            self.write_on(host.queue(), buffer, from, to, title);
        }
    }

    /// Puts the title bytes at `title` into the window's bytes `[from, to)`:
    /// straight into the tiles that have memory (or into the whole window's
    /// run); a tile without memory gets a tile of the pool only if the bytes
    /// for it are not all zeros, mapped on `queue` before this returns.
    /// Returns the tiles given memory.
    pub(crate) fn write_on(
        &self,
        queue: &ID3D12CommandQueue,
        buffer: &ID3D12Resource,
        from: usize,
        to: usize,
        title: usize,
    ) -> usize {
        thread_local! {
            /// Title bytes for a tile without memory, as read.
            static SCRATCH: std::cell::RefCell<Vec<u8>> = const { std::cell::RefCell::new(Vec::new()) };
        }
        let to = to.min(self.len);
        if from >= to {
            return 0;
        }
        let _gate = self.gate.read().unwrap_or_else(|e| e.into_inner());
        let source = |at: usize| title + (at - from);
        let mut copies: Vec<(usize, usize, usize)> = Vec::new();
        let hole_spans: Vec<(usize, usize, usize)>;
        {
            let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(cpu) = state.pages.whole() {
                let dst = cpu + from;
                drop(state);
                crate::host::copy_mapped(dst as *mut u8, title as *const u8, to - from, false);
                return 0;
            }
            // (The firsts are the window's offsets: the title address of each
            // comes from `source`.)
            copies.extend(
                state
                    .pages
                    .copies_in(from, to)
                    .into_iter()
                    .map(|(dst, a, n)| (dst, source(a), n)),
            );
            hole_spans = state.pages.holes_in(from, to);
        }
        // Of the tiles without memory, those whose bytes here are not all
        // zeros (the read of title memory is outside the window's lock).
        let mut want: Vec<(usize, usize, usize)> = Vec::with_capacity(hole_spans.len());
        for (tile, a, n) in hole_spans {
            let nonzero = SCRATCH.with_borrow_mut(|scratch| {
                scratch.resize(n, 0);
                // (Pages that are not there read as zeros.)
                crate::host::copy_mapped(scratch.as_mut_ptr(), source(a) as *const u8, n, false);
                !zeros(scratch)
            });
            if nonzero {
                want.push((tile, a, n));
            }
        }
        let mut given = 0;
        if !want.is_empty() {
            match take(&self.device, want.len()) {
                Some(tiles) => {
                    let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
                    let mut need = Vec::with_capacity(want.len());
                    let mut pairs = Vec::with_capacity(want.len());
                    {
                        let pool = POOL.lock().unwrap_or_else(|e| e.into_inner());
                        for (&(tile, a, n), &at) in want.iter().zip(&tiles) {
                            let cpu = match state.pages.cpu[tile] {
                                // (Another refresh of the same tile may have
                                // given it memory meanwhile.)
                                0 => None,
                                given => Some(given),
                            };
                            let cpu = match cpu {
                                Some(cpu) => cpu,
                                None => {
                                    let (place, k) = unpack(at);
                                    let cpu = pool[place].cpu + k as usize * TILE;
                                    // What the window held there: zeros. (The
                                    // tile holds what its last window left.)
                                    // SAFETY: a tile of a live heap of the
                                    // pool, ours from now on.
                                    unsafe { std::ptr::write_bytes(cpu as *mut u8, 0, TILE) };
                                    pairs.push((tile as u32, at));
                                    need.push((tile, at, cpu));
                                    cpu
                                }
                            };
                            // (A tile's bytes begin at a multiple of TILE in
                            // the window: this is the offset in its tile.)
                            copies.push((cpu + (a - tile * TILE), source(a), n));
                        }
                    }
                    let made = state.pages.give(&need);
                    given = made.len();
                    STATS[2].fetch_add(given as u64, Ordering::Relaxed);
                    STATS[4].fetch_add(given as u64, Ordering::Relaxed);
                    // Tiles taken for a tile given meanwhile are given back.
                    if made.len() < tiles.len() {
                        let held: Vec<u32> = tiles
                            .iter()
                            .filter(|&&at| !need.iter().any(|&(_, held, _)| held == at))
                            .copied()
                            .collect();
                        give_back_locked(
                            &mut POOL.lock().unwrap_or_else(|e| e.into_inner()),
                            &held,
                        );
                    }
                    drop(state);
                    if !pairs.is_empty() {
                        map_pairs(queue, buffer, &mut pairs);
                    }
                }
                None => {
                    STATS[10].fetch_add(want.len() as u64, Ordering::Relaxed);
                    static SAID: std::sync::atomic::AtomicBool =
                        std::sync::atomic::AtomicBool::new(false);
                    if !SAID.swap(true, Ordering::Relaxed) {
                        tracing::error!(
                            tiles = want.len(),
                            "page windows: no memory for tiles of a window; shaders read zeros there"
                        );
                    }
                }
            }
        }
        for (dst, src, n) in copies {
            if n > 0 {
                crate::host::copy_mapped(dst as *mut u8, src as *const u8, n, false);
            }
        }
        given
    }

    /// [`Paged::make_whole_on`] with the host's queue.
    pub(crate) fn make_whole(&self, buffer: &ID3D12Resource) -> Option<*mut u8> {
        let made = crate::host::host().and_then(|host| self.make_whole_on(host.queue(), buffer));
        if made.is_none() {
            static SAID: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
            if !SAID.swap(true, Ordering::Relaxed) {
                tracing::error!(
                    bytes = self.len,
                    "page windows: a window a shader write was declared for could not be made whole; \
                     what shaders write there does not go back to title memory"
                );
            }
        }
        made
    }

    /// The window made whole, once: a heap of its own over all of its tiles,
    /// mapped by the CPU, with the bytes the window holds; the whole buffer
    /// mapped onto it on `queue` before this returns. Where the CPU sees its
    /// first byte. Its tiles of the pool stay its own until it goes (a list
    /// in the air may read through them).
    pub(crate) fn make_whole_on(
        &self,
        queue: &ID3D12CommandQueue,
        buffer: &ID3D12Resource,
    ) -> Option<*mut u8> {
        let _gate = self.gate.write().unwrap_or_else(|e| e.into_inner());
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(cpu) = state.pages.whole() {
            return Some(cpu as *mut u8);
        }
        let tiles = state.pages.tiles();
        let bytes = tiles as u64 * TILE as u64;
        let (heap, placed, cpu) = heap_in_pc(&self.device, bytes)?;
        for tile in 0..tiles {
            let dst = (cpu + tile * TILE) as *mut u8;
            // SAFETY: tile `tile` of the new heap; a tile of the pool of ours,
            // which no one writes meanwhile (the gate).
            unsafe {
                match state.pages.cpu[tile] {
                    0 => std::ptr::write_bytes(dst, 0, TILE),
                    src => std::ptr::copy_nonoverlapping(src as *const u8, dst, TILE),
                }
            }
        }
        let start = D3D12_TILED_RESOURCE_COORDINATE {
            X: 0,
            Y: 0,
            Z: 0,
            Subresource: 0,
        };
        let size = D3D12_TILE_REGION_SIZE {
            NumTiles: tiles as u32,
            ..Default::default()
        };
        let (flags, first, count) = (D3D12_TILE_RANGE_FLAG_NONE, 0u32, tiles as u32);
        let began = std::time::Instant::now();
        // SAFETY: a live reserved buffer of `tiles` tiles and a live heap of as
        // many; one region, one range, of the same tiles.
        unsafe {
            queue.UpdateTileMappings(
                buffer,
                1,
                Some(&raw const start),
                Some(&raw const size),
                &heap,
                1,
                Some(&raw const flags),
                Some(&raw const first),
                Some(&raw const count),
                D3D12_TILE_MAPPING_FLAG_NONE,
            );
        }
        STATS[5].fetch_add(1, Ordering::Relaxed);
        STATS[6].fetch_add(began.elapsed().as_micros() as u64, Ordering::Relaxed);
        STATS[7].fetch_add(1, Ordering::Relaxed);
        STATS[8].fetch_add(bytes, Ordering::Relaxed);
        STATS[9].fetch_add(1, Ordering::Relaxed);
        state.pages.make_whole(cpu);
        state.whole = Some(Whole {
            _heap: heap,
            _placed: placed,
        });
        Some(cpu as *mut u8)
    }

    /// [`all_tiles`]: every tile without memory gets a tile of the pool,
    /// zeros, mapped on `queue`.
    fn give_all(&self, queue: &ID3D12CommandQueue, buffer: &ID3D12Resource) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let need = state.pages.holes();
        if need.is_empty() {
            return;
        }
        let Some(tiles) = take(&self.device, need.len()) else {
            STATS[10].fetch_add(need.len() as u64, Ordering::Relaxed);
            return;
        };
        let mut pairs: Vec<(u32, u32)> = Vec::with_capacity(need.len());
        let mut given_at = Vec::with_capacity(need.len());
        {
            let pool = POOL.lock().unwrap_or_else(|e| e.into_inner());
            for (&tile, &at) in need.iter().zip(&tiles) {
                let (place, k) = unpack(at);
                let cpu = pool[place].cpu + k as usize * TILE;
                // SAFETY: a tile of a live heap of the pool, ours from now on.
                unsafe { std::ptr::write_bytes(cpu as *mut u8, 0, TILE) };
                pairs.push((tile as u32, at));
                given_at.push((tile, at, cpu));
            }
        }
        let made = state.pages.give(&given_at);
        STATS[2].fetch_add(made.len() as u64, Ordering::Relaxed);
        STATS[4].fetch_add(made.len() as u64, Ordering::Relaxed);
        drop(state);
        map_pairs(queue, buffer, &mut pairs);
    }
}

impl Drop for Paged {
    fn drop(&mut self) {
        let state = self.state.get_mut().unwrap_or_else(|e| e.into_inner());
        let held = state.pages.held();
        if !keep_tiles() {
            give_back_locked(
                &mut POOL.lock().unwrap_or_else(|e| e.into_inner()),
                &held,
            );
        }
        STATS[2].fetch_sub(held.len() as u64, Ordering::Relaxed);
        if state.whole.is_some() {
            STATS[7].fetch_sub(1, Ordering::Relaxed);
            STATS[8].fetch_sub(state.pages.tiles() as u64 * TILE as u64, Ordering::Relaxed);
        }
        STATS[0].fetch_sub(1, Ordering::Relaxed);
        STATS[1].fetch_sub(self.len as u64, Ordering::Relaxed);
    }
}

/// Maps each tile of `buffer` in `pairs` (the window's tile, the pool's) on
/// `queue`: one call per heap, the runs of tiles that follow each other in the
/// window and in the heap as one region each (as Darner's `map_pairs`).
fn map_pairs(queue: &ID3D12CommandQueue, buffer: &ID3D12Resource, pairs: &mut [(u32, u32)]) {
    if pairs.is_empty() {
        return;
    }
    pairs.sort_unstable();
    // (heap's place, window's first tile, heap's first tile, tiles)
    let mut runs: Vec<(usize, u32, u32, u32)> = Vec::new();
    for &(tile, at) in pairs.iter() {
        let (place, in_heap) = unpack(at);
        match runs.last_mut() {
            Some(last)
                if last.0 == place && last.1 + last.3 == tile && last.2 + last.3 == in_heap =>
            {
                last.3 += 1
            }
            _ => runs.push((place, tile, in_heap, 1)),
        }
    }
    runs.sort_by_key(|r| r.0);
    let heaps: Vec<(usize, ID3D12Heap)> = {
        let pool = POOL.lock().unwrap_or_else(|e| e.into_inner());
        let mut places: Vec<usize> = runs.iter().map(|r| r.0).collect();
        places.dedup();
        places
            .into_iter()
            .filter_map(|p| pool.get(p).map(|h| (p, h.heap.clone())))
            .collect()
    };
    for (place, heap) in &heaps {
        let mine: Vec<&(usize, u32, u32, u32)> = runs.iter().filter(|r| r.0 == *place).collect();
        let coordinates: Vec<D3D12_TILED_RESOURCE_COORDINATE> = mine
            .iter()
            .map(|r| D3D12_TILED_RESOURCE_COORDINATE {
                X: r.1,
                Y: 0,
                Z: 0,
                Subresource: 0,
            })
            .collect();
        let sizes: Vec<D3D12_TILE_REGION_SIZE> = mine
            .iter()
            .map(|r| D3D12_TILE_REGION_SIZE {
                NumTiles: r.3,
                ..Default::default()
            })
            .collect();
        let starts: Vec<u32> = mine.iter().map(|r| r.2).collect();
        let counts: Vec<u32> = mine.iter().map(|r| r.3).collect();
        let flags = vec![D3D12_TILE_RANGE_FLAG_NONE; mine.len()];
        let began = std::time::Instant::now();
        // SAFETY: a live reserved buffer and a live heap of the pool; regions
        // and ranges are the same runs, so their tiles add up alike, and the
        // arrays live through the call.
        unsafe {
            queue.UpdateTileMappings(
                buffer,
                coordinates.len() as u32,
                Some(coordinates.as_ptr()),
                Some(sizes.as_ptr()),
                heap,
                starts.len() as u32,
                Some(flags.as_ptr()),
                Some(starts.as_ptr()),
                Some(counts.as_ptr()),
                D3D12_TILE_MAPPING_FLAG_NONE,
            );
        }
        STATS[5].fetch_add(1, Ordering::Relaxed);
        STATS[6].fetch_add(began.elapsed().as_micros() as u64, Ordering::Relaxed);
    }
}

/// A window of `len` bytes held tile by tile, on the host's device, if the
/// switch is on and the window is from [`floor`] on: the reserved buffer for
/// shaders, and its tiles.
pub(crate) fn make(len: u64) -> Option<(ID3D12Resource, Arc<Paged>)> {
    if !on() || len < floor() || crate::residency::critical_commit() {
        return None;
    }
    let host = crate::host::host()?;
    let made = make_on(&host.device, len);
    match &made {
        None => {
            STATS[11].fetch_add(1, Ordering::Relaxed);
        }
        Some((buffer, paged)) if all_tiles() => paged.give_all(host.queue(), buffer),
        Some(_) => {}
    }
    made
}

/// [`make`] on `device`, whatever the switch.
pub(crate) fn make_on(device: &ID3D12Device, len: u64) -> Option<(ID3D12Resource, Arc<Paged>)> {
    let mut buffer: Option<ID3D12Resource> = None;
    let desc = buffer_desc(len, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS);
    // SAFETY: plain creation; the out pointer is ours. Shaders may write it (as
    // a shared buffer).
    let made = unsafe {
        device.CreateReservedResource(
            &raw const desc,
            D3D12_RESOURCE_STATE_COMMON,
            None,
            &mut buffer,
        )
    };
    if let Err(e) = made {
        tracing::warn!(error = %e, len, "page windows: no reserved buffer");
        return None;
    }
    let buffer = buffer?;
    let pages = Pages::new(len as usize);
    let paged = Arc::new(Paged {
        len: len as usize,
        gate: RwLock::new(()),
        state: Mutex::new(State {
            pages,
            whole: None,
        }),
        device: device.clone(),
    });
    STATS[0].fetch_add(1, Ordering::Relaxed);
    STATS[1].fetch_add(len, Ordering::Relaxed);
    held::hang(&buffer, paged.clone());
    Some((buffer, paged))
}

/// The frame line's part, once a line: how many windows, how much saved, and
/// any refused.
pub(crate) fn status() {
    if !asked() {
        return;
    }
    static BEFORE: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];
    let s: [u64; 12] = std::array::from_fn(|i| STATS[i].load(Ordering::Relaxed));
    let calls = s[5] - BEFORE[0].swap(s[5], Ordering::Relaxed);
    let micros = s[6] - BEFORE[1].swap(s[6], Ordering::Relaxed);
    let mb = |b: u64| b >> 20;
    let held = s[2] * TILE as u64;
    let free: u64 = POOL
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .map(|h| h.free.len() as u64)
        .sum::<u64>()
        * TILE as u64;
    let saved = s[1] as i64 - s[3] as i64 - s[8] as i64;
    tracing::info!(
        "page windows (VICTORY_PAGE_WINDOWS=1): {} windows, whole {} MB, in tiles {} MB ({:.0}%); the pool's heaps {} MB, \
         {} MB of them free; made whole for a declared write {} ({} MB; {} in all); tiles that could not be had {}, \
         windows not made this way {}; UpdateTileMappings {} calls, {} microseconds since the line before; \
         the PC's memory saved against whole buffers {} MB",
        s[0],
        mb(s[1]),
        mb(held),
        if s[1] == 0 { 0.0 } else { 100.0 * held as f64 / s[1] as f64 },
        mb(s[3]),
        mb(free),
        s[7],
        mb(s[8]),
        s[9],
        s[10],
        s[11],
        calls,
        micros,
        saved / (1 << 20),
    );
}

/// The object a window's buffer holds, and lets go of when the card's runtime
/// lets go of the buffer: its tiles go back to the pool then, not while a list
/// in the air still reads through them. (Darner's `pagebuf::held`.)
mod held {
    use super::Paged;
    use std::ffi::c_void;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU32, Ordering};
    use windows::Win32::Graphics::Direct3D12::ID3D12Resource;
    use windows::core::{GUID, HRESULT, IUnknown, Interface};

    const KEY: GUID = GUID::from_u128(0x3f6a_1c27_9b4e_4d18_a5c3_7e92_0d4b_61f8);

    #[repr(C)]
    struct Notice {
        methods: &'static [*const (); 3],
        references: AtomicU32,
        _paged: Arc<Paged>,
    }

    struct Methods([*const (); 3]);
    // SAFETY: function addresses only.
    unsafe impl Sync for Methods {}
    static NOTICE: Methods = Methods([
        query as *const (),
        add_ref as *const (),
        release as *const (),
    ]);

    unsafe extern "system" fn query(
        this: *mut c_void,
        iid: *const GUID,
        out: *mut *mut c_void,
    ) -> HRESULT {
        // SAFETY: COM's arguments.
        unsafe {
            if out.is_null() {
                return HRESULT(0x8000_4003_u32 as i32);
            }
            if iid.as_ref().is_some_and(|iid| *iid == IUnknown::IID) {
                add_ref(this);
                *out = this;
                return HRESULT(0);
            }
            *out = std::ptr::null_mut();
        }
        HRESULT(0x8000_4002_u32 as i32)
    }

    unsafe extern "system" fn add_ref(this: *mut c_void) -> u32 {
        // SAFETY: one of ours, alive while a reference to it is.
        unsafe { (*this.cast::<Notice>()).references.fetch_add(1, Ordering::Relaxed) + 1 }
    }

    unsafe extern "system" fn release(this: *mut c_void) -> u32 {
        // SAFETY: as above; the last reference frees the box it was made as.
        unsafe {
            let left = (*this.cast::<Notice>()).references.fetch_sub(1, Ordering::AcqRel) - 1;
            if left == 0 {
                drop(Box::from_raw(this.cast::<Notice>()));
            }
            left
        }
    }

    /// `buffer` holds `paged` until it goes.
    pub(super) fn hang(buffer: &ID3D12Resource, paged: Arc<Paged>) {
        let notice = Box::into_raw(Box::new(Notice {
            methods: &NOTICE.0,
            references: AtomicU32::new(1),
            _paged: paged,
        }));
        // SAFETY: a COM object of ours with one reference, which this drops at
        // the end; the buffer takes its own.
        unsafe {
            let notice = IUnknown::from_raw(notice.cast());
            let _ = buffer.SetPrivateDataInterface(&KEY, &notice);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Title bytes of 16 tiles: zeros but for tile 2 (all of it), tile 5 (its
    /// second half) and tile 9 (a few bytes); the window's last tile is cut
    /// short.
    fn title() -> Vec<u8> {
        let len = 16 * TILE - 4096;
        let mut t = vec![0u8; len];
        for (i, b) in t[2 * TILE..3 * TILE].iter_mut().enumerate() {
            *b = (i % 251) as u8 + 1;
        }
        t[5 * TILE + TILE / 2..6 * TILE].fill(0x55);
        t[9 * TILE + 1000..9 * TILE + 1010].fill(0x99);
        t
    }

    #[test]
    fn zeros_are_all_of_the_bytes_or_nothing() {
        assert!(zeros(&[]));
        assert!(zeros(&[0; 7]));
        assert!(zeros(&[0; 72]));
        assert!(!zeros(&[0, 0, 0, 1]));
        // Unaligned heads and tails of a slice.
        let bytes = [0u8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        assert!(zeros(&bytes));
        let mut one = bytes;
        one[18] = 1;
        assert!(!zeros(&one));
    }

    #[test]
    fn a_range_touches_the_tiles_that_hold_it() {
        assert_eq!(tile_range(16 * TILE, 0, 1), Some((0, 0)));
        assert_eq!(tile_range(16 * TILE, TILE - 1, TILE + 1), Some((0, 1)));
        assert_eq!(tile_range(16 * TILE, 0, 16 * TILE), Some((0, 15)));
        // The last tile is cut short: the range ends at the window.
        let len = 16 * TILE - 4096;
        assert_eq!(tile_range(len, len - 1, 20 * TILE), Some((15, 15)));
        assert_eq!(tile_range(16 * TILE, 5, 5), None, "empty");
        assert_eq!(tile_range(16 * TILE, 16 * TILE, 20 * TILE), None, "past the window");
        assert_eq!(tile_span(len, 15, len - 1, 20 * TILE), (len - 1, len));
        assert_eq!(tile_span(16 * TILE, 1, 0, 16 * TILE), (TILE, 2 * TILE));
    }

    /// Only the tiles whose bytes are not all zeros get memory; the others are
    /// holes a refresh need not fill again; a second refresh gives none.
    #[test]
    fn only_tiles_with_bytes_are_wanted() {
        let mut pages = Pages::new(title().len());
        assert_eq!(pages.tiles(), 16);
        let t = title();
        let plan = pages.plan(0, t.len(), |a, n| !zeros(&t[a..a + n]));
        assert_eq!(plan.holes, [2, 5, 9], "tiles 2, 5 and 9");
        assert!(plan.copies.is_empty(), "nothing has memory yet");
        // What the device side does with them.
        let given: Vec<(usize, u32, usize)> = plan
            .holes
            .iter()
            .enumerate()
            .map(|(i, &tile)| (tile, pack(i, i as u32), 0x1000_0000 + i * TILE))
            .collect();
        assert_eq!(pages.give(&given).len(), 3);
        assert_eq!(pages.given(), 3);
        // A second refresh: the tiles have memory, nothing is wanted.
        let plan = pages.plan(0, t.len(), |a, n| !zeros(&t[a..a + n]));
        assert!(plan.holes.is_empty());
        assert_eq!(plan.copies.len(), 3, "the tiles with memory are written");
        // A part of a tile without memory: only that tile wants one, and only
        // if its bytes are not zeros.
        let at = 12 * TILE + 300;
        let mut t2 = t.clone();
        t2[at..at + 100].fill(0x33);
        let plan = pages.plan(at, at + 100, |a, n| !zeros(&t2[a..a + n]));
        assert_eq!(plan.holes, [12]);
        let plan = pages.plan(14 * TILE, 15 * TILE, |a, n| !zeros(&t2[a..a + n]));
        assert!(plan.holes.is_empty(), "zeros give no tile");
        // A range of a tile that is all zeros in it, but not in the tile.
        let plan = pages.plan(3 * TILE, 4 * TILE, |a, n| !zeros(&t2[a..a + n]));
        assert!(plan.holes.is_empty());
    }

    #[test]
    fn a_refresh_copies_into_the_tiles_that_have_memory() {
        let len = 4 * TILE;
        let mut pages = Pages::new(len);
        assert_eq!(
            pages.give(&[(1, pack(0, 7), 0x2000), (2, pack(0, 8), 0x9000)]).len(),
            2
        );
        let t = vec![0x5au8; len];
        // Bytes of tile 1 and the part of tile 2 they cover.
        let plan = pages.plan(TILE, 2 * TILE + 64, |_, _| unreachable!("both have memory"));
        assert_eq!(
            plan.copies,
            [(0x2000, TILE, TILE), (0x9000, 2 * TILE, 64)],
            "where the CPU sees them, the refresh's first byte, and the bytes"
        );
        assert!(plan.holes.is_empty());
        // Giving a tile twice: the second gives nothing.
        assert!(pages.give(&[(1, pack(0, 9), 0x4000)]).is_empty());
        assert_eq!(pages.cpu[1], 0x2000, "the first one stands");
        // (The bytes a tile holds are the device side's to copy.)
        assert_eq!(&t[..1], &[0x5a]);
    }

    #[test]
    fn the_tiles_given_are_the_tiles_released() {
        let mut pages = Pages::new(4 * TILE);
        assert_eq!(
            pages.give(&[
                (0, pack(0, 1), 0x1000),
                (2, pack(1, 5), 0x2000),
                (3, pack(1, 6), 0x3000),
            ])
            .len(),
            3
        );
        assert_eq!(pages.held(), [pack(0, 1), pack(1, 5), pack(1, 6)]);
        assert_eq!(pages.given(), 3);
        // A full window: every tile holds one.
        let mut full = Pages::new(3 * TILE);
        full.give(&[
            (0, pack(0, 0), 0x1000),
            (1, pack(0, 1), 0x2000),
            (2, pack(0, 2), 0x3000),
        ]);
        assert_eq!(full.held().len(), 3);
        assert_eq!(full.holes(), Vec::<usize>::new());
    }

    /// A declared shader write makes the window whole once: the CPU sees one
    /// run, and from then on a refresh writes that run instead of tiles.
    #[test]
    fn a_shader_write_makes_the_window_whole_once() {
        let len = 2 * TILE;
        let mut pages = Pages::new(len);
        pages.give(&[(0, pack(0, 3), 0x1000)]);
        assert_eq!(pages.whole(), None);
        assert!(pages.make_whole(0x9000));
        assert_eq!(pages.whole(), Some(0x9000));
        assert!(!pages.make_whole(0xa000), "once");
        assert_eq!(pages.whole(), Some(0x9000));
        // Its tiles of the pool stay its own until it goes.
        assert_eq!(pages.held(), [pack(0, 3)]);
    }

    /// The windows the switch takes: the smallest size, and off without the
    /// switch.
    #[test]
    fn windows_are_paged_from_a_megabyte_and_only_when_asked() {
        // (`make` needs the host; the questions it asks first are pure.)
        assert!(!asked() || !all_tiles() || std::env::var_os("VICTORY_PAGE_WINDOWS_ALL").is_none());
        assert_eq!(floor().max(1) % 1024, 0);
        assert!((floor() >> 10) >= 64);
    }

    // On the card, without the title: what page windows relies on, with the
    // pool and the mapping calls of this module on a device of the test's
    // own. One test, one device: the pool is one for the process, and its
    // heaps belong to the device that made them.
    //
    // Run by name, alone, no game needed:
    // `cargo test -p victory-gpu -- --ignored page_windows --nocapture`
    //
    // It runs on the SOFTWARE adapter unless `VICTORY_PAGEWIN_TEST_CARD=1`:
    // on that adapter nothing reaches the card or its driver, so nothing it
    // does can reset the driver or touch the screen.

    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_12_0;
    use windows::Win32::System::Threading::{CreateEventW, INFINITE, WaitForSingleObject};
    use windows::core::Interface;

    /// A device of its own (the software adapter, or the card with
    /// `VICTORY_PAGEWIN_TEST_CARD=1`), its queue and one list; `None` without
    /// tiled resources of tier 2.
    struct Rig {
        device: ID3D12Device,
        queue: ID3D12CommandQueue,
        allocator: ID3D12CommandAllocator,
        list: ID3D12GraphicsCommandList,
        fence: ID3D12Fence,
        value: u64,
        event: HANDLE,
        messages: Option<ID3D12InfoQueue>,
    }

    impl Rig {
        fn new() -> Option<Rig> {
            // SAFETY: plain object creation on a device of our own.
            unsafe {
                let card =
                    std::env::var_os("VICTORY_PAGEWIN_TEST_CARD").is_some_and(|v| v == "1");
                let mut layer: Option<ID3D12Debug> = None;
                if D3D12GetDebugInterface(&mut layer).is_ok() {
                    layer.iter().for_each(|l| l.EnableDebugLayer());
                }
                let mut device: Option<ID3D12Device> = None;
                if card {
                    D3D12CreateDevice(None, D3D_FEATURE_LEVEL_12_0, &mut device).ok()?;
                } else {
                    let adapter = crate::host::warp_adapter().ok()?;
                    D3D12CreateDevice(&adapter, D3D_FEATURE_LEVEL_12_0, &mut device).ok()?;
                }
                let device = device?;
                let tier = tier(&device);
                eprintln!(
                    "page windows test, {}: tiled resources tier {tier}",
                    if card { "ON THE CARD" } else { "software adapter" }
                );
                if tier < 2 {
                    return None;
                }
                let queue: ID3D12CommandQueue = device
                    .CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
                        Type: D3D12_COMMAND_LIST_TYPE_DIRECT,
                        ..Default::default()
                    })
                    .ok()?;
                let allocator: ID3D12CommandAllocator =
                    device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT).ok()?;
                let list: ID3D12GraphicsCommandList =
                    device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &allocator, None).ok()?;
                list.Close().ok()?;
                let fence: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE).ok()?;
                let event = CreateEventW(None, false, false, None).ok()?;
                let messages = device.cast::<ID3D12InfoQueue>().ok();
                Some(Rig {
                    device,
                    queue,
                    allocator,
                    list,
                    fence,
                    value: 0,
                    event,
                    messages,
                })
            }
        }

        /// Stops the test if the debug layer said an error or the device is
        /// lost.
        fn check(&self, step: &str) {
            if let Some(queue) = &self.messages {
                // SAFETY: each message read into a buffer of the size the
                // queue gives.
                unsafe {
                    for i in 0..queue.GetNumStoredMessages() {
                        let mut size = 0;
                        if queue.GetMessage(i, None, &mut size).is_err() || size == 0 {
                            continue;
                        }
                        let mut buffer = vec![0u64; size.div_ceil(8)];
                        let message = buffer.as_mut_ptr().cast::<D3D12_MESSAGE>();
                        if queue.GetMessage(i, Some(message), &mut size).is_ok() {
                            let m = &*message;
                            let text = String::from_utf8_lossy(std::slice::from_raw_parts(
                                m.pDescription,
                                m.DescriptionByteLength,
                            ));
                            eprintln!("D3D12 says (severity {}): {text}", m.Severity.0);
                            assert!(m.Severity.0 > D3D12_MESSAGE_SEVERITY_ERROR.0, "{step}: {text}");
                        }
                    }
                    queue.ClearStoredMessages();
                }
            }
            // SAFETY: a plain query.
            let removed = unsafe { self.device.GetDeviceRemovedReason() };
            assert!(removed.is_ok(), "{step}: the device is lost: {removed:?}");
        }

        fn run(&mut self, step: &str, record: impl FnOnce(&ID3D12GraphicsCommandList)) {
            // SAFETY: the list's last run was waited for; our fence and event.
            unsafe {
                self.allocator.Reset().unwrap();
                self.list.Reset(&self.allocator, None).unwrap();
                record(&self.list);
                self.list.Close().unwrap();
                self.queue
                    .ExecuteCommandLists(&[Some(self.list.cast().unwrap())]);
                self.value += 1;
                self.queue.Signal(&self.fence, self.value).unwrap();
                self.fence
                    .SetEventOnCompletion(self.value, self.event)
                    .unwrap();
                WaitForSingleObject(self.event, INFINITE);
            }
            self.check(step);
        }

        fn committed(
            &self,
            kind: D3D12_HEAP_TYPE,
            width: u64,
            state: D3D12_RESOURCE_STATES,
        ) -> ID3D12Resource {
            let heap = D3D12_HEAP_PROPERTIES {
                Type: kind,
                ..Default::default()
            };
            let mut made: Option<ID3D12Resource> = None;
            // SAFETY: plain creation.
            unsafe {
                self.device
                    .CreateCommittedResource(
                        &heap,
                        D3D12_HEAP_FLAG_NONE,
                        &buffer_desc(width, D3D12_RESOURCE_FLAG_NONE),
                        state,
                        None,
                        &mut made,
                    )
                    .unwrap()
            };
            made.unwrap()
        }

        /// What shaders see of `buffer`'s first `len` bytes, copied out on the
        /// card.
        fn read(&mut self, buffer: &ID3D12Resource, len: usize) -> Vec<u8> {
            let back = self.committed(
                D3D12_HEAP_TYPE_READBACK,
                len as u64,
                D3D12_RESOURCE_STATE_COPY_DEST,
            );
            // SAFETY: live buffers of at least `len` bytes.
            self.run("reading the window", |list| unsafe {
                list.CopyBufferRegion(&back, 0, buffer, 0, len as u64)
            });
            let mut p = std::ptr::null_mut();
            // SAFETY: a readback buffer, read after the copy finished.
            unsafe {
                back.Map(0, None, Some(&mut p)).unwrap();
                let bytes = std::slice::from_raw_parts(p.cast::<u8>(), len).to_vec();
                back.Unmap(0, None);
                bytes
            }
        }
    }

    /// Only the tiles whose bytes are not all zeros get memory; shaders read
    /// the title's bytes, also zeros where a tile has none; a second refresh
    /// gives none; bytes a refresh writes into part of a new tile leave the
    /// rest of it zeros, though the pool's tile held another window's bytes.
    #[test]
    #[ignore = "makes a D3D12 device (the WARP adapter, or the card with VICTORY_PAGEWIN_TEST_CARD=1)"]
    fn tiles_with_bytes_get_memory_and_shaders_read_the_title() {
        let Some(mut rig) = Rig::new() else {
            eprintln!("no device with tiled resources of tier 2: not run");
            return;
        };
        // A window that fills tiles with 0xff and goes: its tiles go back to
        // the pool, as they are.
        {
            let (buffer, paged) = make_on(&rig.device, 8 * TILE as u64).unwrap();
            let full = vec![0xffu8; 8 * TILE];
            assert_eq!(
                paged.write_on(&rig.queue, &buffer, 0, 8 * TILE, full.as_ptr() as usize),
                8
            );
            // (The window goes only once the queue is past its mappings, as
            // in a run: a window goes after the lists that read it, which are
            // behind them.)
            rig.run("filling a window", |_| {});
        }
        let t = title();
        let len = t.len();
        let (buffer, paged) = make_on(&rig.device, len as u64).unwrap();
        assert_eq!(
            paged.write_on(&rig.queue, &buffer, 0, len, t.as_ptr() as usize),
            3,
            "tiles 2, 5 and 9"
        );
        assert_eq!(paged.given(), 3);
        assert!(
            rig.read(&buffer, len) == t,
            "shaders read the title's bytes, zeros where no tile has memory"
        );
        let mut t = t;
        t[2 * TILE + 7] = 0;
        t[9 * TILE + 5] = 0x42;
        assert_eq!(
            paged.write_on(&rig.queue, &buffer, 0, len, t.as_ptr() as usize),
            0,
            "no new tile"
        );
        assert!(rig.read(&buffer, len) == t, "the second refresh");
        // Part of a tile without memory: tile 12, from 300 bytes in, 100 bytes.
        let at = 12 * TILE + 300;
        t[at..at + 100].fill(0x33);
        assert_eq!(
            paged.write_on(
                &rig.queue,
                &buffer,
                at,
                at + 100,
                t[at..].as_ptr() as usize
            ),
            1
        );
        assert!(rig.read(&buffer, len) == t, "the rest of a new tile reads zeros");
        // A range of zeros in a tile without memory gives it none.
        assert_eq!(
            paged.write_on(
                &rig.queue,
                &buffer,
                14 * TILE,
                15 * TILE,
                t[14 * TILE..].as_ptr() as usize
            ),
            0
        );
        assert_eq!(paged.given(), 4);
    }

    /// A window made whole keeps its bytes, reads them as one run on the CPU,
    /// and the CPU sees there what the card writes into the window; refreshes
    /// write that run from then on.
    #[test]
    #[ignore = "makes a D3D12 device (the WARP adapter, or the card with VICTORY_PAGEWIN_TEST_CARD=1)"]
    fn a_window_made_whole_is_one_run_for_the_cpu() {
        let Some(mut rig) = Rig::new() else {
            eprintln!("no device with tiled resources of tier 2: not run");
            return;
        };
        let mut t = title();
        let len = t.len();
        let (buffer, paged) = make_on(&rig.device, len as u64).unwrap();
        paged.write_on(&rig.queue, &buffer, 0, len, t.as_ptr() as usize);
        let cpu = paged.make_whole_on(&rig.queue, &buffer).unwrap();
        assert!(paged.is_whole());
        assert_eq!(
            paged.make_whole_on(&rig.queue, &buffer),
            Some(cpu),
            "once"
        );
        // SAFETY: the whole window's run, `len` bytes and more.
        let run = unsafe { std::slice::from_raw_parts(cpu, len) };
        assert!(run == &t[..], "the CPU's run holds the window's bytes");
        assert!(rig.read(&buffer, len) == t, "shaders read the same");
        // The card writes tile 7 (it had no memory before).
        let upload = rig.committed(
            D3D12_HEAP_TYPE_UPLOAD,
            TILE as u64,
            D3D12_RESOURCE_STATE_GENERIC_READ,
        );
        let mut p = std::ptr::null_mut();
        // SAFETY: an upload buffer of a tile.
        unsafe {
            upload.Map(0, None, Some(&mut p)).unwrap();
            std::ptr::write_bytes(p.cast::<u8>(), 0x77, TILE);
            upload.Unmap(0, None);
        }
        // SAFETY: live buffers; tile 7 lies inside the window.
        rig.run("the card writes", |list| unsafe {
            list.CopyBufferRegion(&buffer, (7 * TILE) as u64, &upload, 0, TILE as u64)
        });
        // SAFETY: as above, after the card's copy finished.
        let run = unsafe { std::slice::from_raw_parts(cpu, len) };
        assert!(
            run[7 * TILE..8 * TILE].iter().all(|&b| b == 0x77),
            "the CPU sees what the card wrote"
        );
        t[7 * TILE..8 * TILE].fill(0x77);
        // A refresh now writes the run.
        t[3 * TILE..3 * TILE + 64].fill(0x21);
        assert_eq!(
            paged.write_on(
                &rig.queue,
                &buffer,
                3 * TILE,
                3 * TILE + 64,
                t[3 * TILE..].as_ptr() as usize
            ),
            0
        );
        assert!(rig.read(&buffer, len) == t, "shaders read the run");
    }
}
