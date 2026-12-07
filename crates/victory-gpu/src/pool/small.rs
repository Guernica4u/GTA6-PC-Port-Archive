//! Small upload buffers placed in blocks made once
//! (`VICTORY_SMALL_BUFFER_POOL=1`; off until an A/B has shown it).
//!
//! After readmet3xt-lab/foxhound #547 ("small upload and shared buffers placed
//! in blocks"), which took it from ProjectLeonida/mandy 0a2c75d84 and
//! b759677d8 (NotRexed), after trustno1-coder/VIctory-NVIDIA 95509b9: the
//! upload half of that win. The shared half is already here, in
//! [`crate::shared_pool`] (`VICTORY_SHARED_POOL`): write-back L0 buffers are
//! placed in 64 MiB (16 MiB on small RAM) slabs made once.
//!
//! [`crate::host::Host::upload_buffer`] made a committed resource for every
//! upload buffer: an allocation, `MakeResident` and a mapping, on the thread
//! that asked (the title's threads that translate its lists, the submitting
//! lane). foxhound measured 63 upload buffers a second at 1.6 ms each, 14.5 ms
//! a second with the pool, and the frame 1.5 ms shorter walking (RTX 4060 Ti).
//!
//! A buffer of up to [`MOST`] bytes is now a placed resource in a [`super::BLOCK`]
//! of the upload heap made once, made resident and waited for once; its piece
//! is one placement and one mapping, and it starts zeroed as a buffer of its
//! own did.
//!
//! A piece comes back when the device destroys the buffer (an object of ours
//! that the buffer holds says so) and only once every submission begun or
//! queued by then has run ([`crate::host::retire`]): nothing is given back
//! from inside the device's release under a pool lock it could not take. A
//! piece used before is zeroed by the CPU before it is handed out again. Empty
//! blocks kept: [`KEPT`], fewer while memory is pressured, none when commit is
//! critical ([`super::room`]).

use std::ffi::c_void;
use std::sync::Mutex;
#[cfg(test)]
use std::sync::atomic::AtomicU8;
use std::sync::atomic::{AtomicU32, Ordering};

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC;
use windows::core::{GUID, HRESULT, IUnknown, Interface};

use super::BLOCK;

/// The largest buffer placed in a block.
pub(crate) const MOST: u64 = 4 << 20;
/// Empty blocks kept while there is room.
pub(crate) const KEPT: usize = 2;
/// Where a piece lies in a block: whole 64 KiB, as a buffer of its own takes.
const SLOT: u64 = 64 << 10;
/// Slots in a block.
const SLOTS: u32 = (BLOCK / SLOT) as u32;

/// Whether small upload buffers are placed in blocks (off unless
/// `VICTORY_SMALL_BUFFER_POOL=1`; `VICTORY_AB` can name it).
pub(crate) fn on() -> bool {
    #[cfg(test)]
    match ON_IN_TEST.load(Ordering::Relaxed) {
        1 => return false,
        2 => return true,
        _ => {}
    }
    let on = crate::asked!("VICTORY_SMALL_BUFFER_POOL");
    if on {
        static SAID: std::sync::OnceLock<()> = std::sync::OnceLock::new();
        if SAID.set(()).is_ok() {
            tracing::info!(
                "small upload buffers are placed in blocks made once (VICTORY_SMALL_BUFFER_POOL)"
            );
        }
    }
    on
}

/// A test's choice for [`on`]: 0 the switch, 1 off, 2 on.
#[cfg(test)]
static ON_IN_TEST: AtomicU8 = AtomicU8::new(0);

/// The bytes a buffer of `size` takes in a block, if it is placed in one.
fn piece_len(size: u64) -> Option<u64> {
    if size > MOST {
        return None;
    }
    Some(size.max(1).next_multiple_of(SLOT))
}

/// The free stretches of a block, in slots: first and count, sorted and
/// those that touch joined; and which slots a piece has ever lain in (those
/// used before are not zeros).
#[derive(Default)]
struct Space {
    total: u32,
    free: Vec<(u32, u32)>,
    ever: Vec<u64>,
}

impl Space {
    fn new(slots: u32) -> Space {
        let free = if slots == 0 {
            Vec::new()
        } else {
            vec![(0, slots)]
        };
        Space {
            total: slots,
            free,
            ever: vec![0; slots.div_ceil(64) as usize],
        }
    }

    /// Takes `slots` slots, the lowest there is room at: where they begin,
    /// and whether no piece ever lay in them.
    fn take(&mut self, slots: u32) -> Option<(u32, bool)> {
        if slots == 0 {
            return None;
        }
        let at = self.free.iter().position(|&(_, count)| count >= slots)?;
        let (first, count) = self.free[at];
        let fresh =
            !(first..first + slots).any(|s| (self.ever[(s / 64) as usize] >> (s % 64)) & 1 != 0);
        for s in first..first + slots {
            self.ever[(s / 64) as usize] |= 1 << (s % 64);
        }
        if count == slots {
            self.free.remove(at);
        } else {
            self.free[at] = (first + slots, count - slots);
        }
        Some((first, fresh))
    }

    /// Gives `slots` slots from `first` back, joined with what touches them.
    fn give(&mut self, first: u32, slots: u32) {
        if slots == 0 || first + slots > self.total {
            return;
        }
        let at = self.free.partition_point(|&(start, _)| start < first);
        self.free.insert(at, (first, slots));
        if at + 1 < self.free.len() && self.free[at].0 + self.free[at].1 == self.free[at + 1].0 {
            let (_, count) = self.free[at + 1];
            self.free[at].1 += count;
            self.free.remove(at + 1);
        }
        if at > 0 && self.free[at - 1].0 + self.free[at - 1].1 == self.free[at].0 {
            let (_, count) = self.free[at];
            self.free[at - 1].1 += count;
            self.free.remove(at);
        }
    }

    /// Nothing lies in the block.
    fn empty(&self) -> bool {
        self.free.len() == 1 && self.free[0] == (0, self.total)
    }
}

/// A piece of a block: its block, first slot and slots.
#[derive(Clone, Copy)]
struct Piece {
    block: u64,
    first: u32,
    slots: u32,
}

struct Block {
    id: u64,
    heap: ID3D12Heap,
    space: Space,
}

struct Blocks {
    next: u64,
    list: Vec<Block>,
}

static POOL: Mutex<Blocks> = Mutex::new(Blocks {
    next: 1,
    list: Vec::new(),
});

/// A piece of `slots` slots, from a block with room or from a block made
/// here; and whether it was never used before.
fn take(device: &ID3D12Device, slots: u32) -> Option<(Piece, ID3D12Heap, bool)> {
    {
        let mut pool = POOL.lock().unwrap_or_else(|e| e.into_inner());
        for block in &mut pool.list {
            if let Some((first, fresh)) = block.space.take(slots) {
                let heap = block.heap.clone();
                return Some((
                    Piece {
                        block: block.id,
                        first,
                        slots,
                    },
                    heap,
                    fresh,
                ));
            }
        }
    }
    // (Made outside the lock: making a heap is driver work.)
    let heap = block(device)?;
    let mut pool = POOL.lock().unwrap_or_else(|e| e.into_inner());
    let id = pool.next;
    pool.next = id.wrapping_add(1).max(1);
    let mut space = Space::new(SLOTS);
    let (first, fresh) = space.take(slots)?;
    pool.list.push(Block {
        id,
        heap: heap.clone(),
        space,
    });
    Some((
        Piece {
            block: id,
            first,
            slots,
        },
        heap,
        fresh,
    ))
}

/// Gives a piece back; empty blocks past [`KEPT`] go.
fn give(piece: Piece) {
    let mut dropped: Vec<ID3D12Heap> = Vec::new();
    {
        let mut pool = POOL.lock().unwrap_or_else(|e| e.into_inner());
        let Some(at) = pool.list.iter().position(|block| block.id == piece.block) else {
            return;
        };
        pool.list[at].space.give(piece.first, piece.slots);
        if pool.list[at].space.empty() && pool.list.len() > KEPT {
            dropped.push(pool.list.swap_remove(at).heap);
        }
    }
    // (The heaps' memory goes outside the pool's lock.)
    drop(dropped);
}

/// Forgets empties past `limit` (asked once a second, [`super::room`]).
pub(crate) fn room(limit: usize) {
    let dropped: Vec<ID3D12Heap> = {
        let mut pool = POOL.lock().unwrap_or_else(|e| e.into_inner());
        let mut dropped = Vec::new();
        let mut i = 0;
        while i < pool.list.len() {
            if pool.list[i].space.empty() && pool.list.len() - dropped.len() > limit {
                dropped.push(pool.list.swap_remove(i).heap);
            } else {
                i += 1;
            }
        }
        dropped
    };
    drop(dropped);
}

/// A buffer's piece on its way back: to its block when the submissions that
/// may still read it have run.
struct Back {
    piece: Piece,
}

impl Drop for Back {
    fn drop(&mut self) {
        give(self.piece);
    }
}

/// The object a placed buffer holds: when the device releases it, the buffer
/// is gone.
#[repr(C)]
struct Reclaim {
    methods: &'static [*const (); 3],
    references: AtomicU32,
    piece: Piece,
}

struct Methods([*const (); 3]);
// SAFETY: function addresses only.
unsafe impl Sync for Methods {}

static RECLAIM: Methods = Methods([
    query as *const (),
    add_ref as *const (),
    release as *const (),
]);

unsafe extern "system" fn query(
    this: *mut c_void,
    iid: *const GUID,
    out: *mut *mut c_void,
) -> HRESULT {
    const E_NOINTERFACE: HRESULT = HRESULT(0x8000_4002_u32 as i32);
    // SAFETY: COM's arguments, as the other objects of ours answer them.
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
    E_NOINTERFACE
}

unsafe extern "system" fn add_ref(this: *mut c_void) -> u32 {
    // SAFETY: `this` is a live `Reclaim`.
    unsafe {
        (*this.cast::<Reclaim>())
            .references
            .fetch_add(1, Ordering::Relaxed)
            + 1
    }
}

unsafe extern "system" fn release(this: *mut c_void) -> u32 {
    // SAFETY: `this` is a live `Reclaim`; the last reference frees the box it
    // was made as. (The device may call this on any thread, under its own
    // locks: no lock of the pool is taken here.)
    unsafe {
        let left = (*this.cast::<Reclaim>())
            .references
            .fetch_sub(1, Ordering::AcqRel)
            - 1;
        if left == 0 {
            let gone = Box::from_raw(this.cast::<Reclaim>());
            // (Its piece waits for the submissions that may still read it.)
            crate::host::retire(Back { piece: gone.piece });
        }
        left
    }
}

/// Makes `buffer` give its piece back when the device destroys it. `false`:
/// it cannot, and the piece stays taken.
fn give_back_with(buffer: &ID3D12Resource, piece: Piece) -> bool {
    const KEY: GUID = GUID::from_u128(0x4a1d_6c2f_9b73_4e08_a5c1_7f30_d82b_6e91);
    let raw = Box::into_raw(Box::new(Reclaim {
        methods: &RECLAIM.0,
        references: AtomicU32::new(1),
        piece,
    }));
    // SAFETY: a COM object of ours with one reference, which this takes and
    // drops at the end; the buffer takes its own.
    unsafe {
        let object = IUnknown::from_raw(raw.cast());
        if buffer.SetPrivateDataInterface(&KEY, &object).is_err() {
            // Never given back: nothing is reused under a buffer that may be
            // alive.
            std::mem::forget(object);
            return false;
        }
    }
    true
}

/// A block of the upload heap, resident and mapped for the card; none while
/// the PC's commit is critical.
fn block(device: &ID3D12Device) -> Option<ID3D12Heap> {
    if crate::residency::critical_commit() {
        return None;
    }
    let desc = D3D12_HEAP_DESC {
        SizeInBytes: BLOCK,
        Properties: D3D12_HEAP_PROPERTIES {
            Type: D3D12_HEAP_TYPE_UPLOAD,
            ..Default::default()
        },
        Alignment: 0,
        Flags: D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS | crate::host::not_resident(),
    };
    let mut heap: Option<ID3D12Heap> = None;
    // SAFETY: plain creation.
    if let Err(e) = unsafe { device.CreateHeap(&desc, &mut heap) } {
        crate::residency::allocation_error(&e);
        tracing::warn!(error = %e, "no block of small upload buffers");
        return None;
    }
    let heap = heap?;
    if let Err(e) = crate::host::resident(device, &heap).and_then(|()| crate::host::mapped(device))
    {
        tracing::warn!(error = %e, "a block of small upload buffers is not resident");
        return None;
    }
    Some(heap)
}

/// A buffer of `size` bytes placed in a block, mapped and all zeros, and its
/// piece; `None`: too big, or the host refused.
fn place(device: &ID3D12Device, size: u64) -> Option<(ID3D12Resource, *mut u8)> {
    let len = piece_len(size)?;
    let slots = (len / SLOT) as u32;
    let (piece, heap, fresh) = take(device, slots)?;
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
    let mut made: Option<ID3D12Resource> = None;
    let mut data = std::ptr::null_mut();
    // SAFETY: the piece is no one else's; the heap lives while a piece of it
    // is taken (and the buffer holds it too).
    let result = unsafe {
        device
            .CreatePlacedResource(
                &heap,
                u64::from(piece.first) * SLOT,
                &desc,
                D3D12_RESOURCE_STATE_GENERIC_READ,
                None,
                &mut made,
            )
            .and_then(|()| {
                made.as_ref()
                    .ok_or_else(windows::core::Error::empty)?
                    .Map(0, None, Some(&mut data))
            })
    };
    let buffer = match (result, made) {
        (Ok(()), Some(buffer)) if !data.is_null() => buffer,
        (result, made) => {
            if let Err(e) = result {
                tracing::warn!(error = %e, size, "no small upload buffer placed in a block");
            }
            // (Never seen by the card: the piece is free at once.)
            drop(made);
            give(piece);
            return None;
        }
    };
    if !give_back_with(&buffer, piece) {
        return None;
    }
    let data = data.cast::<u8>();
    if !fresh && size > 0 {
        // SAFETY: the mapping holds the buffer's bytes, ours alone, and a
        // buffer of its own started as zeros.
        unsafe { std::ptr::write_bytes(data, 0, size as usize) };
    }
    #[cfg(feature = "diagnostics")]
    crate::book::made(&buffer, || "an upload buffer in a block".into());
    Some((buffer, data))
}

/// A buffer of `size` bytes placed in a block and mapped, if small upload
/// buffers are pooled ([`on`]) and it is small enough; `None`: the caller
/// makes one of its own.
pub(crate) fn upload(device: &ID3D12Device, size: u64) -> Option<(ID3D12Resource, *mut u8)> {
    if !on() {
        return None;
    }
    place(device, size)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A buffer takes whole 64 KiB pieces, and only up to [`MOST`].
    #[test]
    fn block_sizing_is_whole_slots_up_to_the_largest() {
        assert_eq!(
            piece_len(0),
            Some(SLOT),
            "an empty buffer still takes one slot"
        );
        assert_eq!(piece_len(1), Some(SLOT));
        assert_eq!(piece_len(SLOT), Some(SLOT));
        assert_eq!(piece_len(SLOT + 1), Some(2 * SLOT));
        assert_eq!(piece_len(MOST - 1), Some(MOST));
        assert_eq!(piece_len(MOST), Some(MOST));
        assert_eq!(piece_len(MOST + 1), None);
        assert_eq!(piece_len(u64::MAX), None);
        // A block holds a whole number of pieces, none of them over half of it.
        assert_eq!(SLOTS, 1024);
        assert_eq!(u64::from(SLOTS) * SLOT, BLOCK);
    }

    /// Pieces pack into one block, are reused only once given back, and a
    /// block gone empty takes any size again.
    #[test]
    fn pieces_pack_into_a_block_and_are_joined_again() {
        let mut space = Space::new(8);
        assert_eq!(space.take(3), Some((0, true)));
        assert_eq!(space.take(3), Some((3, true)));
        assert_eq!(space.take(3), None, "only two slots are left");
        // Given back, the lowest room is used again, not fresh.
        space.give(3, 3);
        assert_eq!(space.take(3), Some((3, false)));
        assert_eq!(space.take(1), Some((6, true)));
        assert_eq!(space.take(1), Some((7, true)));
        assert_eq!(space.take(1), None, "the block is full");
        // All of it back, and joined into one stretch.
        for (first, slots) in [(6, 1), (7, 1), (3, 3), (0, 3)] {
            space.give(first, slots);
        }
        assert!(space.empty());
        // The whole block again, its slots all used before (not zeros).
        assert_eq!(space.take(8), Some((0, false)));
        assert_eq!(space.take(1), None);
    }

    /// A piece never lies over another, whatever the order of goes.
    #[test]
    fn pieces_never_overlap() {
        let mut space = Space::new(16);
        let mut taken: Vec<(u32, u32)> = Vec::new();
        for slots in [3, 5, 1, 4, 3] {
            let (first, _) = space.take(slots).expect("room");
            for &(other, n) in &taken {
                assert!(
                    first + slots <= other || other + n <= first,
                    "{first}+{slots} over {other}+{n}"
                );
            }
            taken.push((first, slots));
        }
        assert_eq!(taken.iter().map(|&(_, n)| n).sum::<u32>(), 16);
        for &(first, slots) in &taken {
            space.give(first, slots);
        }
        assert!(space.empty());
    }

    /// The packing decision: off, too big, or a piece of a block.
    #[test]
    fn the_packing_decision_is_the_switch_and_the_size() {
        ON_IN_TEST.store(1, Ordering::Relaxed);
        assert!(!on(), "off by default");
        ON_IN_TEST.store(2, Ordering::Relaxed);
        assert!(on(), "on when asked for");
        ON_IN_TEST.store(0, Ordering::Relaxed);
    }
}
