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
//!
//! [`small_host_copy`] does the same for the GPU-owned host copies of
//! [`crate::host::Host::shared_buffer`] that are 1 MiB or less (compare
//! results, per-list budgets, lookups, readbacks of what shaders wrote):
//! they used to take a committed buffer each at world entry and at frame
//! resets. Each is placed as a resource of exactly the size asked for in the
//! 64 KiB-aligned run of slots it reserves, so nothing that reads a
//! resource's `Width` sees another size. `VICTORY_SHARED_HEAPS=0` gives them
//! committed buffers again (slabs stay on for shadow buffers, governed by
//! `VICTORY_SHARED_POOL`).

use std::ffi::c_void;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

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
/// Largest GPU-owned host copy [`small_host_copy`] places (1 MiB); its
/// resource is exactly this many bytes at most, in 16 slots at most.
pub(crate) const SMALL_MOST: u64 = 1 << 20;
/// Bytes of slabs the small-copy path may add in all: one 64 MiB slab on
/// systems with more than 32 GiB RAM, four 16 MiB ones below. Past this the
/// pool is full for small copies and one falls back to a committed buffer
/// (with a warning). Shadow buffers stay governed by `VICTORY_SHARED_POOL`
/// and add slabs as before.
const SMALL_SLABS_BYTES: u64 = 64 << 20;

/// Whether shared buffers are suballocated from shared heaps (`VICTORY_SHARED_POOL=0`: off).
pub(crate) fn on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_SHARED_POOL").is_none_or(|v| v != "0"))
}

/// Whether GPU-owned host copies of 1 MiB and less are placed in the shared
/// heap pool (`VICTORY_SHARED_HEAPS=0`: a committed buffer each, as before).
/// (Nothing is placed at all with `VICTORY_SHARED_POOL=0`.)
pub(crate) fn small_heaps() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| switch_on(std::env::var("VICTORY_SHARED_HEAPS").ok().as_deref()))
}

/// [`small_heaps`] for a setting: on unless it says `0` (as the tree's other
/// on-by-default switches).
fn switch_on(value: Option<&str>) -> bool {
    value.is_none_or(|value| value.trim() != "0")
}

fn slab_config(limited: bool) -> (u64, u64) {
    if limited {
        (BLOCK_LIMITED, MAX_ONE_LIMITED)
    } else {
        (BLOCK_NORMAL, MAX_ONE_NORMAL)
    }
}

/// Slots [`small_host_copy`] reserves for `size` bytes: 64 KiB units rounded
/// up to a power of two, the run [`SlabBits::take`] can place aligned. `None`
/// for sizes this path does not take (none, or past [`SMALL_MOST`]).
fn small_slots(size: u64) -> Option<usize> {
    if size == 0 || size > SMALL_MOST {
        return None;
    }
    let slots = size.div_ceil(SLOT) as usize;
    (slots <= 128).then_some(slots.next_power_of_two())
}

/// Most slabs the small-copy path may add before it falls back to committed
/// buffers: as many as [`SMALL_SLABS_BYTES`] holds of `block_bytes`.
fn small_slab_most(block_bytes: u64) -> usize {
    (SMALL_SLABS_BYTES / block_bytes.max(1)).max(1) as usize
}

/// Whether the pool may add another slab on the small-copy path, `for_small`
/// of them made for it and alive now (pool exhaustion past this: a committed
/// buffer, [`small_host_copy`]).
fn small_growth_allowed(for_small: usize, block_bytes: u64) -> bool {
    for_small < small_slab_most(block_bytes)
}

/// Small copies placed, and their bytes.
static SMALL_PLACED: AtomicU64 = AtomicU64::new(0);
static SMALL_BYTES: AtomicU64 = AtomicU64::new(0);
/// Times the pool had no room for a small copy (it fell back to committed).
static SMALL_FULL: AtomicU64 = AtomicU64::new(0);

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

struct Slab {
    id: u64,
    heap: ID3D12Heap,
    bits: SlabBits,
    /// Bytes of its heap (for the first-use summary).
    bytes: u64,
    /// Made for a small GPU-owned host copy (counted against
    /// [`SMALL_SLABS_BYTES`]).
    small: bool,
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

fn release_slots(slab_id: u64, first: usize, n: usize) {
    // Drop any emptied `ID3D12Heap` outside the pool lock.
    let dropped_heap: Option<ID3D12Heap> = {
        let mut pool = POOL.lock().unwrap_or_else(|e| e.into_inner());
        let mut drop_idx = None;
        for (i, slab) in pool.slabs.iter_mut().enumerate() {
            if slab.id == slab_id {
                let empty = slab.bits.give(first, n);
                // Keep at most one idle slab warm so rapid churn does not
                // immediately recreate a heap; release extra empty slabs.
                if empty && pool.slabs.len() > 1 {
                    drop_idx = Some(i);
                }
                break;
            }
        }
        drop_idx.map(|i| pool.slabs.swap_remove(i).heap)
    };
    drop(dropped_heap);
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

fn create_slab_heap(
    device: &ID3D12Device,
    block_bytes: u64,
    caller: &'static std::panic::Location<'static>,
) -> Option<ID3D12Heap> {
    let desc = D3D12_HEAP_DESC {
        SizeInBytes: block_bytes,
        Properties: D3D12_HEAP_PROPERTIES {
            Type: D3D12_HEAP_TYPE_CUSTOM,
            CPUPageProperty: D3D12_CPU_PAGE_PROPERTY_WRITE_BACK,
            MemoryPoolPreference: D3D12_MEMORY_POOL_L0,
            ..Default::default()
        },
        Alignment: D3D12_DEFAULT_RESOURCE_PLACEMENT_ALIGNMENT as u64,
        Flags: D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS | crate::host::not_resident(),
    };
    let mut heap: Option<ID3D12Heap> = None;
    // SAFETY: plain D3D12 heap creation.
    if let Err(e) = unsafe { device.CreateHeap(&desc, &mut heap) } {
        tracing::warn!(error = %e, size_mb = block_bytes >> 20, "no shared buffer pool heap; falling back to committed");
        return None;
    }
    let heap = heap?;
    if let Err(e) = crate::host::resident(device, &heap).and_then(|()| crate::host::mapped_at(device, caller)) {
        tracing::warn!(error = %e, size_mb = block_bytes >> 20, "shared buffer pool heap could not be made resident");
        return None;
    }
    crate::ledger::note(&heap, crate::ledger::slot_at("shared buffer pool", caller, false), block_bytes, || {
        format!("a {} MB heap of shared buffers", block_bytes >> 20)
    });
    Some(heap)
}

/// Allocates a persistently mapped write-back (`L0`) UAV-capable shared buffer of
/// `size` bytes placed inside a resident shared `ID3D12Heap`, returning `None`
/// if `size` is ineligible or placement fails (caller falls back to committed).
#[track_caller]
pub(crate) fn buffer(host: &crate::host::Host, size: u64, zero: bool) -> Option<(ID3D12Resource, *mut u8)> {
    let (block_bytes, max_one) = slab_config(crate::residency::limited_host_ram());
    if !on() || size == 0 || size > max_one || !size.is_multiple_of(SLOT) {
        return None;
    }
    let n = (size / SLOT) as usize;
    if !n.is_power_of_two() || n > 128 {
        return None;
    }
    let caller = std::panic::Location::caller();
    place(host, size, n, zero, false, block_bytes, caller)
}

/// Places a GPU-owned host copy of `size` bytes (1 MiB and less) inside a
/// resident shared `ID3D12Heap`: the write-back, mapped, UAV-capable buffer
/// [`crate::host::Host::shared_buffer`] makes, without a committed resource
/// of its own. Returns `None` for a size this path does not take, with the
/// switch off, or when the pool is full or refuses a slab (the caller makes
/// a committed buffer, as before); the slabs this path adds are bounded by
/// [`SMALL_SLABS_BYTES`].
///
/// The resource is exactly `size` bytes; the slots reserve the 64 KiB-aligned
/// run around it, so two placed buffers never overlap. Its bytes are a fresh
/// committed buffer's: zeroed when its slots held an earlier buffer.
#[track_caller]
pub(crate) fn small_host_copy(host: &crate::host::Host, size: u64, zero: bool) -> Option<(ID3D12Resource, *mut u8)> {
    if !on() || !small_heaps() {
        return None;
    }
    let n = small_slots(size)?;
    let (block_bytes, _) = slab_config(crate::residency::limited_host_ram());
    let caller = std::panic::Location::caller();
    match place(host, size, n, zero, true, block_bytes, caller) {
        Some((buffer, data)) => {
            SMALL_PLACED.fetch_add(1, Ordering::Relaxed);
            SMALL_BYTES.fetch_add(size, Ordering::Relaxed);
            note_first_small_use();
            Some((buffer, data))
        }
        None => {
            let times = SMALL_FULL.fetch_add(1, Ordering::Relaxed) + 1;
            if times <= 4 || times.is_power_of_two() {
                tracing::warn!(
                    size,
                    times,
                    slab_mb = block_bytes >> 20,
                    "no room in the shared-heap pool for a small GPU-owned host copy; falling back to a committed buffer"
                );
            }
            None
        }
    }
}

/// Says once, on the first small copy placed, what the pool holds for them.
fn note_first_small_use() {
    static SAID: std::sync::OnceLock<()> = std::sync::OnceLock::new();
    if SAID.set(()).is_err() {
        return;
    }
    let (slabs, slab_bytes) = {
        let pool = POOL.lock().unwrap_or_else(|e| e.into_inner());
        (pool.slabs.len() as u64, pool.slabs.iter().map(|slab| slab.bytes).sum::<u64>())
    };
    tracing::info!(
        placed = SMALL_PLACED.load(Ordering::Relaxed),
        bytes = SMALL_BYTES.load(Ordering::Relaxed),
        slabs,
        slab_bytes,
        most = SMALL_MOST,
        "small GPU-owned host copies (1 MiB and less) are placed in shared heaps; VICTORY_SHARED_HEAPS=0: a committed buffer each, as before"
    );
}

/// Reserves `n` slots in a slab (a new slab while `small` stays within
/// [`SMALL_SLABS_BYTES`]), places a buffer of `width` bytes at the run's
/// 64 KiB-aligned start and maps it. Nothing is reserved on failure.
fn place(
    host: &crate::host::Host,
    width: u64,
    n: usize,
    zero: bool,
    small: bool,
    block_bytes: u64,
    caller: &'static std::panic::Location<'static>,
) -> Option<(ID3D12Resource, *mut u8)> {
    // 1. Try reserving slots in an existing slab.
    let mut reserved: Option<(u64, ID3D12Heap, usize, bool)> = {
        let mut pool = POOL.lock().unwrap_or_else(|e| e.into_inner());
        pool.slabs.iter_mut().find_map(|slab| {
            slab.bits.take(n).map(|(first, fresh)| (slab.id, slab.heap.clone(), first, fresh))
        })
    };

    // 2. If no slab had room, allocate a new resident heap OUTSIDE the lock
    // (small copies only while theirs stay within their slab budget).
    if reserved.is_none() {
        if small {
            let for_small = small_slabs_in_pool();
            if !small_growth_allowed(for_small, block_bytes) {
                return None;
            }
        }
        let heap = create_slab_heap(&host.device, block_bytes, caller)?;
        let total_slots = (block_bytes / SLOT) as usize;
        let mut pool = POOL.lock().unwrap_or_else(|e| e.into_inner());
        if small {
            let for_small = pool.slabs.iter().filter(|slab| slab.small).count();
            if !small_growth_allowed(for_small, block_bytes) {
                // Another thread took the last of its budget while this heap
                // was made: it is dropped and the caller falls back to a
                // committed buffer.
                drop(pool);
                drop(heap);
                return None;
            }
        }
        let id = pool.next_id;
        pool.next_id = id.wrapping_add(1).max(1);
        let mut bits = SlabBits::new(total_slots);
        let (first, fresh) = bits.take(n)?;
        let heap_clone = heap.clone();
        pool.slabs.push(Slab { id, heap, bits, bytes: block_bytes, small });
        reserved = Some((id, heap_clone, first, fresh));
    }

    let (slab_id, heap, first, fresh) = reserved?;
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
    let mut buffer: Option<ID3D12Resource> = None;
    let mut data = std::ptr::null_mut();
    // SAFETY: 64 KiB-aligned non-overlapping subrange inside a live resident heap.
    let made = unsafe {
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
    };
    let Ok(()) = made else {
        release_slots(slab_id, first, n);
        return None;
    };
    let buffer = buffer?;
    let ptr = data.cast::<u8>();
    if zero && !fresh {
        // SAFETY: exclusive ownership of `width` persistently mapped bytes.
        unsafe { std::ptr::write_bytes(ptr, 0, width as usize) };
    }
    let _ = attach_reclaim(&buffer, slab_id, first, n);
    #[cfg(feature = "diagnostics")]
    crate::book::made(&buffer, || "a pooled shared buffer".into());
    Some((buffer, ptr))
}

/// Slabs in the pool that the small-copy path made.
fn small_slabs_in_pool() -> usize {
    let pool = POOL.lock().unwrap_or_else(|e| e.into_inner());
    pool.slabs.iter().filter(|slab| slab.small).count()
}

/// Drops any completely empty shared slabs immediately (called on memory trim).
pub(crate) fn trim_empty() {
    let dropped: Vec<ID3D12Heap> = {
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
    drop(dropped);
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
    fn small_copy_slots_are_64_kib_runs_rounded_to_powers_of_two() {
        assert_eq!(small_slots(64), Some(1));
        assert_eq!(small_slots(SLOT), Some(1)); // 64 KiB
        assert_eq!(small_slots(SLOT + 1), Some(2));
        assert_eq!(small_slots(96 << 10), Some(2));
        assert_eq!(small_slots(128 << 10), Some(2));
        assert_eq!(small_slots((128 << 10) + 1), Some(4));
        assert_eq!(small_slots(640 << 10), Some(16));
        assert_eq!(small_slots(1 << 20), Some(16)); // 1 MiB
        assert_eq!(small_slots((1 << 20) + 1), None);
        assert_eq!(small_slots(0), None);
        // Every run holds the bytes asked for and ends on a 64 KiB line.
        for size in [64, 4096, SLOT, (96 << 10) + 7, 640 << 10, 1 << 20] {
            let n = small_slots(size).expect("a small copy's size");
            assert!(n >= 1 && n.is_power_of_two() && n <= 128);
            assert!(size.div_ceil(SLOT) as usize <= n);
            assert_eq!((n as u64 * SLOT) % SLOT, 0);
        }
    }

    #[test]
    fn slab_places_small_runs_apart_and_gives_every_slot_back() {
        let mut bits = SlabBits::new(256); // 16 MiB slab (4 words)
        // The mix of slots a run of 64 KiB..1 MiB host copies takes.
        let runs = [1usize, 1, 2, 2, 4, 8, 1, 16];
        let mut taken = Vec::new();
        for &n in &runs {
            let (first, fresh) = bits.take(n).expect("room in a 16 MiB slab");
            assert!(fresh, "nothing was here before");
            assert_eq!((first as u64 * SLOT) % SLOT, 0, "a placed offset is a 64 KiB line");
            let range = (first, first + n);
            assert!(
                taken.iter().all(|&(a, b)| range.1 <= a || range.0 >= b),
                "two placed runs overlap: {range:?}"
            );
            taken.push(range);
        }
        assert_eq!(bits.free, 256 - runs.iter().sum::<usize>());
        // Given back in order, the last release finds the slab empty.
        let mut empty = false;
        for (&(first, _), &n) in taken.iter().zip(&runs) {
            empty = bits.give(first, n);
        }
        assert!(empty);
        assert_eq!(bits.free, 256);
        // The first small run starts again at the slab's first line, reused.
        assert_eq!(bits.take(1), Some((0, false)));
    }

    #[test]
    fn slabs_are_16_or_64_mib_by_ram_and_small_growth_is_bounded() {
        assert_eq!(slab_config(true), (BLOCK_LIMITED, MAX_ONE_LIMITED));
        assert_eq!(slab_config(false), (BLOCK_NORMAL, MAX_ONE_NORMAL));
        assert_eq!(slab_config(true).0, 16 << 20);
        assert_eq!(slab_config(false).0, 64 << 20);
        // 64 MiB of small-copy slabs: four 16 MiB ones, or one 64 MiB one.
        assert_eq!(small_slab_most(BLOCK_LIMITED), 4);
        assert_eq!(small_slab_most(BLOCK_NORMAL), 1);
        assert!(small_growth_allowed(0, BLOCK_LIMITED));
        assert!(small_growth_allowed(3, BLOCK_LIMITED));
        assert!(!small_growth_allowed(4, BLOCK_LIMITED), "exhausted: a committed buffer");
        assert!(!small_growth_allowed(1, BLOCK_NORMAL), "exhausted: a committed buffer");
    }

    #[test]
    fn shared_heaps_switch_is_on_unless_it_says_zero() {
        assert!(switch_on(None));
        assert!(switch_on(Some("1")));
        assert!(switch_on(Some("")));
        assert!(switch_on(Some("true")));
        assert!(!switch_on(Some("0")));
        assert!(!switch_on(Some(" 0 ")));
    }
}
