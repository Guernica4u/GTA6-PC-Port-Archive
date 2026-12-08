//! Small buffers of the card's memory packed into 256 KiB heaps they share,
//! four to a heap.
//!
//! A buffer of 64 KiB made committed is an allocation of 256 KiB on AMD's
//! driver: a Radeon Memory Visualizer trace of a 6-minute drive (RX 6600 XT,
//! 8 GB, driver 26.11.2) had 5,770 such copies alive in 256 KiB allocations
//! each, 1.4 GB of the card's memory for 361 MB of copies (larpcity #3169,
//! adapted to amd-4.6 by larp-amd #716, which this is ported from).
//!
//! Here a buffer of up to [`MOST`] bytes is placed in a heap of [`SLAB`]
//! bytes of the card's memory, buffers only, from the heap's first byte up:
//! four copies of 64 KiB to a heap. A place is used once. The heap is new and
//! made zeroed, so a buffer placed in it starts zeroed as a committed one
//! does, with no clear. A heap a buffer no longer fits into is let go, and
//! each buffer placed in it holds it (private data), so a heap goes with the
//! last of its buffers.
//!
//! Packing saves memory and nothing else, so it is for a card short of it
//! ([`crate::vram::pack_copies`]); elsewhere small card buffers are placed in
//! [`crate::card_pool`]'s blocks of 4 MiB, as before. A buffer that cannot be
//! placed here is placed in a block by `card_pool` (or made committed by its
//! caller).
//!
//! Lock order: [`FILLING`] is taken with no lock of `card_pool`'s held, and
//! under it only the host device is called, to make a heap.

use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use windows::Win32::Graphics::Direct3D12::{
    D3D12_HEAP_DESC, D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS, D3D12_HEAP_PROPERTIES, D3D12_HEAP_TYPE_DEFAULT,
    D3D12_RESOURCE_DESC, D3D12_RESOURCE_DIMENSION_BUFFER, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
    D3D12_RESOURCE_STATE_COMMON, D3D12_TEXTURE_LAYOUT_ROW_MAJOR, ID3D12Device, ID3D12Heap, ID3D12Resource,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC;
use windows::core::{GUID, IUnknown, Interface};

/// A heap's bytes: what an AMD driver gives a committed buffer of 64 KiB.
pub(crate) const SLAB: u64 = 256 << 10;
/// The largest buffer packed. One of a whole heap's bytes saves nothing.
pub(crate) const MOST: u64 = SLAB - STEP;
/// The step a buffer is placed on in a heap
/// (`D3D12_DEFAULT_RESOURCE_PLACEMENT_ALIGNMENT`).
const STEP: u64 = 64 << 10;

/// Where the next buffer goes in the heap being filled.
#[derive(Debug, Default)]
struct Cutter {
    used: u64,
}

impl Cutter {
    /// The offset of a buffer of `size` bytes in the heap, from where the
    /// last buffer ended; `None` where it does not fit (a new heap is due).
    fn cut(&mut self, size: u64) -> Option<u64> {
        let size = size.max(1).next_multiple_of(STEP);
        let at = self.used;
        if size > MOST || at + size > SLAB {
            return None;
        }
        self.used = at + size;
        Some(at)
    }
}

/// Whether a buffer of `size` bytes is one to pack.
fn packed(size: u64) -> bool {
    size.max(1).next_multiple_of(STEP) <= MOST
}

/// The heap being filled.
struct Filling {
    heap: ID3D12Heap,
    cutter: Cutter,
}

static FILLING: Mutex<Option<Filling>> = Mutex::new(None);

/// Buffers placed in heaps here, heaps made, and buffers left to
/// [`crate::card_pool`]'s blocks for a place refused.
static PLACED: AtomicU64 = AtomicU64::new(0);
static HEAPS: AtomicU64 = AtomicU64::new(0);
static REFUSED: AtomicU64 = AtomicU64::new(0);

/// A heap of [`SLAB`] bytes of the card's memory, for buffers only, made
/// zeroed and counted in the ledger until it is let go.
fn make_heap(device: &ID3D12Device, caller: &'static std::panic::Location<'static>) -> Option<ID3D12Heap> {
    let desc = D3D12_HEAP_DESC {
        SizeInBytes: SLAB,
        Properties: D3D12_HEAP_PROPERTIES {
            Type: D3D12_HEAP_TYPE_DEFAULT,
            ..Default::default()
        },
        // D3D12's own alignment, 64 KiB, which is where a buffer may go.
        Alignment: 0,
        Flags: D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS | crate::host::not_resident(),
    };
    let mut heap: Option<ID3D12Heap> = None;
    // SAFETY: plain creation of a device-local heap.
    if let Err(e) = unsafe { device.CreateHeap(&desc, &mut heap) } {
        tracing::warn!(error = %e, "no heap for small card buffers: they are placed in 4 MiB blocks");
        return None;
    }
    let heap = heap?;
    if let Err(e) = crate::host::resident(device, &heap).and_then(|()| crate::host::mapped_at(device, caller)) {
        tracing::warn!(error = %e, "a heap for small card buffers could not be made resident: they are placed in 4 MiB blocks");
        return None;
    }
    crate::host::name(&heap, || "small card buffers, a heap of four".to_owned());
    crate::ledger::note(&heap, crate::ledger::slot_at("copy heaps", caller, true), SLAB, || {
        "a 256 KiB heap of small card buffers".to_owned()
    });
    Some(heap)
}

/// A place for a buffer of `size` bytes: a heap and the offset in it. A new
/// heap where the one being filled has no room.
fn place(
    device: &ID3D12Device,
    size: u64,
    caller: &'static std::panic::Location<'static>,
) -> Option<(ID3D12Heap, u64)> {
    let mut filling = FILLING.lock().unwrap_or_else(|e| e.into_inner());
    place_in(&mut filling, device, size, caller)
}

/// [`place`], with the heap being filled given (its lock held by the
/// caller).
fn place_in(
    filling: &mut Option<Filling>,
    device: &ID3D12Device,
    size: u64,
    caller: &'static std::panic::Location<'static>,
) -> Option<(ID3D12Heap, u64)> {
    if let Some(f) = filling.as_mut()
        && let Some(offset) = f.cutter.cut(size)
    {
        return Some((f.heap.clone(), offset));
    }
    let heap = make_heap(device, caller)?;
    if HEAPS.fetch_add(1, Relaxed) == 0 {
        tracing::info!(
            slab = SLAB,
            most = MOST,
            "small card buffers: buffers of up to {} KiB packed four to a heap of {} KiB of the card's memory they share \
             (an AMD card with a budget under 10 GB, or VICTORY_PACK_COPIES=1)",
            MOST >> 10,
            SLAB >> 10
        );
    }
    let mut cutter = Cutter::default();
    let offset = cutter.cut(size)?;
    *filling = Some(Filling {
        heap: heap.clone(),
        cutter,
    });
    Some((heap, offset))
}

/// A buffer of `size` bytes placed at `offset` of `heap`, as
/// [`Host::uav_buffer`] makes one: unordered access, starting in the common
/// state.
fn place_resource(device: &ID3D12Device, heap: &ID3D12Heap, offset: u64, size: u64) -> Option<ID3D12Resource> {
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Width: size.max(1),
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
        ..Default::default()
    };
    let mut buffer: Option<ID3D12Resource> = None;
    // SAFETY: a buffer at a 64 KiB multiple of a buffer heap, inside it.
    let made = unsafe { device.CreatePlacedResource(heap, offset, &desc, D3D12_RESOURCE_STATE_COMMON, None, &mut buffer) };
    match made {
        Ok(()) => {
            #[cfg(feature = "diagnostics")]
            if let Some(b) = &buffer {
                crate::book::made(b, || "a buffer of a copy heap".into());
            }
            buffer
        }
        Err(e) => {
            tracing::warn!(error = %e, offset, size, "no buffer placed in a heap of small card buffers");
            None
        }
    }
}

/// The buffer of `size` bytes, placed in a heap shared with other buffers at
/// the offset given, where it is small enough for one ([`packed`]); the
/// caller's rule (`crate::vram::pack_copies`) decides whether buffers are
/// packed at all. `None` where it is not packed (the caller places it in a
/// block or makes it committed).
///
/// `caller` is [`crate::card_pool`]'s own caller, for the ledger.
pub(crate) fn buffer(
    device: &ID3D12Device,
    size: u64,
    caller: &'static std::panic::Location<'static>,
) -> Option<ID3D12Resource> {
    if !packed(size) {
        return None;
    }
    let placed = place(device, size, caller).and_then(|(heap, offset)| {
        place_resource(device, &heap, offset, size).filter(|buffer| hold(buffer, &heap))
    });
    match &placed {
        Some(_) => PLACED.fetch_add(1, Relaxed),
        None => REFUSED.fetch_add(1, Relaxed),
    };
    placed
}

/// Buffers placed here, heaps made and places refused, since the start (for
/// [`crate::card_pool`]'s line).
pub(crate) fn counts() -> [u64; 3] {
    [PLACED.load(Relaxed), HEAPS.load(Relaxed), REFUSED.load(Relaxed)]
}

/// `buffer`, placed in `heap`, holds it until the host destroys it. `false`
/// where it cannot be made to (said once): the caller lets the buffer go and
/// it is placed in a block instead.
fn hold(buffer: &ID3D12Resource, heap: &ID3D12Heap) -> bool {
    // {3C7B1E52-9A40-4F0D-8B6E-2D5A91C0F7A3}, as larp-amd #716's.
    const KEY: GUID = GUID::from_u128(0x3c7b1e52_9a40_4f0d_8b6e_2d5a91c0f7a3);
    let Ok(heap) = heap.cast::<IUnknown>() else {
        return false;
    };
    // SAFETY: a plain call on a live object; the host takes a reference of
    // its own to the heap and releases it when it destroys the buffer.
    match unsafe { buffer.SetPrivateDataInterface(&KEY, &heap) } {
        Ok(()) => true,
        Err(e) => {
            static SAID: std::sync::Once = std::sync::Once::new();
            SAID.call_once(|| {
                tracing::warn!(error = %e, "small card buffers: a buffer placed in a heap could not be made to hold it: placed in a block (said once)")
            });
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use windows::core::Interface;

    use super::{Cutter, FILLING, MOST, SLAB, hold, packed, place_in, place_resource};

    const K64: u64 = 64 << 10;

    #[test]
    fn four_copies_of_64_kib_fill_a_heap_and_a_fifth_needs_another() {
        let mut c = Cutter::default();
        assert_eq!(c.cut(K64), Some(0));
        assert_eq!(c.cut(K64), Some(K64));
        assert_eq!(c.cut(K64), Some(2 * K64));
        assert_eq!(c.cut(K64), Some(3 * K64));
        assert_eq!(c.cut(K64), None);
    }

    #[test]
    fn copies_are_placed_on_64_kib_and_never_past_the_heap() {
        let mut c = Cutter::default();
        // A copy's size is on 64 KiB; anything less takes a whole step.
        assert_eq!(c.cut(1), Some(0));
        assert_eq!(c.cut(K64 + 1), Some(K64));
        assert_eq!(c.cut(K64), Some(3 * K64));
        assert_eq!(c.cut(1), None);

        let mut c = Cutter::default();
        assert_eq!(c.cut(3 * K64), Some(0));
        assert_eq!(c.cut(2 * K64), None, "no room left: a new heap");
        assert_eq!(c.cut(K64), Some(3 * K64), "what fits still goes in");
        assert_eq!(c.cut(K64), None);
    }

    #[test]
    fn only_copies_smaller_than_a_heap_are_packed() {
        assert!(packed(0));
        assert!(packed(K64));
        assert!(packed(MOST));
        assert!(!packed(MOST + 1));
        assert!(!packed(SLAB));
        assert!(!packed(16 << 20));
        assert_eq!(Cutter::default().cut(SLAB), None);
    }

    /// The heap being filled takes four buffers of 64 KiB at 64 KiB steps, a
    /// fifth goes to a new heap, and a heap goes when the last buffer placed
    /// in it does (it is held by them, not by us).
    #[test]
    fn heaps_are_filled_in_turn_and_let_go_with_their_last_buffer() {
        let Some(host) = crate::host::host() else { return };
        let caller = std::panic::Location::caller();
        // The heap being filled, ours alone while the test holds its lock.
        let mut filling = FILLING.lock().unwrap_or_else(|e| e.into_inner());
        *filling = None;
        let (heap, offset) = place_in(&mut filling, &host.device, K64, caller).expect("a heap for a copy");
        assert_eq!(offset, 0);
        let mut buffers = Vec::new();
        buffers.push(place_resource(&host.device, &heap, offset, K64).expect("a placed copy"));
        assert!(hold(&buffers[0], &heap));
        for slot in 1..4u64 {
            // The heap being filled takes the next buffer without a new heap.
            let (same, offset) = place_in(&mut filling, &host.device, K64, caller).expect("room in the heap");
            assert!(std::ptr::eq(same.as_raw(), heap.as_raw()), "the heap being filled is used to its end");
            assert_eq!(offset, slot * K64);
            let buffer = place_resource(&host.device, &same, offset, K64).expect("a placed copy");
            assert!(hold(&buffer, &same));
            buffers.push(buffer);
        }
        // (The heap being filled holds it too, as does this test.)
        assert_eq!(crate::host::references(&heap), 2 + buffers.len() as u32);
        // A fifth buffer of 64 KiB does not fit: it gets a heap of its own.
        let (next, offset) = place_in(&mut filling, &host.device, K64, caller).expect("a heap more");
        assert!(!std::ptr::eq(next.as_raw(), heap.as_raw()), "a full heap is not filled past its end");
        assert_eq!(offset, 0);
        // The first heap is held by its four buffers alone now.
        assert_eq!(crate::host::references(&heap), 1 + buffers.len() as u32);
        // ... and let go when the last of them is.
        drop(buffers);
        assert_eq!(crate::host::references(&heap), 1, "a heap goes with its last buffer");
        // A heap being filled is left for the next buffer placed.
        let _ = place_in(&mut filling, &host.device, MOST, caller);
    }
}
