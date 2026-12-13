//! Async-ripened device-local (`DEFAULT`) buffer heap pool (`VICTORY_CARD_POOL=0` disables).
//!
//! Card copies, upload-queue bounce buffers, and indirect scratch buffers up to
//! [`MOST`] (`16 MiB`) are placed inside shared `ID3D12Heap` slabs (`32 MiB` on
//! normal GPUs, `16 MiB` when [`crate::vram::small_card::on()`]) via
//! `CreatePlacedResource`, pre-ripened asynchronously on `victory-card-ripener`
//! using `EnqueueMakeResident` whenever VRAM headroom stays within 75% of budget.
//!
//! Each placed resource carries a COM `SetPrivateDataInterface` reclamation tag
//! (`Reclaim`, matching [`crate::shared_pool`]) keeping refcount at `1` while
//! returning its slab slots automatically as soon as the final GPU fence drops
//! the last reference to the `ID3D12Resource`.

use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use std::sync::{Condvar, Mutex, Once, OnceLock};

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC;
use windows::core::{GUID, HRESULT, IUnknown, Interface};

/// Placement alignment and slot unit (64 KiB).
const SLOT: u64 = 64 << 10;
/// Slab size on normal VRAM GPUs (32 MiB = 512 slots = 8 u64 words).
const BLOCK_NORMAL: u64 = 32 << 20;
/// Slab size on small-VRAM GPUs (16 MiB = 256 slots = 4 u64 words).
const BLOCK_LIMITED: u64 = 16 << 20;
/// Largest buffer eligible for the card pool (`16 MiB` = 256 slots).
pub(crate) const MOST: u64 = 16 << 20;
/// Largest power-of-two buffer placed in a normal slab (`16 MiB` = 256 slots).
const MAX_ONE_NORMAL: u64 = 16 << 20;
/// Largest power-of-two buffer placed in a limited slab (`4 MiB` = 64 slots).
const MAX_ONE_LIMITED: u64 = 4 << 20;
const RIPEN_TARGET_NORMAL: usize = 1;
const RIPEN_TARGET_LIMITED: usize = 0;

fn ripen_max_pct() -> u64 {
    (crate::vram::target_percent() + 2).min(crate::vram::room_percent().saturating_sub(4))
}

/// Whether small/medium buffers are placed in card slabs (`VICTORY_CARD_POOL=0`: off).
pub(crate) fn on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_CARD_POOL").is_none_or(|v| v != "0"))
}

fn slab_config(small_card: bool) -> (u64, u64) {
    if small_card {
        (BLOCK_LIMITED, MAX_ONE_LIMITED)
    } else {
        (BLOCK_NORMAL, MAX_ONE_NORMAL)
    }
}

fn card_ripen_target(
    small_card: bool,
    pressured: bool,
    vram: Option<(u64, u64)>,
    block_bytes: u64,
) -> usize {
    if small_card || pressured {
        return RIPEN_TARGET_LIMITED;
    }
    let Some((budget, used)) = vram else {
        return 0;
    };
    if budget == 0 || used.saturating_add(block_bytes) > budget / 100 * ripen_max_pct() {
        return 0;
    }
    RIPEN_TARGET_NORMAL
}

fn live_vram_pair() -> Option<(u64, u64)> {
    crate::host::host()
        .and_then(|h| h.video_memory_cached())
        .map(|[budget, used, ..]| (budget, used))
}

/// Returns `(residency_done, needs_mapped_sync)` for a pre-allocated slab.
fn slab_ready(begun: u64, finished: u64, residency_done: bool) -> (bool, bool) {
    if !residency_done {
        (false, false)
    } else if begun <= finished {
        (true, false)
    } else {
        (true, true)
    }
}

fn slots_for_size(size: u64, max_one: u64) -> Option<usize> {
    if size == 0 || size > max_one {
        return None;
    }
    let n = size.div_ceil(SLOT) as usize;
    let max_slots = (max_one / SLOT) as usize;
    (n > 0 && n <= max_slots).then_some(n)
}

struct SlabBits {
    used: Vec<u64>,
    ever_used: Vec<u64>,
    free: usize,
    total: usize,
}

impl SlabBits {
    fn new(total_slots: usize) -> Self {
        let words = total_slots / 64;
        Self {
            used: vec![0u64; words],
            ever_used: vec![0u64; words],
            free: total_slots,
            total: total_slots,
        }
    }

    fn range_is_fresh(&self, first: usize, n: usize) -> bool {
        let mut left = n;
        let mut pos = first;
        while left > 0 {
            let w = pos / 64;
            let bit = pos % 64;
            let take = left.min(64 - bit);
            let mask = if take == 64 { u64::MAX } else { ((1u64 << take) - 1) << bit };
            if self.ever_used[w] & mask != 0 {
                return false;
            }
            pos += take;
            left -= take;
        }
        true
    }

    fn set_range(&mut self, first: usize, n: usize, set: bool) {
        let mut left = n;
        let mut pos = first;
        while left > 0 {
            let w = pos / 64;
            let bit = pos % 64;
            let take = left.min(64 - bit);
            let mask = if take == 64 { u64::MAX } else { ((1u64 << take) - 1) << bit };
            if set {
                debug_assert_eq!(self.used[w] & mask, 0);
                self.used[w] |= mask;
                self.ever_used[w] |= mask;
            } else {
                debug_assert_eq!(self.used[w] & mask, mask);
                self.used[w] &= !mask;
            }
            pos += take;
            left -= take;
        }
    }

    /// Reserves `n` contiguous slots (`n` in `1..=self.total`, crossing 64-slot words if needed),
    /// returning `(first_slot, fresh)` where `fresh` is true iff none of those slots were previously used.
    fn take_with_fresh(&mut self, n: usize) -> Option<(usize, bool)> {
        if self.free < n || n == 0 || n > self.total || n > (MOST / SLOT) as usize {
            return None;
        }
        let mut cur_start = 0usize;
        let mut cur_len = 0usize;
        for w in 0..self.used.len() {
            let u = self.used[w];
            if u == u64::MAX {
                cur_len = 0;
                continue;
            }
            if u == 0 {
                if cur_len == 0 {
                    cur_start = w * 64;
                }
                cur_len += 64;
                if cur_len >= n {
                    let fresh = self.range_is_fresh(cur_start, n);
                    self.set_range(cur_start, n, true);
                    self.free -= n;
                    return Some((cur_start, fresh));
                }
                continue;
            }
            let mut bit = 0usize;
            while bit < 64 {
                let zeros = ((u >> bit).trailing_zeros() as usize).min(64 - bit);
                if zeros > 0 {
                    if cur_len == 0 {
                        cur_start = w * 64 + bit;
                    }
                    cur_len += zeros;
                    if cur_len >= n {
                        let fresh = self.range_is_fresh(cur_start, n);
                        self.set_range(cur_start, n, true);
                        self.free -= n;
                        return Some((cur_start, fresh));
                    }
                    bit += zeros;
                    if bit == 64 {
                        break;
                    }
                }
                cur_len = 0;
                let ones = (!(u >> bit)).trailing_zeros() as usize;
                bit += ones.min(64 - bit);
            }
        }
        None
    }

    /// Reserves `n` contiguous slots (`n` in `1..=self.total`, crossing 64-slot words if needed).
    #[cfg_attr(not(test), allow(dead_code))]
    fn take(&mut self, n: usize) -> Option<usize> {
        self.take_with_fresh(n).map(|(first, _)| first)
    }

    /// Releases `n` contiguous slots starting at `first`. Returns true if empty.
    fn give(&mut self, first: usize, n: usize) -> bool {
        self.set_range(first, n, false);
        self.free += n;
        self.free == self.total
    }
}

struct Slab {
    id: u64,
    heap: ID3D12Heap,
    bits: SlabBits,
}

#[derive(Default)]
struct Pool {
    next_id: u64,
    slabs: Vec<Slab>,
}

static POOL: Mutex<Pool> = Mutex::new(Pool {
    next_id: 1,
    slabs: Vec::new(),
});

#[repr(C)]
struct Reclaim {
    methods: &'static [*const (); 3],
    references: AtomicU32,
    slab_id: u64,
    first: usize,
    n: usize,
}

struct Methods([*const (); 3]);
// SAFETY: function pointers only.
unsafe impl Sync for Methods {}

static RECLAIM: Methods = Methods([query as *const (), add_ref as *const (), release as *const ()]);

unsafe extern "system" fn query(this: *mut c_void, iid: *const GUID, out: *mut *mut c_void) -> HRESULT {
    const E_NOINTERFACE: HRESULT = HRESULT(0x8000_4002_u32 as i32);
    // SAFETY: standard COM QueryInterface contract.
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
    // SAFETY: `this` is a live `Reclaim` allocation.
    unsafe { (*this.cast::<Reclaim>()).references.fetch_add(1, Ordering::Relaxed) + 1 }
}

unsafe extern "system" fn release(this: *mut c_void) -> u32 {
    // SAFETY: `this` is a live `Reclaim` allocation; last ref frees it.
    unsafe {
        let left = (*this.cast::<Reclaim>()).references.fetch_sub(1, Ordering::AcqRel) - 1;
        if left == 0 {
            let gone = Box::from_raw(this.cast::<Reclaim>());
            release_slots(gone.slab_id, gone.first, gone.n);
        }
        left
    }
}

struct SendHeap(#[allow(dead_code)] ID3D12Heap);
// SAFETY: D3D12 heaps are free-threaded COM objects.
unsafe impl Send for SendHeap {}

struct SendDevice(ID3D12Device);
// SAFETY: D3D12 devices are free-threaded COM objects.
unsafe impl Send for SendDevice {}
// SAFETY: D3D12 devices are free-threaded COM objects.
unsafe impl Sync for SendDevice {}

struct RipenedSlab {
    heap: ID3D12Heap,
    block_bytes: u64,
    begun: u64,
    residency_val: u64,
}
// SAFETY: D3D12 heaps are free-threaded COM objects.
unsafe impl Send for RipenedSlab {}

static RIPEN_DEVICE: OnceLock<SendDevice> = OnceLock::new();
static RIPENED: Mutex<Vec<RipenedSlab>> = Mutex::new(Vec::new());
static RIPENED_LEN: AtomicUsize = AtomicUsize::new(0);
static RIPEN_WAKE: (Mutex<bool>, Condvar) = (Mutex::new(false), Condvar::new());

fn should_drop_empty(empty_slabs: usize) -> bool {
    empty_slabs > 1
}

fn release_slots(slab_id: u64, first: usize, n: usize) {
    // Drop emptied `ID3D12Heap`s past one warm idle slab outside the pool lock.
    let dropped_heap: Option<ID3D12Heap> = {
        let mut pool = POOL.lock().unwrap_or_else(|e| e.into_inner());
        let mut drop_idx = None;
        let mut empty_here = false;
        let mut idx_here = 0;
        for (i, slab) in pool.slabs.iter_mut().enumerate() {
            if slab.id == slab_id {
                empty_here = slab.bits.give(first, n);
                idx_here = i;
                break;
            }
        }
        if empty_here {
            let empty_slabs = pool.slabs.iter().filter(|s| s.bits.free == s.bits.total).count();
            if should_drop_empty(empty_slabs) {
                drop_idx = Some(idx_here);
            }
        }
        drop_idx.map(|i| pool.slabs.swap_remove(i).heap)
    };
    if let Some(heap) = dropped_heap {
        crate::host::drop_later(vec![SendHeap(heap)]);
    }
}

fn attach_reclaim(buffer: &ID3D12Resource, slab_id: u64, first: usize, n: usize) -> bool {
    const KEY: GUID = GUID::from_u128(0xa4e2_7b90_5c11_4d83_9f04_6e1b_c32a_85d7);
    let raw = Box::into_raw(Box::new(Reclaim {
        methods: &RECLAIM.0,
        references: AtomicU32::new(1),
        slab_id,
        first,
        n,
    }));
    // SAFETY: `raw` is a valid COM object with refcount 1; `from_raw` takes
    // ownership and drops our ref after `SetPrivateDataInterface` adds its own.
    unsafe {
        let obj = IUnknown::from_raw(raw.cast());
        if buffer.SetPrivateDataInterface(&KEY, &obj).is_err() {
            std::mem::forget(obj);
            return false;
        }
    }
    true
}

fn create_slab_heap(
    device: &ID3D12Device,
    block_bytes: u64,
    caller: &'static std::panic::Location<'static>,
) -> Option<ID3D12Heap> {
    let desc = D3D12_HEAP_DESC {
        SizeInBytes: block_bytes,
        Properties: D3D12_HEAP_PROPERTIES {
            Type: D3D12_HEAP_TYPE_DEFAULT,
            ..Default::default()
        },
        Alignment: D3D12_DEFAULT_RESOURCE_PLACEMENT_ALIGNMENT as u64,
        Flags: D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS | crate::host::not_resident(),
    };
    let mut heap: Option<ID3D12Heap> = None;
    // SAFETY: plain device-local D3D12 heap creation.
    if let Err(e) = unsafe { device.CreateHeap(&desc, &mut heap) } {
        tracing::warn!(error = %e, size_mb = block_bytes >> 20, "no heap for card buffers; committed ones are made");
        return None;
    }
    let heap = heap?;
    if let Err(e) = crate::host::resident_at(device, &heap, caller).and_then(|()| crate::host::mapped_at(device, caller)) {
        tracing::warn!(error = %e, size_mb = block_bytes >> 20, "heap for card buffers could not be made resident");
        return None;
    }
    crate::ledger::note(&heap, crate::ledger::slot_at("card buffer pool", caller, true), block_bytes, || {
        format!("a {} MB heap of card buffers", block_bytes >> 20)
    });
    Some(heap)
}

#[track_caller]
fn create_slab_heap_async(device: &ID3D12Device, block_bytes: u64) -> Option<RipenedSlab> {
    let begun = crate::host::submissions().0;
    let desc = D3D12_HEAP_DESC {
        SizeInBytes: block_bytes,
        Properties: D3D12_HEAP_PROPERTIES {
            Type: D3D12_HEAP_TYPE_DEFAULT,
            ..Default::default()
        },
        Alignment: D3D12_DEFAULT_RESOURCE_PLACEMENT_ALIGNMENT as u64,
        Flags: D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS | crate::host::not_resident(),
    };
    let mut heap: Option<ID3D12Heap> = None;
    // SAFETY: plain device-local D3D12 heap creation.
    if let Err(e) = unsafe { device.CreateHeap(&desc, &mut heap) } {
        tracing::warn!(error = %e, size_mb = block_bytes >> 20, "no async card buffer pool heap");
        return None;
    }
    let heap = heap?;
    let residency_val = match crate::host::enqueue_resident(device, &heap) {
        Ok(val) => val,
        Err(e) => {
            tracing::warn!(error = %e, size_mb = block_bytes >> 20, "async card buffer pool heap could not enqueue residency");
            return None;
        }
    };
    crate::ledger::note(&heap, crate::ledger::slot_at("card buffer pool", std::panic::Location::caller(), true), block_bytes, || {
        format!("a {} MB heap of card buffers", block_bytes >> 20)
    });
    Some(RipenedSlab {
        heap,
        block_bytes,
        begun,
        residency_val,
    })
}

fn wake_ripener(device: &ID3D12Device) {
    let _ = RIPEN_DEVICE.get_or_init(|| SendDevice(device.clone()));
    static STARTED: Once = Once::new();
    STARTED.call_once(|| {
        if let Err(e) = std::thread::Builder::new().name("victory-card-ripener".into()).spawn(|| {
            loop {
                {
                    let mut asked = RIPEN_WAKE.0.lock().unwrap_or_else(|e| e.into_inner());
                    while !*asked {
                        asked = RIPEN_WAKE.1.wait(asked).unwrap_or_else(|e| e.into_inner());
                    }
                    *asked = false;
                }
                while let Some(dev) = RIPEN_DEVICE.get() {
                    let small = crate::vram::small_card::on();
                    let (block_bytes, _) = slab_config(small);
                    let target = card_ripen_target(
                        small,
                        crate::residency::pressured(),
                        live_vram_pair(),
                        block_bytes,
                    );
                    if target == 0 {
                        break;
                    }
                    let have = RIPENED
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .iter()
                        .filter(|r| r.block_bytes == block_bytes)
                        .count();
                    if have >= target {
                        break;
                    }
                    let Some(slab) = create_slab_heap_async(&dev.0, block_bytes) else {
                        break;
                    };
                    if card_ripen_target(
                        crate::vram::small_card::on(),
                        crate::residency::pressured(),
                        live_vram_pair(),
                        slab.block_bytes,
                    ) == 0
                    {
                        crate::host::drop_later(vec![SendHeap(slab.heap)]);
                        break;
                    }
                    let mut ripened = RIPENED.lock().unwrap_or_else(|e| e.into_inner());
                    ripened.push(slab);
                    RIPENED_LEN.store(ripened.len(), Ordering::Relaxed);
                }
            }
        }) {
            tracing::warn!(error = %e, "could not start victory-card-ripener thread");
        }
    });
    *RIPEN_WAKE.0.lock().unwrap_or_else(|e| e.into_inner()) = true;
    RIPEN_WAKE.1.notify_one();
}

pub(crate) fn maybe_wake_ripener(device: &ID3D12Device) {
    let small = crate::vram::small_card::on();
    let (block_bytes, _) = slab_config(small);
    let target = card_ripen_target(
        small,
        crate::residency::pressured(),
        live_vram_pair(),
        block_bytes,
    );
    if target > 0 && RIPENED_LEN.load(Ordering::Relaxed) < target {
        wake_ripener(device);
    }
}

fn pop_ripened_slab(
    device: &ID3D12Device,
    block_bytes: u64,
    caller: &'static std::panic::Location<'static>,
) -> Option<ID3D12Heap> {
    let (_, finished) = crate::host::submissions();
    let popped = {
        let mut ripened = RIPENED.lock().unwrap_or_else(|e| e.into_inner());
        let mut exact = None;
        let mut fallback = None;
        for (i, r) in ripened.iter().enumerate() {
            if r.block_bytes != block_bytes {
                continue;
            }
            match slab_ready(r.begun, finished, crate::host::residency_completed(r.residency_val)) {
                (true, false) => {
                    exact = Some((i, false));
                    break;
                }
                (true, true) if fallback.is_none() => {
                    fallback = Some((i, true));
                }
                _ => {}
            }
        }
        exact.or(fallback).map(|(i, needs_mapped_sync)| {
            let slab = ripened.swap_remove(i);
            RIPENED_LEN.store(ripened.len(), Ordering::Relaxed);
            (slab, needs_mapped_sync)
        })
    };
    let (slab, needs_mapped_sync) = popped?;
    maybe_wake_ripener(device);
    if needs_mapped_sync && let Err(e) = crate::host::mapped_at(device, caller) {
        tracing::warn!(error = %e, size_mb = block_bytes >> 20, "card buffer pool ripened heap map failed");
        crate::host::drop_later(vec![SendHeap(slab.heap)]);
        return None;
    }
    Some(slab.heap)
}

struct GrowState {
    in_flight: bool,
    seq: u64,
    last_ok: bool,
}

static GROW: (Mutex<GrowState>, Condvar) = (
    Mutex::new(GrowState {
        in_flight: false,
        seq: 0,
        last_ok: true,
    }),
    Condvar::new(),
);

struct GrowGuard {
    ok: bool,
}

impl Drop for GrowGuard {
    fn drop(&mut self) {
        let mut g = GROW.0.lock().unwrap_or_else(|e| e.into_inner());
        g.in_flight = false;
        g.seq = g.seq.wrapping_add(1);
        g.last_ok = self.ok;
        GROW.1.notify_all();
    }
}

/// A buffer of `size` bytes in the card's own memory that shaders may write
/// and indirect execution may read, starting in the common state (as
/// `Host::uav_buffer` makes one), placed in a shared async-ripened heap;
/// returns `(buffer, recycled)` where `recycled` is `false` for fresh never-used
/// zero-initialized slab slots.
#[track_caller]
pub(crate) fn buffer_ex(device: &ID3D12Device, size: u64) -> Option<(ID3D12Resource, bool)> {
    let small_card = crate::vram::small_card::on();
    let (block_bytes, max_one) = slab_config(small_card);
    if !on() {
        return None;
    }
    let n = slots_for_size(size, max_one)?;
    let caller = std::panic::Location::caller();
    maybe_wake_ripener(device);

    let take_existing = || {
        let mut pool = POOL.lock().unwrap_or_else(|e| e.into_inner());
        pool.slabs
            .iter_mut()
            .find_map(|slab| slab.bits.take_with_fresh(n).map(|(first, fresh)| (slab.id, slab.heap.clone(), first, fresh)))
    };

    // Reserve slots in an existing slab, coalescing concurrent slab growth so
    // parallel workers do not create duplicate resident heaps on cold misses.
    let reserved = loop {
        if let Some(hit) = take_existing() {
            break Some(hit);
        }
        let mut grow = GROW.0.lock().unwrap_or_else(|e| e.into_inner());
        if grow.in_flight {
            let seen = grow.seq;
            while grow.in_flight {
                grow = GROW.1.wait(grow).unwrap_or_else(|e| e.into_inner());
            }
            if !grow.last_ok && grow.seq != seen {
                break None;
            }
            drop(grow);
            continue;
        }
        grow.in_flight = true;
        drop(grow);
        let mut guard = GrowGuard { ok: false };
        if let Some(hit) = take_existing() {
            guard.ok = true;
            break Some(hit);
        }
        let Some(heap) = pop_ripened_slab(device, block_bytes, caller)
            .or_else(|| create_slab_heap(device, block_bytes, caller))
        else {
            break None;
        };
        let total_slots = (block_bytes / SLOT) as usize;
        let mut pool = POOL.lock().unwrap_or_else(|e| e.into_inner());
        let id = pool.next_id;
        pool.next_id = id.wrapping_add(1).max(1);
        let mut bits = SlabBits::new(total_slots);
        let (first, fresh) = bits.take_with_fresh(n)?;
        let heap_clone = heap.clone();
        pool.slabs.push(Slab { id, heap, bits });
        drop(pool);
        guard.ok = true;
        break Some((id, heap_clone, first, fresh));
    };

    let (slab_id, heap, first, fresh) = reserved?;
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Width: size,
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
        ..Default::default()
    };
    let mut buffer: Option<ID3D12Resource> = None;
    // SAFETY: 64 KiB-aligned non-overlapping subrange inside a live resident heap.
    let made = unsafe {
        device.CreatePlacedResource(
            &heap,
            (first as u64) * SLOT,
            &desc,
            D3D12_RESOURCE_STATE_COMMON,
            None,
            &mut buffer,
        )
    };
    if let Err(e) = made {
        tracing::warn!(error = %e, size, "no placed card buffer; a committed one is made");
        release_slots(slab_id, first, n);
        return None;
    }
    let Some(buffer) = buffer else {
        release_slots(slab_id, first, n);
        return None;
    };
    let _ = attach_reclaim(&buffer, slab_id, first, n);
    #[cfg(feature = "diagnostics")]
    crate::book::made(&buffer, || "a pooled unordered access buffer".into());
    Some((buffer, !fresh))
}

/// Convenience wrapper over [`buffer_ex`] returning only the buffer.
#[track_caller]
pub(crate) fn buffer(device: &ID3D12Device, size: u64) -> Option<ID3D12Resource> {
    buffer_ex(device, size).map(|(b, _)| b)
}

/// Drops any completely empty card slabs and queued ripened heaps immediately
/// (called under memory trim / VRAM pressure).
pub(crate) fn trim_empty() {
    let mut dropped: Vec<ID3D12Heap> = {
        let mut pool = POOL.lock().unwrap_or_else(|e| e.into_inner());
        let mut out = Vec::new();
        let mut i = 0;
        while i < pool.slabs.len() {
            if pool.slabs[i].bits.free == pool.slabs[i].bits.total {
                out.push(pool.slabs.swap_remove(i).heap);
            } else {
                i += 1;
            }
        }
        out
    };
    {
        let mut ripened = RIPENED.lock().unwrap_or_else(|e| e.into_inner());
        if !ripened.is_empty() {
            dropped.extend(ripened.drain(..).map(|r| r.heap));
            RIPENED_LEN.store(0, Ordering::Relaxed);
        }
    }
    if !dropped.is_empty() {
        crate::host::drop_later(dropped.into_iter().map(SendHeap).collect());
    }
}

/// Slabs held and bytes of slots currently reserved.
#[cfg(test)]
fn census() -> (usize, u64) {
    let pool = POOL.lock().unwrap_or_else(|e| e.into_inner());
    let used_bytes: u64 = pool
        .slabs
        .iter()
        .map(|s| ((s.bits.total - s.bits.free) as u64) * SLOT)
        .sum();
    (pool.slabs.len(), used_bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slab_bits_alloc_and_reclaim() {
        let mut bits = SlabBits::new(256);
        assert_eq!(bits.take(128), Some(0));
        assert_eq!(bits.take(64), Some(128));
        assert_eq!(bits.take(1), Some(192));
        assert_eq!(bits.take(2), Some(193));
        assert_eq!(bits.take(4), Some(195));
        assert_eq!(bits.take(8), Some(199));
        assert_eq!(bits.take(16), Some(207));
        assert_eq!(bits.take(32), Some(223));
        assert_eq!(bits.free, 1);
        assert_eq!(bits.take(2), None);
        assert_eq!(bits.take(1), Some(255));
        assert_eq!(bits.free, 0);

        // Exact 64 KiB slot rounding within `max_one`.
        assert_eq!(slots_for_size(256, MAX_ONE_NORMAL), Some(1));
        assert_eq!(slots_for_size(1_148_064, MAX_ONE_NORMAL), Some(18));
        assert_eq!(slots_for_size(4_784_128, MAX_ONE_NORMAL), Some(73));
        assert_eq!(slots_for_size(5_242_880, MAX_ONE_NORMAL), Some(80));
        assert_eq!(slots_for_size(8 << 20, MAX_ONE_NORMAL), Some(128));
        assert_eq!(slots_for_size(16 << 20, MAX_ONE_NORMAL), Some(256));
        assert_eq!(slots_for_size((16 << 20) + 1, MAX_ONE_NORMAL), None);
        assert_eq!(slots_for_size((4 << 20) + 1, MAX_ONE_LIMITED), None);

        assert!(!bits.give(128, 64));
        assert_eq!(bits.take(64), Some(128));
        assert!(!bits.give(0, 128));
        assert!(!bits.give(128, 64));
        assert!(!bits.give(192, 1));
        assert!(!bits.give(193, 2));
        assert!(!bits.give(195, 4));
        assert!(!bits.give(199, 8));
        assert!(!bits.give(207, 16));
        assert!(!bits.give(223, 32));
        assert!(bits.give(255, 1));
        assert_eq!(bits.free, 256);

        // Non-power-of-two cross-word allocations pack a 512-slot (32 MiB) slab tightly.
        let mut pack = SlabBits::new(512);
        let a = pack.take(73).expect("73 slots");
        let b = pack.take(80).expect("80 slots cross-word");
        let c = pack.take(128).expect("128 slots across 3 words");
        let d = pack.take(80).expect("80 slots");
        let e = pack.take(80).expect("80 slots");
        assert_eq!((a, b, c, d, e), (0, 73, 153, 281, 361));
        assert_eq!(pack.free, 512 - (73 + 80 + 128 + 80 + 80));
        assert!(!pack.give(b, 80));
        assert_eq!(pack.take(73), Some(73));
        assert!(!pack.give(a, 73));
        assert!(!pack.give(73, 73));
        assert!(!pack.give(c, 128));
        assert!(!pack.give(d, 80));
        assert!(pack.give(e, 80));
        assert_eq!(pack.free, 512);
    }

    #[test]
    fn card_ripen_target_respects_vram_headroom() {
        let budget = 10_000 << 20;
        let block = BLOCK_NORMAL;
        let max_safe = budget / 100 * ripen_max_pct() - block;
        assert_eq!(card_ripen_target(false, false, Some((budget, max_safe)), block), RIPEN_TARGET_NORMAL);
        assert_eq!(card_ripen_target(false, false, Some((budget, max_safe + 1)), block), 0);
        assert_eq!(card_ripen_target(true, false, Some((budget, 0)), BLOCK_LIMITED), 0);
        assert_eq!(card_ripen_target(false, true, Some((budget, 0)), block), 0);
        assert_eq!(card_ripen_target(false, false, None, block), 0);
    }

    #[test]
    fn slab_ready_gates_on_residency_and_submission_boundary() {
        assert_eq!(slab_ready(5, 10, false), (false, false));
        assert_eq!(slab_ready(10, 10, true), (true, false));
        assert_eq!(slab_ready(9, 10, true), (true, false));
        assert_eq!(slab_ready(11, 10, true), (true, true));
    }

    #[test]
    fn a_slot_is_taken_again_only_when_nothing_holds_its_buffer() {
        let Some(host) = crate::host::host() else {
            return;
        };
        let base_used = census().1;
        let at = |r: &ID3D12Resource| unsafe { r.GetGPUVirtualAddress() };
        let held = buffer(&host.device, 64 << 10).expect("placed");
        let place = at(&held);
        let others: Vec<_> = (0..200).map(|_| buffer(&host.device, 256).expect("placed")).collect();
        assert!(others.iter().all(|o| at(o) != place), "a held buffer's slot is not given out");
        drop(others);
        drop(held);
        // COM `SetPrivateDataInterface` reclamation returns slots immediately when dropped.
        assert!(census().1 <= base_used, "dropped buffers' slots are reclaimed automatically");
    }

    #[test]
    fn slab_bits_ever_used_tracks_fresh_vs_recycled() {
        let mut bits = SlabBits::new(128);
        assert_eq!(bits.take_with_fresh(32), Some((0, true)));
        assert_eq!(bits.take_with_fresh(16), Some((32, true)));
        assert!(!bits.give(0, 32));
        // Re-allocating an overlapping range marks it recycled (`fresh = false`).
        assert_eq!(bits.take_with_fresh(16), Some((0, false)));
        assert_eq!(bits.take_with_fresh(16), Some((16, false)));
        // A disjoint never-used tail range is fresh (`fresh = true`).
        assert_eq!(bits.take_with_fresh(16), Some((48, true)));
    }

    #[test]
    fn slab_bits_allocates_and_reclaims_sixteen_mib_span() {
        let mut pack = SlabBits::new(512);
        let big_slots = slots_for_size(16 << 20, MAX_ONE_NORMAL).expect("16 MiB fits in normal slab");
        assert_eq!(big_slots, 256);
        assert_eq!(pack.take_with_fresh(big_slots), Some((0, true)));
        assert_eq!(pack.take_with_fresh(big_slots), Some((256, true)));
        assert_eq!(pack.free, 0);
        assert_eq!(pack.take_with_fresh(1), None);
        assert!(!pack.give(0, big_slots));
        assert_eq!(pack.free, 256);
        assert_eq!(pack.take_with_fresh(big_slots), Some((0, false)));
        assert!(!pack.give(256, big_slots));
        assert!(pack.give(0, big_slots));
        assert_eq!(pack.free, 512);
    }
}
