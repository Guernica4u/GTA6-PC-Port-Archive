//! The title's ray-tracing structure memory as host buffers (`VICTORY_HW_RT=1`,
//! `VICTORY_HW_RT_MEM`, on unless `0`).
//!
//! Every block of structure memory the title asks for goes through one function,
//! `xmem_alloc_wc_256_or_break(size)` (the structure arena's block, each top level's,
//! the cube's and the quad's), and comes back through `xmem_free_bvh(memory)`, which
//! every caller delays past the GPU's last use. With both detoured
//! (`victory_hle` places them), each block is a host buffer in the structures' state
//! and the title is given its card address ([`block`]); the title's own allocator
//! over its arena's block then hands out card addresses. A structure the title builds
//! is named by the address it gave it, so a host build goes into the title's own
//! range of a block ([`range_at`]) and a top level's instances already name host
//! structures. Lifetime is the title's: a structure ends when the title frees its
//! range or its block ([`freed`]), never by a guess.
//!
//! Ported from larp (`crates/larp-gpu/src/rt.rs` `block`, `freed`, `range_at`, and
//! `crates/larp-gpu/src/bvh.rs` `handed_out`, `in_arena`; gamingwithhomie/larp,
//! GPL-3.0-or-later). A block is a reserved buffer where the card has tiled resources
//! (`crate::sparse`): each structure holds a span of its bytes, so card memory is mapped
//! only where structures lie; else, or with `VICTORY_HW_RT_WHOLE=1`, it is made whole.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

use std::sync::Arc;

use windows::Win32::Graphics::Direct3D12::{D3D12_RESOURCE_STATE_RAYTRACING_ACCELERATION_STRUCTURE, ID3D12Resource};

use crate::sparse::Sparse;

/// A reserved block's chunk: 64 KiB, D3D12's tile (larp's `BLOCK_CHUNK`).
const BLOCK_CHUNK: u64 = 64 << 10;

/// Whether the title's structure memory is to be host buffers: hardware ray tracing
/// asked for, and `VICTORY_HW_RT_MEM` not `0`.
pub fn requested() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        crate::hwrt::requested() && std::env::var_os("VICTORY_HW_RT_MEM").is_none_or(|v| v != "0")
    })
}

/// Set once both memory functions are detoured: only then are blocks host buffers.
static HOOKED: AtomicUsize = AtomicUsize::new(0);

/// The title's `g_mem_bvh_arena_q` (an allocator object or null) in the image, 0: not known.
static ARENA: AtomicUsize = AtomicUsize::new(0);

/// The detours are in place; `arena` is the address of the title's arena global.
pub fn now_hooked(arena: usize) {
    ARENA.store(arena, Ordering::Release);
    HOOKED.store(1, Ordering::Release);
    tracing::info!(
        "host ray tracing: the title's structure memory is host buffers (xmem_alloc_wc_256_or_break, xmem_free_bvh \
         detoured)"
    );
}

/// Whether the detours are in place.
pub fn hooked() -> bool {
    HOOKED.load(Ordering::Acquire) != 0
}

const C_MADE: usize = 0;
const C_RELEASED: usize = 1;
const C_TITLE: usize = 2;
const C_FREED_ARENA: usize = 3;
const C_FREED_NEITHER: usize = 4;
const C_ASIDE: usize = 5;
static C: [AtomicU64; 6] = [const { AtomicU64::new(0) }; 6];

/// A block of the title's structure memory that is a host buffer.
struct Block {
    resource: ID3D12Resource,
    /// The reserved buffer it is (`crate::sparse`); `None` for a block made whole.
    sparse: Option<Arc<Sparse>>,
    /// The size the title asked for.
    len: u64,
}

/// The blocks alive by card address, and the addresses of blocks the title's own
/// function made where no buffer could be made (title memory: no structure is built
/// there, and their free is the title's).
struct Blocks {
    by_gpu: BTreeMap<u64, Block>,
    title: BTreeSet<u64>,
}

// SAFETY: D3D12 objects are free-threaded.
unsafe impl Send for Blocks {}

static BLOCKS: Mutex<Blocks> = Mutex::new(Blocks { by_gpu: BTreeMap::new(), title: BTreeSet::new() });

fn blocks() -> std::sync::MutexGuard<'static, Blocks> {
    BLOCKS.lock().unwrap_or_else(|e| e.into_inner())
}

/// Buffers made one after another that met process memory, at most, before the making is
/// given up.
const ASIDE_MOST: usize = 16;

/// Whether any of `[at, at + len)` is an address of this process's memory (reserved or
/// committed). The layer takes title addresses as CPU addresses in places; a card address
/// that is one too could be read as title memory. larp keeps its blocks clear of its
/// streamed memory's range for the same reason (`structure_buffer`).
fn meets_process_memory(at: u64, len: u64) -> bool {
    use windows_sys::Win32::System::Memory::{MEM_FREE, MEMORY_BASIC_INFORMATION, VirtualQuery};
    let end = at.saturating_add(len);
    let mut p = at;
    while p < end {
        // SAFETY: plain data, all zeros valid.
        let mut info: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
        // SAFETY: a query of an address; nothing is read there.
        let got = unsafe { VirtualQuery(p as *const _, &mut info, size_of::<MEMORY_BASIC_INFORMATION>()) };
        if got == 0 {
            // Above the user range, or not queryable: not process memory.
            return false;
        }
        if info.State != MEM_FREE {
            return true;
        }
        let next = info.BaseAddress as u64 + info.RegionSize as u64;
        if next <= p {
            return false;
        }
        p = next;
    }
    false
}

/// A host buffer of `size` bytes in the structures' state whose card range is no
/// process address ([`meets_process_memory`]); one that is, is kept aside until another
/// is made, then released, so that the next is not the same range again. A reserved buffer
/// (`crate::sparse`, mapped chunk by chunk where structures lie) where the card can, else one
/// made whole.
#[allow(clippy::type_complexity)]
fn structure_buffer(size: u64) -> Option<(ID3D12Resource, Option<Arc<Sparse>>)> {
    let mut aside = Vec::new();
    loop {
        let made = match Sparse::new(size, BLOCK_CHUNK, D3D12_RESOURCE_STATE_RAYTRACING_ACCELERATION_STRUCTURE) {
            Some(s) => (s.resource().clone(), Some(s)),
            None => {
                crate::sparse::whole();
                (crate::hwrt::structure_block_buffer(size)?, None)
            }
        };
        // SAFETY: a live buffer.
        let (gpu, width) = unsafe { (made.0.GetGPUVirtualAddress(), made.0.GetDesc().Width) };
        if !meets_process_memory(gpu, width) {
            return Some(made);
        }
        C[C_ASIDE].fetch_add(1, Ordering::Relaxed);
        if aside.len() >= ASIDE_MOST {
            tracing::warn!(
                tries = ASIDE_MOST + 1,
                size,
                "host ray tracing: every structure buffer made met process memory; none is made"
            );
            return None;
        }
        aside.push(made);
    }
}

/// In place of `xmem_alloc_wc_256_or_break(size)`: a host buffer of `size` bytes in the
/// structures' state, and its card address, the name the title uses for the block from now
/// on. The title's own function (`title`) makes it when the detours are not in place or the
/// host has no ray tracing, and where no buffer could be made (title memory, in which no
/// structure is built: rather than a null the title breaks on).
pub fn block(size: u64, title: impl FnOnce(u64) -> u64) -> u64 {
    if !hooked() || !crate::hwrt::active() {
        return title(size);
    }
    let Some((resource, sparse)) = structure_buffer(size) else {
        C[C_TITLE].fetch_add(1, Ordering::Relaxed);
        static SAID: std::sync::Once = std::sync::Once::new();
        SAID.call_once(|| {
            tracing::warn!(
                size,
                "host ray tracing: no buffer for a block of the title's structure memory; the title's function makes \
                 it in title memory, and no structure is built in it"
            );
        });
        let at = title(size);
        if at != 0 {
            blocks().title.insert(at);
        }
        return at;
    };
    // SAFETY: a live buffer.
    let gpu = unsafe { resource.GetGPUVirtualAddress() };
    blocks().by_gpu.insert(gpu, Block { resource, sparse, len: size });
    C[C_MADE].fetch_add(1, Ordering::Relaxed);
    tracing::trace!(at = format_args!("{gpu:#x}"), size, "host ray tracing: a block of structure memory made");
    gpu
}

/// In place of `xmem_free_bvh(at)`: what the title gives back. True: the title's own
/// function runs after (it gives the address to the arena or the write-combined heap).
///
/// - A range the title's arena handed out: the structure there ends, and the arena has the
///   range back by the title's own free.
/// - A block of ours: the structures in it end and its buffer is released once the
///   submissions in flight have run. (The arena's block has the address of the first range
///   the arena can hand out; the arena's size entry tells them apart, 0 for its base when
///   nothing is handed out there, which is so whenever the title frees the block.)
/// - A block the title's function made: the title's.
/// - Anything else: counted, the structure there (if any) ends, and the title's function
///   does what it does with it.
pub fn freed(at: u64) -> bool {
    if at == 0 || !hooked() {
        return true;
    }
    // The title's arena first: its entries take a lock of the title's.
    if in_arena(at) && handed_out(at) != 0 {
        C[C_FREED_ARENA].fetch_add(1, Ordering::Relaxed);
        crate::hwrt::structures_ended(at, 1);
        return true;
    }
    let (block, title) = {
        let mut b = blocks();
        match b.by_gpu.remove(&at) {
            Some(block) => (Some(block), false),
            None => (None, b.title.remove(&at)),
        }
    };
    if let Some(block) = block {
        crate::hwrt::structures_ended(at, block.len);
        C[C_RELEASED].fetch_add(1, Ordering::Relaxed);
        // (a reserved block maps its mapped chunks to NULL and goes at the next
        // submission once no structure's span holds it: `crate::sparse`)
        drop(block.sparse);
        crate::host::retire_resource(block.resource);
        return false;
    }
    if !title {
        C[C_FREED_NEITHER].fetch_add(1, Ordering::Relaxed);
        static SAID: AtomicU64 = AtomicU64::new(0);
        if SAID.fetch_add(1, Ordering::Relaxed) < 8 {
            tracing::warn!(
                at = format_args!("{at:#x}"),
                "host ray tracing: the title frees structure memory at an address that is neither a range its arena \
                 handed out nor a block; the title's function frees it (the first 8 are said)"
            );
        }
        crate::hwrt::structures_ended(at, 1);
    }
    true
}

/// The block a structure the title allocated at `dest` lies in, and the size of the range
/// the title gave it: the arena's size entry for an address in the arena's block (0 for one
/// it did not hand out), the block's size for a block's own address, else 0. `None`: in no
/// block of ours. With a reserved block's buffer, and `dest`'s offset in it. Calls the arena's
/// entries, which take a lock of the title's: call it with no lock of the layer held.
#[allow(clippy::type_complexity)]
pub(crate) fn range_at(dest: u64) -> Option<(ID3D12Resource, u64, Option<(Arc<Sparse>, u64)>)> {
    if !hooked() {
        return None;
    }
    let in_arena = in_arena(dest);
    let handed = if in_arena { handed_out(dest) } else { 0 };
    let b = blocks();
    let (&base, block) = b.by_gpu.range(..=dest).next_back()?;
    if dest >= base + block.len {
        return None;
    }
    let range = if in_arena {
        handed
    } else if dest == base {
        block.len
    } else {
        0
    };
    Some((block.resource.clone(), range, block.sparse.clone().map(|s| (s, dest - base))))
}

/// Reads a `u64` of title memory at `at`; None if it is not readable.
fn read_u64(at: u64) -> Option<u64> {
    if at == 0 {
        return None;
    }
    let mut v = [0u8; 8];
    crate::host::read_into(at as *const u8, &mut v).then(|| u64::from_le_bytes(v))
}

/// The title's arena object and its vtable entry at `slot`; `None` without one (not known
/// for this build, none made yet, or after the device's end).
fn arena_entry(slot: u64) -> Option<(u64, u64)> {
    let global = ARENA.load(Ordering::Acquire) as u64;
    let arena = read_u64(global).filter(|&a| a != 0)?;
    let entry = read_u64(read_u64(arena)? + slot).filter(|&f| f != 0)?;
    Some((arena, entry))
}

/// The size of the range the title's structure arena handed out at `at`, 0 for an address
/// it did not hand out or without an arena (its vtable's +0x48, (this, address), under a
/// lock of the title's).
fn handed_out(at: u64) -> u64 {
    let Some((arena, entry)) = arena_entry(0x48) else { return 0 };
    // SAFETY: the title's allocator's size entry, called as the title calls it.
    let size: extern "system" fn(u64, u64) -> u64 = unsafe { std::mem::transmute(entry as usize) };
    size(arena, at)
}

/// Whether `at` lies in the title's structure arena's block (its vtable's +0xC0, what
/// `xmem_free_bvh` asks); false without an arena.
fn in_arena(at: u64) -> bool {
    let Some((arena, entry)) = arena_entry(0xC0) else { return false };
    // SAFETY: the title's allocator's owns entry, called as `xmem_free_bvh` calls it.
    let owns: extern "system" fn(u64, u64) -> u8 = unsafe { std::mem::transmute(entry as usize) };
    owns(arena, at) != 0
}

/// The counts for the log line: blocks made, released, made by the title, arena ranges
/// freed, frees of neither, buffers set aside.
pub(crate) fn counts() -> [u64; 6] {
    std::array::from_fn(|i| C[i].load(Ordering::Relaxed))
}
