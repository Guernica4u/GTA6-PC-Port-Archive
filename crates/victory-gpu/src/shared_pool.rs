//! Shared write-back (`L0`) buffer heap pool (`VICTORY_SHARED_POOL=0` disables).
//!
//! Title shadow buffers and loose windows (`64 KiB..=8 MiB`) previously called
//! `CreateCommittedResource` + `MakeResident` individually on every new buffer
//! (`6,200+` residency waits / `880+ ms` per driving session). Placing them
//! inside shared `ID3D12Heap` slabs via `CreatePlacedResource` reduces
//! `MakeResident` waits by ~50x while keeping `ID3D12Resource` refcount at `1`
//! (via COM `SetPrivateDataInterface` reclamation, matching [`crate::pool`])
//! so `Shadow::drop` continues returning buffers to `EXACT_SPARE` /
//! `SHARED_RESIDENT_SPARE` cleanly.

use std::ffi::c_void;
use std::sync::{Condvar, Mutex, Once, OnceLock};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC;
use windows::core::{GUID, HRESULT, IUnknown, Interface};

/// Placement alignment and slot unit (64 KiB).
const SLOT: u64 = 64 << 10;
/// Slab size on systems with > 32 GiB RAM (64 MiB = 1024 slots = 16 u64 words).
const BLOCK_NORMAL: u64 = 64 << 20;
/// Slab size on <= 32 GiB RAM systems (16 MiB = 256 slots = 4 u64 words).
const BLOCK_LIMITED: u64 = 16 << 20;
/// Largest power-of-two buffer placed in a normal slab (8 MiB = 128 slots).
const MAX_ONE_NORMAL: u64 = 8 << 20;
/// Largest power-of-two buffer placed in a limited-RAM slab (4 MiB = 64 slots).
const MAX_ONE_LIMITED: u64 = 4 << 20;
const RIPEN_TARGET_NORMAL: usize = 8;
const RIPEN_TARGET_LIMITED: usize = 2;

fn ripen_target(limited: bool, pressured: bool, commit_low: bool) -> usize {
    if pressured || commit_low {
        0
    } else if limited {
        RIPEN_TARGET_LIMITED
    } else {
        RIPEN_TARGET_NORMAL
    }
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

/// Whether shared buffers are suballocated from shared heaps (`VICTORY_SHARED_POOL=0`: off).
pub(crate) fn on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_SHARED_POOL").is_none_or(|v| v != "0"))
}

fn slab_config(limited: bool) -> (u64, u64) {
    if limited {
        (BLOCK_LIMITED, MAX_ONE_LIMITED)
    } else {
        (BLOCK_NORMAL, MAX_ONE_NORMAL)
    }
}

struct SlabBits {
    used: Vec<u64>,
    ever_used: Vec<u64>,
    free: usize,
    total: usize,
}

impl SlabBits {
    #[cfg(test)]
    fn new(total_slots: usize) -> Self {
        Self::new_with_zeroed(total_slots, true)
    }

    fn new_with_zeroed(total_slots: usize, zeroed: bool) -> Self {
        let words = total_slots / 64;
        Self {
            used: vec![0u64; words],
            ever_used: vec![if zeroed { 0u64 } else { u64::MAX }; words],
            free: total_slots,
            total: total_slots,
        }
    }

    fn has_aligned_run(&self, n: usize) -> bool {
        if self.free < n || n == 0 || !n.is_power_of_two() || n > 128 {
            return false;
        }
        if n <= 64 {
            let mask_base = if n == 64 { u64::MAX } else { (1u64 << n) - 1 };
            for &u in &self.used {
                if u == u64::MAX {
                    continue;
                }
                let mut bit = 0usize;
                while bit < 64 {
                    if (u & (mask_base << bit)) == 0 {
                        return true;
                    }
                    bit += n;
                }
            }
            false
        } else {
            let mut w = 0usize;
            while w + 1 < self.used.len() {
                if self.used[w] == 0 && self.used[w + 1] == 0 {
                    return true;
                }
                w += 2;
            }
            false
        }
    }

    /// Reserves `n` contiguous power-of-two aligned slots (`n` in `1..=128`).
    /// Returns `(first_slot, fresh)` where `fresh` is true if none of the
    /// reserved slots were ever allocated before on this heap.
    fn take(&mut self, n: usize) -> Option<(usize, bool)> {
        if self.free < n || n == 0 || !n.is_power_of_two() || n > 128 {
            return None;
        }
        if n <= 64 {
            let mask_base = if n == 64 { u64::MAX } else { (1u64 << n) - 1 };
            for w in 0..self.used.len() {
                let u = self.used[w];
                if u == u64::MAX {
                    continue;
                }
                let mut bit = 0usize;
                while bit < 64 {
                    let m = mask_base << bit;
                    if (u & m) == 0 {
                        let fresh = (self.ever_used[w] & m) == 0;
                        self.used[w] = u | m;
                        self.ever_used[w] |= m;
                        self.free -= n;
                        return Some((w * 64 + bit, fresh));
                    }
                    bit += n;
                }
            }
            None
        } else {
            // n == 128: two aligned consecutive 64-slot words.
            let mut w = 0usize;
            while w + 1 < self.used.len() {
                if self.used[w] == 0 && self.used[w + 1] == 0 {
                    let fresh = self.ever_used[w] == 0 && self.ever_used[w + 1] == 0;
                    self.used[w] = u64::MAX;
                    self.used[w + 1] = u64::MAX;
                    self.ever_used[w] = u64::MAX;
                    self.ever_used[w + 1] = u64::MAX;
                    self.free -= 128;
                    return Some((w * 64, fresh));
                }
                w += 2;
            }
            None
        }
    }

    /// Releases `n` contiguous slots starting at `first`. Returns true if the
    /// slab is now completely empty.
    fn give(&mut self, first: usize, n: usize) -> bool {
        if n <= 64 {
            let w = first / 64;
            let bit = first % 64;
            let m = (if n == 64 { u64::MAX } else { (1u64 << n) - 1 }) << bit;
            self.used[w] &= !m;
        } else {
            let w = first / 64;
            self.used[w] = 0;
            self.used[w + 1] = 0;
        }
        self.free += n;
        self.free == self.total
    }
}

struct SendSlabDrop {
    keeper: Option<ID3D12Resource>,
    #[allow(dead_code)]
    heap: ID3D12Heap,
}

impl Drop for SendSlabDrop {
    fn drop(&mut self) {
        if let Some(keeper) = self.keeper.take() {
            // SAFETY: persistently mapped whole-slab sentinel resource; unmap and release before dropping `heap`.
            unsafe { keeper.Unmap(0, None) };
            drop(keeper);
        }
    }
}

// SAFETY: D3D12 resources and heaps are free-threaded COM objects.
unsafe impl Send for SendSlabDrop {}

struct Slab {
    id: u64,
    keeper: Option<ID3D12Resource>,
    heap: ID3D12Heap,
    bits: SlabBits,
    large: bool,
}

fn pick_slab_index<T, R>(
    items: &mut [T],
    is_large: bool,
    item_large: impl Fn(&T) -> bool,
    mut try_take: impl FnMut(&mut T) -> Option<R>,
) -> Option<(usize, R)> {
    for pass_same in [true, false] {
        for (i, item) in items.iter_mut().enumerate() {
            if (item_large(item) == is_large) == pass_same
                && let Some(hit) = try_take(item)
            {
                return Some((i, hit));
            }
        }
    }
    None
}

#[derive(Default)]
struct Pool {
    next_id: u64,
    slabs: Vec<Slab>,
}

static POOL: Mutex<Pool> = Mutex::new(Pool { next_id: 1, slabs: Vec::new() });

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

struct SendDevice(ID3D12Device);
// SAFETY: D3D12 devices are free-threaded COM objects.
unsafe impl Send for SendDevice {}
// SAFETY: D3D12 devices are free-threaded COM objects.
unsafe impl Sync for SendDevice {}

struct RipenedSlab {
    keeper: Option<ID3D12Resource>,
    heap: ID3D12Heap,
    block_bytes: u64,
    begun: u64,
    residency_val: u64,
    resident_done: bool,
    zeroed: bool,
}
// SAFETY: D3D12 resources and heaps are free-threaded COM objects.
unsafe impl Send for RipenedSlab {}

static RIPEN_DEVICE: OnceLock<SendDevice> = OnceLock::new();
static RIPENED: Mutex<Vec<RipenedSlab>> = Mutex::new(Vec::new());
static RIPENED_LEN: AtomicUsize = AtomicUsize::new(0);
static RIPEN_WAKE: (Mutex<bool>, Condvar) = (Mutex::new(false), Condvar::new());

fn should_drop_empty(empty_slabs: usize) -> bool {
    empty_slabs > 3
}

fn release_slots(slab_id: u64, first: usize, n: usize) {
    // Drop emptied `ID3D12Heap`s past three warm idle slabs outside the pool lock.
    let dropped: Option<SendSlabDrop> = {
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
        drop_idx.map(|i| {
            let slab = pool.slabs.swap_remove(i);
            SendSlabDrop {
                keeper: slab.keeper,
                heap: slab.heap,
            }
        })
    };
    if let Some(slab) = dropped {
        crate::host::drop_later(vec![slab]);
    }
}

fn attach_reclaim(buffer: &ID3D12Resource, slab_id: u64, first: usize, n: usize) -> bool {
    const KEY: GUID = GUID::from_u128(0x9c4b_1a7d_3e82_4f10_8b65_2d7a_e01f_94a2);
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
            // Keep slots permanently reserved rather than reusing under a live resource.
            std::mem::forget(obj);
            return false;
        }
    }
    true
}

fn warm_slab_heap(
    device: &ID3D12Device,
    heap: &ID3D12Heap,
    block_bytes: u64,
    already_zeroed: bool,
) -> (Option<ID3D12Resource>, bool) {
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Width: block_bytes,
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
        ..Default::default()
    };
    let mut buffer: Option<ID3D12Resource> = None;
    let mut data = std::ptr::null_mut();
    // SAFETY: whole-slab placed sentinel buffer inside a resident write-back heap;
    // never bound to a GPU command list and never registered in `ledger`.
    let mapped = unsafe {
        device
            .CreatePlacedResource(heap, 0, &desc, D3D12_RESOURCE_STATE_COMMON, None, &mut buffer)
            .and_then(|()| {
                let b = buffer.as_ref().ok_or_else(windows::core::Error::empty)?;
                b.Map(0, None, Some(&mut data))
            })
    };
    let (Ok(()), Some(keeper)) = (mapped, buffer) else {
        return (None, already_zeroed);
    };
    if data.is_null() {
        // SAFETY: `keeper` was successfully mapped above before null-pointer guard.
        unsafe { keeper.Unmap(0, None) };
        return (None, already_zeroed);
    }
    if !already_zeroed {
        const CHUNK: usize = 4 << 20;
        let total = block_bytes as usize;
        let ptr = data.cast::<u8>();
        let mut off = 0usize;
        while off < total {
            let n = (total - off).min(CHUNK);
            // SAFETY: exclusive ownership of fresh unallocated slab bytes on ripener thread.
            unsafe { std::ptr::write_bytes(ptr.add(off), 0, n) };
            off += n;
            if off < total {
                std::thread::yield_now();
            }
        }
    }
    (Some(keeper), true)
}

fn create_slab_heap(
    device: &ID3D12Device,
    block_bytes: u64,
    caller: &'static std::panic::Location<'static>,
) -> Option<(Option<ID3D12Resource>, ID3D12Heap, bool)> {
    let desc = D3D12_HEAP_DESC {
        SizeInBytes: block_bytes,
        Properties: D3D12_HEAP_PROPERTIES {
            Type: D3D12_HEAP_TYPE_CUSTOM,
            CPUPageProperty: D3D12_CPU_PAGE_PROPERTY_WRITE_BACK,
            MemoryPoolPreference: D3D12_MEMORY_POOL_L0,
            ..Default::default()
        },
        Alignment: D3D12_DEFAULT_RESOURCE_PLACEMENT_ALIGNMENT as u64,
        // Use D3D12_HEAP_FLAG_NONE on sync fallback so foreground threads do not zero 64 MiB.
        Flags: D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS | crate::host::not_resident(),
    };
    let mut heap: Option<ID3D12Heap> = None;
    // SAFETY: plain D3D12 heap creation.
    if let Err(e) = unsafe { device.CreateHeap(&desc, &mut heap) } {
        tracing::warn!(error = %e, size_mb = block_bytes >> 20, "no shared buffer pool heap; falling back to committed");
        return None;
    }
    let heap = heap?;
    if let Err(e) = crate::host::resident_at(device, &heap, caller).and_then(|()| crate::host::mapped_at(device, caller)) {
        tracing::warn!(error = %e, size_mb = block_bytes >> 20, "shared buffer pool heap could not be made resident");
        return None;
    }
    crate::ledger::note(&heap, crate::ledger::slot_at("shared buffer pool", caller, false), block_bytes, || {
        format!("a {} MB heap of shared buffers", block_bytes >> 20)
    });
    Some((None, heap, true))
}

#[track_caller]
fn create_slab_heap_async(device: &ID3D12Device, block_bytes: u64) -> Option<RipenedSlab> {
    let begun = crate::host::submissions().0;
    let nz = crate::host::not_zeroed_flag(device);
    let desc = D3D12_HEAP_DESC {
        SizeInBytes: block_bytes,
        Properties: D3D12_HEAP_PROPERTIES {
            Type: D3D12_HEAP_TYPE_CUSTOM,
            CPUPageProperty: D3D12_CPU_PAGE_PROPERTY_WRITE_BACK,
            MemoryPoolPreference: D3D12_MEMORY_POOL_L0,
            ..Default::default()
        },
        Alignment: D3D12_DEFAULT_RESOURCE_PLACEMENT_ALIGNMENT as u64,
        // Skip D3D12/OS upfront zeroing on `CreateHeap`, then pre-map + zero on `victory-shared-ripener`.
        Flags: D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS | crate::host::not_resident() | nz,
    };
    let mut heap: Option<ID3D12Heap> = None;
    // SAFETY: plain D3D12 heap creation.
    if let Err(e) = unsafe { device.CreateHeap(&desc, &mut heap) } {
        tracing::warn!(error = %e, size_mb = block_bytes >> 20, "no async shared buffer pool heap");
        return None;
    }
    let heap = heap?;
    let residency_val = match crate::host::enqueue_resident(device, &heap) {
        Ok(val) => val,
        Err(e) => {
            tracing::warn!(error = %e, size_mb = block_bytes >> 20, "async shared buffer pool heap could not enqueue residency");
            return None;
        }
    };
    if !crate::host::wait_residency(residency_val)
        && let Err(e) = crate::host::resident_at(device, &heap, std::panic::Location::caller())
    {
        tracing::warn!(error = %e, size_mb = block_bytes >> 20, "async shared buffer pool residency failed");
        crate::host::drop_later(vec![SendSlabDrop { keeper: None, heap }]);
        return None;
    }
    if crate::residency::pressured() || crate::commit::low() {
        crate::host::drop_later(vec![SendSlabDrop { keeper: None, heap }]);
        return None;
    }
    let (keeper, zeroed) = warm_slab_heap(device, &heap, block_bytes, nz == D3D12_HEAP_FLAG_NONE);
    crate::ledger::note(&heap, crate::ledger::slot_at("shared buffer pool", std::panic::Location::caller(), false), block_bytes, || {
        format!("a {} MB heap of shared buffers", block_bytes >> 20)
    });
    Some(RipenedSlab {
        keeper,
        heap,
        block_bytes,
        begun,
        residency_val,
        resident_done: true,
        zeroed,
    })
}

fn wake_ripener(device: &ID3D12Device) {
    let _ = RIPEN_DEVICE.get_or_init(|| SendDevice(device.clone()));
    static STARTED: Once = Once::new();
    STARTED.call_once(|| {
        if let Err(e) = std::thread::Builder::new().name("victory-shared-ripener".into()).spawn(|| {
            crate::cores::keep_on_other_cores("victory-shared-ripener");
            #[cfg(windows)]
            // SAFETY: lowering background ripener thread priority on the current thread handle.
            unsafe {
                use windows_sys::Win32::System::Threading::{
                    GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL,
                };
                SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
            }
            loop {
                {
                    let mut asked = RIPEN_WAKE.0.lock().unwrap_or_else(|e| e.into_inner());
                    while !*asked {
                        asked = RIPEN_WAKE.1.wait(asked).unwrap_or_else(|e| e.into_inner());
                    }
                    *asked = false;
                }
                while let Some(dev) = RIPEN_DEVICE.get() {
                    let limited = crate::residency::limited_host_ram();
                    let target = ripen_target(limited, crate::residency::pressured(), crate::commit::low());
                    if target == 0 {
                        break;
                    }
                    let (block_bytes, _) = slab_config(limited);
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
                    if crate::residency::pressured() || crate::commit::low() {
                        crate::host::drop_later(vec![SendSlabDrop {
                            keeper: slab.keeper,
                            heap: slab.heap,
                        }]);
                        break;
                    }
                    let mut ripened = RIPENED.lock().unwrap_or_else(|e| e.into_inner());
                    ripened.push(slab);
                    RIPENED_LEN.store(ripened.len(), Ordering::Relaxed);
                }
            }
        }) {
            tracing::warn!(error = %e, "could not start victory-shared-ripener thread");
        }
    });
    *RIPEN_WAKE.0.lock().unwrap_or_else(|e| e.into_inner()) = true;
    RIPEN_WAKE.1.notify_one();
}

fn maybe_wake_ripener(device: &ID3D12Device) {
    let target = ripen_target(
        crate::residency::limited_host_ram(),
        crate::residency::pressured(),
        crate::commit::low(),
    );
    if target > 0 && RIPENED_LEN.load(Ordering::Relaxed) < target {
        wake_ripener(device);
    }
}

/// Pre-warms ripened shared heaps in the background when enabled.
#[cfg(not(test))]
pub(crate) fn prewarm(device: &ID3D12Device) {
    maybe_wake_ripener(device);
}

fn pop_ripened_slab(
    device: &ID3D12Device,
    block_bytes: u64,
    caller: &'static std::panic::Location<'static>,
) -> Option<(Option<ID3D12Resource>, ID3D12Heap, bool)> {
    let (_, finished) = crate::host::submissions();
    let popped = {
        let mut ripened = RIPENED.lock().unwrap_or_else(|e| e.into_inner());
        let mut exact = None;
        let mut fallback = None;
        let mut in_flight = None;
        for (i, r) in ripened.iter().enumerate() {
            if r.block_bytes != block_bytes {
                continue;
            }
            let res_done = r.resident_done || crate::host::residency_completed(r.residency_val);
            match slab_ready(r.begun, finished, res_done) {
                (true, false) => {
                    exact = Some((i, false, false));
                    break;
                }
                (true, true) if fallback.is_none() => {
                    fallback = Some((i, true, false));
                }
                _ if in_flight.is_none() => {
                    in_flight = Some((i, r.begun > finished, true));
                }
                _ => {}
            }
        }
        exact.or(fallback).or(in_flight).map(|(i, needs_mapped_sync, needs_residency_wait)| {
            let slab = ripened.swap_remove(i);
            RIPENED_LEN.store(ripened.len(), Ordering::Relaxed);
            (slab, needs_mapped_sync, needs_residency_wait)
        })
    };
    let (slab, needs_mapped_sync, needs_residency_wait) = popped?;
    wake_ripener(device);
    if needs_residency_wait
        && !crate::host::wait_residency(slab.residency_val)
        && let Err(e) = crate::host::resident_at(device, &slab.heap, caller)
    {
        tracing::warn!(error = %e, size_mb = block_bytes >> 20, "shared buffer pool ripened heap residency wait failed");
        crate::host::drop_later(vec![SendSlabDrop {
            keeper: slab.keeper,
            heap: slab.heap,
        }]);
        return None;
    }
    let needs_mapped = needs_mapped_sync || (needs_residency_wait && slab.begun > crate::host::submissions().1);
    if needs_mapped && let Err(e) = crate::host::mapped_at(device, caller) {
        tracing::warn!(error = %e, size_mb = block_bytes >> 20, "shared buffer pool ripened heap map failed");
        crate::host::drop_later(vec![SendSlabDrop {
            keeper: slab.keeper,
            heap: slab.heap,
        }]);
        return None;
    }
    Some((slab.keeper, slab.heap, slab.zeroed))
}

fn try_pop_exact_ripened_slab(
    device: &ID3D12Device,
    block_bytes: u64,
) -> Option<(Option<ID3D12Resource>, ID3D12Heap, bool)> {
    let (_, finished) = crate::host::submissions();
    let popped = {
        let mut ripened = RIPENED.lock().unwrap_or_else(|e| e.into_inner());
        let pos = ripened.iter().position(|r| {
            let res_done = r.resident_done || crate::host::residency_completed(r.residency_val);
            r.block_bytes == block_bytes && slab_ready(r.begun, finished, res_done) == (true, false)
        });
        pos.map(|i| {
            let slab = ripened.swap_remove(i);
            RIPENED_LEN.store(ripened.len(), Ordering::Relaxed);
            (slab.keeper, slab.heap, slab.zeroed)
        })
    };
    if popped.is_some() {
        wake_ripener(device);
    }
    popped
}

struct GrowState {
    in_flight: bool,
    seq: u64,
    last_ok: bool,
}

static GROW: (Mutex<GrowState>, Condvar) = (
    Mutex::new(GrowState { in_flight: false, seq: 0, last_ok: true }),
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

/// Allocates a persistently mapped write-back (`L0`) UAV-capable shared buffer of
/// `size` bytes placed inside a resident shared `ID3D12Heap`, returning `None`
/// if `size` is ineligible or placement fails (caller falls back to committed).
#[track_caller]
pub(crate) fn buffer(host: &crate::host::Host, size: u64, zero: bool) -> Option<(ID3D12Resource, *mut u8)> {
    static PROMOTING: AtomicBool = AtomicBool::new(false);
    let limited = crate::residency::limited_host_ram();
    let (block_bytes, max_one) = slab_config(limited);
    if !on() || size == 0 || size > max_one || !size.is_multiple_of(SLOT) {
        return None;
    }
    let n = (size / SLOT) as usize;
    if !n.is_power_of_two() || n > 128 {
        return None;
    }
    let n_check = (max_one / SLOT) as usize;
    let is_large = n >= 32;
    let caller = std::panic::Location::caller();
    maybe_wake_ripener(&host.device);

    let take_existing = || {
        let mut pool = POOL.lock().unwrap_or_else(|e| e.into_inner());
        let hit = pick_slab_index(
            &mut pool.slabs,
            is_large,
            |s| s.large,
            |s| s.bits.take(n).map(|(first, fresh)| (s.id, s.heap.clone(), first, fresh)),
        )
        .map(|(_, h)| h);
        let low_headroom = hit.is_some()
            && is_large
            && pool
                .slabs
                .iter()
                .filter(|s| s.large && s.bits.has_aligned_run(n_check))
                .count()
                < 2;
        (hit, low_headroom)
    };

    // 1. Try reserving slots in an existing slab, coalescing concurrent slab growth
    //    so N concurrent misses do not allocate N x 64 MiB resident heaps at once.
    let reserved = loop {
        let (hit, low_headroom) = take_existing();
        if let Some(hit) = hit {
            if low_headroom
                && PROMOTING.compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed).is_ok()
            {
                if let Some((keeper, heap, zeroed)) = try_pop_exact_ripened_slab(&host.device, block_bytes) {
                    let total_slots = (block_bytes / SLOT) as usize;
                    let mut pool = POOL.lock().unwrap_or_else(|e| e.into_inner());
                    let id = pool.next_id;
                    pool.next_id = id.wrapping_add(1).max(1);
                    pool.slabs.push(Slab {
                        id,
                        keeper,
                        heap,
                        bits: SlabBits::new_with_zeroed(total_slots, zeroed),
                        large: true,
                    });
                } else {
                    maybe_wake_ripener(&host.device);
                }
                PROMOTING.store(false, Ordering::Release);
            }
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
        if let (Some(hit), _) = take_existing() {
            guard.ok = true;
            break Some(hit);
        }
        // 2. Pop an asynchronously ripened heap or allocate synchronously OUTSIDE `POOL.lock()`.
        let Some((keeper, heap, zeroed)) = pop_ripened_slab(&host.device, block_bytes, caller)
            .or_else(|| create_slab_heap(&host.device, block_bytes, caller))
        else {
            break None;
        };
        let total_slots = (block_bytes / SLOT) as usize;
        let mut pool = POOL.lock().unwrap_or_else(|e| e.into_inner());
        let id = pool.next_id;
        pool.next_id = id.wrapping_add(1).max(1);
        let mut bits = SlabBits::new_with_zeroed(total_slots, zeroed);
        let (first, fresh) = bits.take(n)?;
        let heap_clone = heap.clone();
        pool.slabs.push(Slab {
            id,
            keeper,
            heap,
            bits,
            large: is_large,
        });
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
    let mut data = std::ptr::null_mut();
    let made = {
        let _stall_map = crate::StallProbe::begin("shared_pool_map", size as usize, 0);
        // SAFETY: 64 KiB-aligned non-overlapping subrange inside a live resident heap.
        unsafe {
            host.device
                .CreatePlacedResource(
                    &heap,
                    (first as u64) * SLOT,
                    &desc,
                    D3D12_RESOURCE_STATE_COMMON,
                    None,
                    &mut buffer,
                )
                .and_then(|()| {
                    let b = buffer.as_ref().ok_or_else(windows::core::Error::empty)?;
                    b.Map(0, None, Some(&mut data))
                })
        }
    };
    let Ok(()) = made else {
        release_slots(slab_id, first, n);
        return None;
    };
    let buffer = buffer?;
    let ptr = data.cast::<u8>();
    if zero && !fresh {
        let _stall_zero = crate::StallProbe::begin("shared_pool_zero", size as usize, 0);
        // SAFETY: exclusive ownership of `size` persistently mapped bytes.
        unsafe { std::ptr::write_bytes(ptr, 0, size as usize) };
    }
    let _ = attach_reclaim(&buffer, slab_id, first, n);
    #[cfg(feature = "diagnostics")]
    crate::book::made(&buffer, || "a pooled shared buffer".into());
    Some((buffer, ptr))
}

/// Drops any completely empty shared slabs immediately (called on memory trim).
pub(crate) fn trim_empty() {
    let mut dropped: Vec<SendSlabDrop> = {
        let mut pool = POOL.lock().unwrap_or_else(|e| e.into_inner());
        let mut out = Vec::new();
        let mut i = 0;
        while i < pool.slabs.len() {
            if pool.slabs[i].bits.free == pool.slabs[i].bits.total {
                let slab = pool.slabs.swap_remove(i);
                out.push(SendSlabDrop {
                    keeper: slab.keeper,
                    heap: slab.heap,
                });
            } else {
                i += 1;
            }
        }
        out
    };
    {
        let mut ripened = RIPENED.lock().unwrap_or_else(|e| e.into_inner());
        if !ripened.is_empty() {
            dropped.extend(ripened.drain(..).map(|r| SendSlabDrop {
                keeper: r.keeper,
                heap: r.heap,
            }));
            RIPENED_LEN.store(0, Ordering::Relaxed);
        }
    }
    if !dropped.is_empty() {
        crate::host::drop_later(dropped);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slab_bits_allocates_reuses_and_tracks_freshness_across_all_sizes() {
        let mut bits = SlabBits::new(256); // 16 MiB slab (4 words)
        // Allocate 128 slots (8 MiB) -> starts at 0, fresh.
        assert_eq!(bits.take(128), Some((0, true)));
        assert_eq!(bits.free, 128);
        // Allocate 64 slots (4 MiB) -> starts at 128, fresh.
        assert_eq!(bits.take(64), Some((128, true)));
        // Allocate 1, 2, 4, 8, 16, 32 slots in word 3 (192..256).
        assert_eq!(bits.take(1), Some((192, true)));
        assert_eq!(bits.take(2), Some((194, true))); // aligned to 2
        assert_eq!(bits.take(4), Some((196, true))); // aligned to 4
        assert_eq!(bits.take(8), Some((200, true))); // aligned to 8
        assert_eq!(bits.take(16), Some((208, true))); // aligned to 16
        assert_eq!(bits.take(32), Some((224, true))); // aligned to 32
        assert_eq!(bits.free, 1); // only slot 193 left
        assert_eq!(bits.take(2), None);
        assert_eq!(bits.take(1), Some((193, true)));
        assert_eq!(bits.free, 0);

        // Free the 64-slot block and reallocate -> reused (`fresh == false`).
        assert!(!bits.give(128, 64));
        assert_eq!(bits.take(64), Some((128, false)));

        // Free everything -> returns `true` (empty) only on last release.
        assert!(!bits.give(0, 128));
        assert!(!bits.give(128, 64));
        assert!(!bits.give(192, 1));
        assert!(!bits.give(193, 1));
        assert!(!bits.give(194, 2));
        assert!(!bits.give(196, 4));
        assert!(!bits.give(200, 8));
        assert!(!bits.give(208, 16));
        assert!(bits.give(224, 32));
        assert_eq!(bits.free, 256);
    }

    #[test]
    fn empty_slab_retention_keeps_three_warm_slabs() {
        assert!(!should_drop_empty(0));
        assert!(!should_drop_empty(1));
        assert!(!should_drop_empty(2));
        assert!(!should_drop_empty(3));
        assert!(should_drop_empty(4));
    }

    #[test]
    fn slab_bits_not_zeroed_marks_initial_allocs_non_fresh_and_has_aligned_run_matches() {
        let mut nz = SlabBits::new_with_zeroed(1024, false);
        assert!(nz.has_aligned_run(128));
        assert!(nz.has_aligned_run(64));
        assert_eq!(nz.take(64), Some((0, false)));
        assert_eq!(nz.take(128), Some((128, false)));

        let mut z = SlabBits::new_with_zeroed(1024, true);
        assert!(z.has_aligned_run(128));
        assert!(z.has_aligned_run(64));
        assert_eq!(z.take(64), Some((0, true)));
        assert_eq!(z.take(128), Some((128, true)));

        let mut exact = SlabBits::new_with_zeroed(256, true);
        assert!(exact.has_aligned_run(128));
        assert_eq!(exact.take(64), Some((0, true)));
        assert!(exact.has_aligned_run(128));
        assert_eq!(exact.take(128), Some((128, true)));
        assert!(!exact.has_aligned_run(128));
        assert!(exact.has_aligned_run(64));
        assert_eq!(exact.take(64), Some((64, true)));
        assert!(!exact.has_aligned_run(64));
        assert!(!exact.has_aligned_run(1));
    }

    #[test]
    fn ripen_target_respects_ram_tier_and_pressure() {
        assert_eq!(ripen_target(false, false, false), 8);
        assert_eq!(ripen_target(true, false, false), 2);
        assert_eq!(ripen_target(false, true, false), 0);
        assert_eq!(ripen_target(false, false, true), 0);
        assert_eq!(ripen_target(true, true, true), 0);
    }

    #[test]
    fn slab_ready_gates_on_residency_and_submission_boundary() {
        assert_eq!(slab_ready(5, 10, false), (false, false));
        assert_eq!(slab_ready(10, 10, true), (true, false));
        assert_eq!(slab_ready(9, 10, true), (true, false));
        assert_eq!(slab_ready(11, 10, true), (true, true));
    }

    #[test]
    fn pick_slab_index_prefers_matching_size_class_and_falls_back() {
        // Slabs: [0]=small, [1]=large (full), [2]=large (free), [3]=small (free)
        let mut full_large = SlabBits::new(256);
        assert_eq!(full_large.take(128), Some((0, true)));
        assert_eq!(full_large.take(128), Some((128, true)));
        let mut items = [
            (false, SlabBits::new(256)),
            (true, full_large),
            (true, SlabBits::new(256)),
            (false, SlabBits::new(256)),
        ];

        let pick_large = pick_slab_index(&mut items, true, |x| x.0, |x| x.1.take(64).map(|_| x.0));
        assert_eq!(pick_large, Some((2, true)));

        let pick_small = pick_slab_index(&mut items, false, |x| x.0, |x| x.1.take(4).map(|_| x.0));
        assert_eq!(pick_small, Some((0, false)));

        // Exhaust small slabs and verify fallback to the large slab.
        let mut only_large_free = [(false, SlabBits::new(128)), (true, SlabBits::new(128))];
        let _ = only_large_free[0].1.take(128);
        let fallback_small = pick_slab_index(
            &mut only_large_free,
            false,
            |x| x.0,
            |x| x.1.take(4).map(|_| x.0),
        );
        assert_eq!(fallback_small, Some((1, true)));
    }
}
