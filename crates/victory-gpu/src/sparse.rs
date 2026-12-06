//! Buffers whose card memory follows their use: the title's ray-tracing structure memory
//! (`crate::rtmem`), named by addresses that must not change but used in a part of its size.
//!
//! A [`Sparse`] is a D3D12 reserved buffer (`CreateReservedResource`): its address range is its
//! whole size, and card memory is mapped into it chunk by chunk, a chunk a whole number of
//! 64 KiB tiles (`ID3D12CommandQueue::UpdateTileMappings`). The memory of a chunk is a piece of
//! a heap of ours ([`Tiles`], [`HEAP`] bytes a heap), back in the heap when the chunk does not
//! hold it. A buffer's layout is row-major, reserved or not, so its bytes are where a whole
//! buffer's are.
//!
//! Reserved resources need tiled resources tier 1; below it, or where the creation fails,
//! [`Sparse::new`] makes nothing and the caller makes the buffer whole
//! (`VICTORY_HW_RT_WHOLE=1` asks for that on any card).
//!
//! Mappings start off all NULL, and on tier 1 GPU reads or writes to NULL mappings are
//! undefined: nothing may touch a chunk that is not mapped. So what uses bytes of a buffer holds
//! a [`Span`] of them ([`Sparse::span`]): each chunk it touches counts one more user, and a chunk
//! with no memory takes its piece then, at the call, so that a want of memory is known where the
//! work can still be refused. The span's drop counts the users down. A chunk is unmapped (no
//! memory), taken (its piece, the mapping not yet on the queue) or mapped. A taken chunk whose
//! users go to none gives its piece back at once: nothing on the queue maps it. A mapped chunk
//! with no user for [`IDLE_US`] is unmapped: a structure freed and another built in its place a
//! frame later costs no queue operation.
//!
//! Acceleration structures: a tile mapped into an acceleration-structure buffer and another
//! buffer at once is an error, so a piece goes back to its heap only after its mapping to NULL
//! has run (`crate::host::retire` behind the submission it was sent with); and mapping a tile
//! into or out of an acceleration structure invalidates its contents, so a chunk is mapped before
//! the first build into it, and unmapped only with no user, so with no structure in it.
//!
//! The queue operations ([`send`]) go on the host's one drawing queue ahead of each submission's
//! lists (`Host::send_parts_as`): every taken chunk is mapped, every chunk idle for [`IDLE_US`]
//! and every mapped chunk of a buffer that ended is mapped to NULL. All of them go to that one
//! queue, so they run in the order they were decided, and a span taken while a list is recorded
//! has its chunks mapped ahead of that list.
//!
//! Lock order: [`SPARSE`] is taken under `crate::rtmem`'s and `crate::hwrt`'s locks (a span
//! dropped with a structure), never before them; under it only a heap's free list is taken.
//!
//! Ported from larp (`crates/larp-gpu/src/sparse.rs`, gamingwithhomie/larp, GPL-3.0-or-later),
//! with a heap allocator of its own in place of larp's `heaps.rs` and one class only.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC;
use windows::core::Interface;

/// D3D12's tile.
const TILE: u64 = D3D12_TILED_RESOURCE_TILE_SIZE_IN_BYTES as u64;

/// A heap of ours, cut into chunks.
const HEAP: u64 = 64 << 20;

/// How long a mapped chunk stands with no user before it is unmapped, in microseconds.
const IDLE_US: u64 = 2_000_000;

/// A heap of card memory, cut into pieces of one size, and its free pieces.
struct Heap {
    heap: ID3D12Heap,
    piece: u64,
    free: Mutex<Vec<u64>>,
}

// SAFETY: D3D12 objects are free-threaded.
unsafe impl Send for Heap {}
// SAFETY: as above.
unsafe impl Sync for Heap {}

/// A piece of a [`Heap`]: back in its free list when dropped.
pub(crate) struct Tiles {
    heap: Arc<Heap>,
    at: u64,
}

impl Drop for Tiles {
    fn drop(&mut self) {
        self.heap.free.lock().unwrap_or_else(|e| e.into_inner()).push(self.at);
        HEAP_FREE.fetch_add(self.heap.piece, Ordering::Relaxed);
    }
}

/// The heaps made, by piece size.
static HEAPS: Mutex<Vec<Arc<Heap>>> = Mutex::new(Vec::new());

/// Bytes of the heaps made, and of their free pieces.
static HEAP_BYTES: AtomicU64 = AtomicU64::new(0);
static HEAP_FREE: AtomicU64 = AtomicU64::new(0);

/// A piece of `piece` bytes (whole tiles) of a heap of ours, a new heap made where none has one
/// free. `None` where no heap can be made.
fn tiles(device: &ID3D12Device, piece: u64) -> Option<Tiles> {
    let mut heaps = HEAPS.lock().unwrap_or_else(|e| e.into_inner());
    for h in heaps.iter().filter(|h| h.piece == piece) {
        if let Some(at) = h.free.lock().unwrap_or_else(|e| e.into_inner()).pop() {
            HEAP_FREE.fetch_sub(piece, Ordering::Relaxed);
            return Some(Tiles { heap: h.clone(), at });
        }
    }
    let size = HEAP.max(piece).next_multiple_of(piece);
    let desc = D3D12_HEAP_DESC {
        SizeInBytes: size,
        Properties: D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() },
        Alignment: u64::from(D3D12_DEFAULT_RESOURCE_PLACEMENT_ALIGNMENT),
        Flags: D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS,
    };
    let mut made: Option<ID3D12Heap> = None;
    // SAFETY: plain creation of a heap.
    if let Err(e) = unsafe { device.CreateHeap(&desc, &mut made) } {
        static SAID: std::sync::Once = std::sync::Once::new();
        SAID.call_once(|| tracing::warn!(error = %e, size, "sparse: a heap for reserved buffers could not be made (said once)"));
        return None;
    }
    let heap = made?;
    crate::host::name(&heap, || format!("sparse: heap of {piece}-byte pieces"));
    let count = size / piece;
    // (lowest first: `pop` takes from the end)
    let free: Vec<u64> = (1..count).rev().map(|k| k * piece).collect();
    HEAP_BYTES.fetch_add(size, Ordering::Relaxed);
    HEAP_FREE.fetch_add(size - piece, Ordering::Relaxed);
    let h = Arc::new(Heap { heap, piece, free: Mutex::new(free) });
    heaps.push(h.clone());
    Some(Tiles { heap: h, at: 0 })
}

/// A reserved buffer, mapped where it is used. Its memory is let go when the last holder drops
/// it: the owner and every [`Span`] of it.
pub(crate) struct Sparse {
    id: u64,
    resource: ID3D12Resource,
    width: u64,
    /// A chunk's bytes: whole tiles.
    chunk: u64,
}

// SAFETY: D3D12 objects are free-threaded.
unsafe impl Send for Sparse {}
// SAFETY: as above.
unsafe impl Sync for Sparse {}

/// Chunks `first` to `last` of a [`Sparse`] in use: mapped from the next submission on, and not
/// unmapped while the span is held.
pub(crate) struct Span {
    sparse: Arc<Sparse>,
    first: u32,
    last: u32,
}

/// A chunk with memory: its users, its piece, whether its mapping was sent, and since when it
/// has had no user (in [`crate::host::now_us`]'s microseconds).
struct Chunk {
    users: u32,
    tiles: Tiles,
    mapped: bool,
    idle_at: Option<u64>,
}

/// A buffer alive, by its id: its chunks with memory, by index. `dead`: its owner and spans are
/// gone; its mapped chunks are mapped to NULL at the next [`send`], then it goes.
struct Entry {
    resource: ID3D12Resource,
    chunk: u64,
    width: u64,
    chunks: BTreeMap<u32, Chunk>,
    dead: bool,
}

/// The buffers alive and the work for the next [`send`]: chunks taken (to be mapped), chunks
/// whose last user went (by that time, oldest first; one used again since is passed over), and
/// buffers ended with chunks mapped.
struct Registry {
    buffers: BTreeMap<u64, Entry>,
    next: u64,
    to_map: BTreeSet<(u64, u32)>,
    idle: VecDeque<(u64, u64, u32)>,
    dead: Vec<u64>,
}

// SAFETY: D3D12 objects are free-threaded.
unsafe impl Send for Registry {}

static SPARSE: Mutex<Registry> =
    Mutex::new(Registry { buffers: BTreeMap::new(), next: 0, to_map: BTreeSet::new(), idle: VecDeque::new(), dead: Vec::new() });

fn registry() -> std::sync::MutexGuard<'static, Registry> {
    SPARSE.lock().unwrap_or_else(|e| e.into_inner())
}

/// Whether [`send`] has work: set under [`SPARSE`]'s lock, read without it.
static PENDING: AtomicBool = AtomicBool::new(false);

/// The device's tiled resources tier, asked once (-1: not yet).
static TIER: AtomicI32 = AtomicI32::new(-1);

/// Reserved buffers alive, their bytes, bytes of chunks with memory, chunks mapped; buffers
/// made whole in place of reserved ones and spans refused for want of memory, since the start;
/// chunks mapped and unmapped since the start.
const S_BUFFERS: usize = 0;
const S_RESERVED: usize = 1;
const S_HELD: usize = 2;
const S_MAPPED: usize = 3;
const S_WHOLE: usize = 4;
const S_REFUSED: usize = 5;
const S_MAPS: usize = 6;
const S_UNMAPS: usize = 7;
static S: [AtomicU64; 8] = [const { AtomicU64::new(0) }; 8];

/// The device's tiled resources tier (0 where it is not known, or `VICTORY_HW_RT_WHOLE=1`).
fn tier(device: &ID3D12Device) -> i32 {
    let known = TIER.load(Ordering::Relaxed);
    if known >= 0 {
        return known;
    }
    let mut options = D3D12_FEATURE_DATA_D3D12_OPTIONS::default();
    // SAFETY: a plain query into a struct of its size.
    let asked = unsafe {
        device.CheckFeatureSupport(D3D12_FEATURE_D3D12_OPTIONS, (&raw mut options).cast(), size_of_val(&options) as u32)
    };
    let mut tier = if asked.is_ok() { options.TiledResourcesTier.0 } else { 0 };
    if std::env::var_os("VICTORY_HW_RT_WHOLE").is_some_and(|v| v == "1") {
        tracing::info!(tier, "VICTORY_HW_RT_WHOLE=1: the title's structure memory is made whole");
        tier = 0;
    } else if tier < D3D12_TILED_RESOURCES_TIER_1.0 {
        tracing::warn!(tier, "no tiled resources on the host device: the title's structure memory is made whole");
    } else {
        tracing::info!(tier, "tiled resources on the host device: the title's structure memory is mapped where it is used");
    }
    TIER.store(tier, Ordering::Relaxed);
    tier
}

/// A buffer was made whole where a reserved one was asked for (counted).
pub(crate) fn whole() {
    S[S_WHOLE].fetch_add(1, Ordering::Relaxed);
}

impl Sparse {
    /// A reserved buffer of `size` bytes (on `chunk`, whole tiles) starting in `state`, with
    /// unordered access, nothing mapped. `None` below tiled resources tier 1 or where it cannot
    /// be made (said once): the caller makes the buffer whole.
    pub(crate) fn new(size: u64, chunk: u64, state: D3D12_RESOURCE_STATES) -> Option<Arc<Sparse>> {
        let host = crate::host::host()?;
        if tier(&host.device) < D3D12_TILED_RESOURCES_TIER_1.0 || chunk == 0 || !chunk.is_multiple_of(TILE) {
            return None;
        }
        let width = size.max(1).next_multiple_of(chunk);
        if width / chunk > u64::from(u32::MAX) {
            return None;
        }
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
            Width: width,
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
            Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
            ..Default::default()
        };
        let mut made: Option<ID3D12Resource> = None;
        // SAFETY: plain creation of a buffer.
        let r = unsafe { host.device.CreateReservedResource(&desc, state, None, &mut made) };
        let Some(resource) = r.as_ref().ok().and(made) else {
            static SAID: std::sync::Once = std::sync::Once::new();
            SAID.call_once(|| {
                tracing::warn!(error = ?r.err(), size, "a reserved buffer could not be made: made whole instead (said once)");
            });
            return None;
        };
        let id = {
            let mut r = registry();
            let id = r.next;
            r.next += 1;
            r.buffers.insert(id, Entry { resource: resource.clone(), chunk, width, chunks: BTreeMap::new(), dead: false });
            id
        };
        S[S_BUFFERS].fetch_add(1, Ordering::Relaxed);
        S[S_RESERVED].fetch_add(width, Ordering::Relaxed);
        Some(Arc::new(Sparse { id, resource, width, chunk }))
    }

    /// The buffer.
    pub(crate) fn resource(&self) -> &ID3D12Resource {
        &self.resource
    }

    /// A span of the `len` bytes at `at` (from its start): every chunk they touch counts a user
    /// more, and one with no memory takes a piece of a heap now. `None` (counted, said once)
    /// where a piece cannot be had: nothing is taken. `None` too for bytes past its end.
    pub(crate) fn span(self: &Arc<Self>, at: u64, len: u64) -> Option<Span> {
        if at >= self.width {
            return None;
        }
        let end = (at + len.max(1)).min(self.width);
        let (first, last) = ((at / self.chunk) as u32, ((end - 1) / self.chunk) as u32);
        let host = crate::host::host()?;
        let mut r = registry();
        let Registry { buffers, to_map, .. } = &mut *r;
        let entry = buffers.get_mut(&self.id)?;
        for c in first..=last {
            if let Some(k) = entry.chunks.get_mut(&c) {
                k.users += 1;
                k.idle_at = None;
                continue;
            }
            match tiles(&host.device, self.chunk) {
                Some(tiles) => {
                    entry.chunks.insert(c, Chunk { users: 1, tiles, mapped: false, idle_at: None });
                    to_map.insert((self.id, c));
                    S[S_HELD].fetch_add(self.chunk, Ordering::Relaxed);
                }
                None => {
                    if c > first {
                        release(&mut r, self.id, first, c - 1);
                    }
                    S[S_REFUSED].fetch_add(1, Ordering::Relaxed);
                    static SAID: std::sync::Once = std::sync::Once::new();
                    SAID.call_once(|| {
                        tracing::warn!(
                            bytes = self.chunk,
                            "no heap memory for a chunk of a reserved buffer: what would use it is refused (said once, \
                             counted)"
                        );
                    });
                    return None;
                }
            }
        }
        if !r.to_map.is_empty() {
            PENDING.store(true, Ordering::Release);
        }
        Some(Span { sparse: self.clone(), first, last })
    }
}

impl Drop for Sparse {
    /// Its chunks that are not mapped give their pieces back now; those mapped are mapped to
    /// NULL at the next [`send`], and the buffer goes then. (No span of it is left: each holds
    /// it.)
    fn drop(&mut self) {
        let ended = {
            let mut r = registry();
            let Some(entry) = r.buffers.get_mut(&self.id) else { return };
            let before = entry.chunks.len() as u64;
            entry.chunks.retain(|_, k| k.mapped);
            let freed = before - entry.chunks.len() as u64;
            S[S_HELD].fetch_sub(freed * self.chunk, Ordering::Relaxed);
            if entry.chunks.is_empty() {
                S[S_RESERVED].fetch_sub(self.width, Ordering::Relaxed);
                S[S_BUFFERS].fetch_sub(1, Ordering::Relaxed);
                r.buffers.remove(&self.id).map(|e| e.resource)
            } else {
                entry.dead = true;
                r.dead.push(self.id);
                PENDING.store(true, Ordering::Release);
                None
            }
        };
        // (a submission running now may have used it)
        if let Some(resource) = ended {
            crate::host::retire_resource(resource);
        }
    }
}

impl Drop for Span {
    fn drop(&mut self) {
        release(&mut registry(), self.sparse.id, self.first, self.last);
    }
}

/// Chunks `first` to `last` of buffer `id` count a user less (under [`SPARSE`]'s lock). One
/// left with none gives its piece back if it is not mapped (nothing on the queue maps it), else
/// stands idle from now.
fn release(r: &mut Registry, id: u64, first: u32, last: u32) {
    let Registry { buffers, to_map, idle, .. } = r;
    let Some(entry) = buffers.get_mut(&id) else { return };
    let now = crate::host::now_us();
    for c in first..=last {
        let Some(k) = entry.chunks.get_mut(&c) else { continue };
        k.users = k.users.saturating_sub(1);
        if k.users > 0 {
            continue;
        }
        if k.mapped {
            k.idle_at = Some(now);
            idle.push_back((now, id, c));
            PENDING.store(true, Ordering::Release);
        } else {
            entry.chunks.remove(&c);
            to_map.remove(&(id, c));
            S[S_HELD].fetch_sub(entry.chunk, Ordering::Relaxed);
        }
    }
}

/// A mapping to send: tiles of `resource` from `tile`, `tiles` of them, to a heap's tiles from
/// the second of `heap`, or to NULL.
struct Op {
    resource: ID3D12Resource,
    tile: u32,
    tiles: u32,
    heap: Option<(ID3D12Heap, u32)>,
}

/// The buffers' queue operations on `queue`, ahead of the lists of the submission being sent
/// (`Host::send_parts_as`): every taken chunk mapped; every chunk idle for [`IDLE_US`], and every
/// mapped chunk of a buffer that ended, mapped to NULL, its piece going back once this
/// submission has finished (and an ended buffer with it).
pub(crate) fn send(queue: &ID3D12CommandQueue) {
    if !PENDING.load(Ordering::Acquire) {
        return;
    }
    let now = crate::host::now_us();
    let (mut maps, mut unmaps) = (Vec::new(), Vec::new());
    let mut back: Vec<Tiles> = Vec::new();
    let mut ended: Vec<ID3D12Resource> = Vec::new();
    {
        let mut r = registry();
        let Registry { buffers, to_map, idle, dead, .. } = &mut *r;
        for (id, c) in std::mem::take(to_map) {
            let Some(e) = buffers.get_mut(&id) else { continue };
            let Some(k) = e.chunks.get_mut(&c) else { continue };
            if k.mapped {
                continue;
            }
            k.mapped = true;
            let tiles = (e.chunk / TILE) as u32;
            maps.push(Op {
                resource: e.resource.clone(),
                tile: c * tiles,
                tiles,
                heap: Some((k.tiles.heap.heap.clone(), (k.tiles.at / TILE) as u32)),
            });
            S[S_MAPPED].fetch_add(1, Ordering::Relaxed);
            S[S_MAPS].fetch_add(1, Ordering::Relaxed);
        }
        while let Some(&(at, id, c)) = idle.front() {
            if at + IDLE_US > now {
                break;
            }
            idle.pop_front();
            let Some(e) = buffers.get_mut(&id).filter(|e| !e.dead) else { continue };
            if !e.chunks.get(&c).is_some_and(|k| k.mapped && k.users == 0 && k.idle_at == Some(at)) {
                continue;
            }
            let Some(k) = e.chunks.remove(&c) else { continue };
            let tiles = (e.chunk / TILE) as u32;
            unmaps.push(Op { resource: e.resource.clone(), tile: c * tiles, tiles, heap: None });
            back.push(k.tiles);
            S[S_MAPPED].fetch_sub(1, Ordering::Relaxed);
            S[S_UNMAPS].fetch_add(1, Ordering::Relaxed);
            S[S_HELD].fetch_sub(e.chunk, Ordering::Relaxed);
        }
        for id in std::mem::take(dead) {
            let Some(e) = buffers.remove(&id) else { continue };
            let tiles = (e.chunk / TILE) as u32;
            for (c, k) in e.chunks {
                unmaps.push(Op { resource: e.resource.clone(), tile: c * tiles, tiles, heap: None });
                back.push(k.tiles);
                S[S_MAPPED].fetch_sub(1, Ordering::Relaxed);
                S[S_UNMAPS].fetch_add(1, Ordering::Relaxed);
                S[S_HELD].fetch_sub(e.chunk, Ordering::Relaxed);
            }
            S[S_RESERVED].fetch_sub(e.width, Ordering::Relaxed);
            S[S_BUFFERS].fetch_sub(1, Ordering::Relaxed);
            ended.push(e.resource);
        }
        PENDING.store(!to_map.is_empty() || !idle.is_empty() || !dead.is_empty(), Ordering::Release);
    }
    if !unmaps.is_empty() {
        update(queue, &mut unmaps);
    }
    if !maps.is_empty() {
        update(queue, &mut maps);
    }
    // The buffers before their pieces: no buffer left maps a piece given back.
    if !back.is_empty() || !ended.is_empty() {
        crate::host::retire((ended, back));
    }
}

/// `ops` on `queue`: one `UpdateTileMappings` a buffer and heap (to NULL: a buffer).
fn update(queue: &ID3D12CommandQueue, ops: &mut [Op]) {
    let key = |o: &Op| (o.resource.as_raw() as usize, o.heap.as_ref().map_or(0, |h| h.0.as_raw() as usize));
    ops.sort_by_key(key);
    for group in ops.chunk_by(|a, b| key(a) == key(b)) {
        let coords: Vec<D3D12_TILED_RESOURCE_COORDINATE> =
            group.iter().map(|o| D3D12_TILED_RESOURCE_COORDINATE { X: o.tile, Y: 0, Z: 0, Subresource: 0 }).collect();
        let sizes: Vec<D3D12_TILE_REGION_SIZE> = group
            .iter()
            .map(|o| D3D12_TILE_REGION_SIZE { NumTiles: o.tiles, UseBox: false.into(), ..Default::default() })
            .collect();
        let flags: Vec<D3D12_TILE_RANGE_FLAGS> = group
            .iter()
            .map(|o| if o.heap.is_some() { D3D12_TILE_RANGE_FLAG_NONE } else { D3D12_TILE_RANGE_FLAG_NULL })
            .collect();
        let offsets: Vec<u32> = group.iter().map(|o| o.heap.as_ref().map_or(0, |h| h.1)).collect();
        let counts: Vec<u32> = group.iter().map(|o| o.tiles).collect();
        let n = group.len() as u32;
        // SAFETY: the host's queue, a live reserved buffer and heap; arrays of `n` each; the
        // regions lie in the buffer and the heap ranges in the heap (pieces of it).
        unsafe {
            queue.UpdateTileMappings(
                &group[0].resource,
                n,
                Some(coords.as_ptr()),
                Some(sizes.as_ptr()),
                group[0].heap.as_ref().map(|h| &h.0),
                n,
                Some(flags.as_ptr()),
                Some(offsets.as_ptr()),
                Some(counts.as_ptr()),
                D3D12_TILE_MAPPING_FLAG_NONE,
            );
        }
    }
}

/// The counts for the log line: reserved buffers alive, their MiB, MiB with memory, chunks
/// mapped, buffers made whole instead, spans refused, chunks mapped and unmapped since the
/// start, heap MiB made and free.
pub(crate) fn counts() -> [u64; 10] {
    let g = |i: usize| S[i].load(Ordering::Relaxed);
    [
        g(S_BUFFERS),
        g(S_RESERVED) >> 20,
        g(S_HELD) >> 20,
        g(S_MAPPED),
        g(S_WHOLE),
        g(S_REFUSED),
        g(S_MAPS),
        g(S_UNMAPS),
        HEAP_BYTES.load(Ordering::Relaxed) >> 20,
        HEAP_FREE.load(Ordering::Relaxed) >> 20,
    ]
}
