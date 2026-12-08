//! Upload and read-back buffers cut from heaps of ours, kept between buffers
//! instead of made and freed with each (port of larpcity/larp #3571,
//! `crates/larp-gpu/src/heaps.rs`).
//!
//! A committed buffer is an allocation of the driver's made and freed on the
//! submitting threads; made and let go by the dozen during open-world
//! streaming, their heaps keep the graphics kernel at page-zeroing and
//! mapping work, and the frames that make them spike (larp measured 5 ×
//! 128 MiB upload-heap creates and drops in 8 s, 177–867 ms lifetimes,
//! +57k–80k page faults and 250–386 ms spikes every few seconds). A placed
//! buffer is a piece of a heap that stays: making one maps nothing, and
//! letting it go gives its piece back for the next.
//!
//! A piece is whole multiples of 64 KiB, the alignment D3D12 places a buffer
//! on; it is given back when the host destroys the buffer, by a private-data
//! object of the buffer's that the host releases then (as `crate::pool` and
//! `crate::shared_pool` do). Our code lets a buffer go only once the
//! submissions that name it have finished (a list's reset, `crate::host`'s
//! retire), so a piece is never taken again while the card may use it.
//!
//! **Heaps go back.** A piece is taken from the fullest heap that has room
//! for it, so that pieces gather in few heaps and the others empty. An extra
//! empty heap is not released at once: bursty streaming frames make and let
//! go buffers every frame, and releasing the heap at the boundary would make
//! and release one just as often. It is held for `VICTORY_UP_HEAP_HOLD_S`
//! seconds (60) and released by [`trim_idle`] (called from `host::sweep`),
//! always keeping one empty spare of each kind. Under memory pressure
//! ([`trim_pressure`]) every empty heap goes at once, the spare included, as
//! before.
//!
//! **The lock.** `POOLS` protects the table of heaps and their free pieces.
//! The driver call that makes a heap is made with no lock held, under a
//! per-kind `MAKE_LOCK` so that concurrent callers that missed the fast path
//! wait and re-check the newly installed heap instead of each making a
//! 128 MiB heap (larp saw 2–3 duplicate creations ~30 ms apart when one heap
//! had 112 MiB free); the heap is installed under `POOLS` afterwards. A heap
//! is released after both locks are let go.
//!
//! Only buffers whose taker writes every byte it reads later are cut here:
//! upload memory the CPU fills (staging, a submission's sends, scratch, list
//! uploads, texture prefill, overlay paints) and read-back buffers a copy
//! fills. A placed piece is *not* zeroed when taken, unlike a fresh
//! committed buffer (which the driver zeroes in practice; nothing promises
//! it), and every caller of [`crate::host::Host::upload_buffer`] writes what
//! it later copies or reads. Shared host copies keep `crate::shared_pool`'s
//! heaps and the card's own buffers keep `crate::card_pool`'s; the larp
//! `Kind::Shared`/`Kind::Card` pools therefore have no counterpart here
//! (deviation, PR #3571).
//!
//! `VICTORY_UP_HEAP=0`: committed buffers, as before, for an A/B run.
//! `VICTORY_UP_HEAP_MB` (128), `VICTORY_UP_HEAP_MOST_MB` (32),
//! `VICTORY_UP_HEAP_HOLD_S` (60): the heap's size, the largest buffer placed
//! in one (larger ones are committed), and the idle hold.

use std::collections::BTreeMap;
use std::ffi::c_void;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC;
use windows::core::{GUID, HRESULT, IUnknown, Interface};

/// What a placed buffer is aligned to (`D3D12_DEFAULT_RESOURCE_PLACEMENT_ALIGNMENT`).
const STEP: u64 = 64 << 10;

/// A heap's size unless `VICTORY_UP_HEAP_MB` says otherwise.
const HEAP_MB: u64 = 128;
/// The largest buffer cut from a heap unless `VICTORY_UP_HEAP_MOST_MB` says
/// otherwise; larger ones are committed, as before.
const MOST_MB: u64 = 32;
/// Grace period before releasing an extra empty heap
/// (`VICTORY_UP_HEAP_HOLD_S`): stops bursty streaming frames from rapidly
/// creating and destroying 128 MiB heaps (and the system's page-zeroing
/// stutters that come with it), while still returning truly idle heaps.
const HOLD_S: u64 = 60;

/// Whether placed buffers are used at all (`VICTORY_UP_HEAP=0`: not;
/// A/B-able).
pub(crate) fn on() -> bool {
    crate::toggled!("VICTORY_UP_HEAP")
}

/// A heap's size, as `VICTORY_UP_HEAP_MB` gives it: at least 16 MiB and at
/// most 1 GiB, so that a committed buffer's heap still fits the alignment
/// rules and one kind cannot take the whole PC's memory.
fn heap_bytes() -> u64 {
    static BYTES: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    *BYTES.get_or_init(|| heap_mb_for(std::env::var("VICTORY_UP_HEAP_MB").ok().as_deref()) << 20)
}

fn heap_mb_for(value: Option<&str>) -> u64 {
    match value.and_then(|v| v.trim().parse::<u64>().ok()) {
        Some(mb) => mb.clamp(16, 1024),
        None => HEAP_MB,
    }
}

/// The largest buffer cut from a heap, as `VICTORY_UP_HEAP_MOST_MB` gives
/// it: at least 1 MiB, at most the heap's size (a larger request is
/// committed, as before).
fn most_bytes() -> u64 {
    static BYTES: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    *BYTES.get_or_init(|| {
        most_mb_for(
            std::env::var("VICTORY_UP_HEAP_MOST_MB").ok().as_deref(),
            heap_bytes(),
        ) << 20
    })
}

fn most_mb_for(value: Option<&str>, heap: u64) -> u64 {
    let most = match value.and_then(|v| v.trim().parse::<u64>().ok()) {
        Some(mb) => mb.max(1),
        None => MOST_MB,
    };
    most.min(heap >> 20)
}

/// How long an extra empty heap is held, as `VICTORY_UP_HEAP_HOLD_S` gives
/// it (`0`: released as soon as it empties, as before the hold).
fn hold() -> std::time::Duration {
    static HOLD: std::sync::OnceLock<std::time::Duration> = std::sync::OnceLock::new();
    *HOLD.get_or_init(|| {
        std::time::Duration::from_secs(hold_s_for(
            std::env::var("VICTORY_UP_HEAP_HOLD_S").ok().as_deref(),
        ))
    })
}

fn hold_s_for(value: Option<&str>) -> u64 {
    value
        .and_then(|v| v.trim().parse::<u64>().ok())
        .unwrap_or(HOLD_S)
}

/// Where a placed buffer's memory is and how it is reached.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(usize)]
pub(crate) enum Kind {
    /// Upload memory, mapped for writing.
    Upload = 0,
    /// Read-back memory, a copy's destination.
    ReadBack = 1,
}

impl Kind {
    /// The heap properties of its heaps.
    fn properties(self) -> D3D12_HEAP_PROPERTIES {
        match self {
            Kind::Upload => D3D12_HEAP_PROPERTIES {
                Type: D3D12_HEAP_TYPE_UPLOAD,
                ..Default::default()
            },
            Kind::ReadBack => D3D12_HEAP_PROPERTIES {
                Type: D3D12_HEAP_TYPE_READBACK,
                ..Default::default()
            },
        }
    }

    /// The state a buffer of it starts in.
    fn state(self) -> D3D12_RESOURCE_STATES {
        match self {
            Kind::Upload => D3D12_RESOURCE_STATE_GENERIC_READ,
            Kind::ReadBack => D3D12_RESOURCE_STATE_COPY_DEST,
        }
    }
}

const KINDS: usize = 2;

/// A heap of ours: its free pieces and when it last became empty.
struct Heap<H = ID3D12Heap> {
    heap: H,
    /// Free pieces: offset to length, none touching another.
    free: BTreeMap<u64, u64>,
    /// Their bytes.
    free_bytes: u64,
    /// When this heap last became completely empty (`free_bytes == heap`), if so.
    empty_since: Option<std::time::Instant>,
}

impl<H> Heap<H> {
    fn empty(&self) -> bool {
        self.free_bytes == heap_bytes()
    }
}

struct Pool<H = ID3D12Heap> {
    /// By number; `None`: released, the number free for the next heap made.
    heaps: Vec<Option<Heap<H>>>,
    /// Said once: no more heaps of this kind can be made.
    refused: bool,
}

impl<H> Default for Pool<H> {
    fn default() -> Self {
        Self {
            heaps: Vec::new(),
            refused: false,
        }
    }
}

// SAFETY: D3D12 heaps are free-threaded.
unsafe impl Send for Pool<ID3D12Heap> {}

static POOLS: Mutex<[Pool; KINDS]> = Mutex::new([
    Pool {
        heaps: Vec::new(),
        refused: false,
    },
    Pool {
        heaps: Vec::new(),
        refused: false,
    },
]);

/// Serializes slow-path `CreateHeap` per kind so concurrent callers that miss
/// the fast path wait and re-check the newly installed heap instead of each
/// making a heap of their own. Lock order is strictly `MAKE_LOCK` -> `POOLS`;
/// `POOLS` is never held across `CreateHeap`, so giving a piece back and the
/// fast path stay unblocked.
static MAKE_LOCK: [Mutex<()>; KINDS] = [Mutex::new(()), Mutex::new(())];

fn pools() -> std::sync::MutexGuard<'static, [Pool; KINDS]> {
    POOLS.lock().unwrap_or_else(|e| e.into_inner())
}

/// Buffers placed, buffers given back, pieces lost (a buffer that took no
/// private data), heaps made, heaps released.
static COUNT: [AtomicU64; 5] = [const { AtomicU64::new(0) }; 5];

/// The fullest heap with a free piece of `len` bytes: its number, the
/// piece's offset and length.
fn try_take_locked<H: Clone>(pool: &mut Pool<H>, len: u64) -> Option<(H, usize, u64)> {
    let fullest = pool
        .heaps
        .iter()
        .enumerate()
        .filter_map(|(i, h)| {
            let h = h.as_ref()?;
            let (&at, &n) = h.free.iter().find(|&(_, &n)| n >= len)?;
            Some((h.free_bytes, i, at, n))
        })
        .min_by_key(|&(free, ..)| free);
    let (_, i, at, n) = fullest?;
    let h = pool.heaps[i].as_mut()?;
    h.free.remove(&at);
    if n > len {
        h.free.insert(at + len, n - len);
    }
    h.free_bytes -= len;
    h.empty_since = None;
    Some((h.heap.clone(), i, at))
}

/// Creates a heap of `kind`, `heap_bytes()` big, and installs it in `POOLS`
/// with its first `len` bytes cut from it. Called under `MAKE_LOCK`.
fn make_heap(
    device: &ID3D12Device,
    kind: Kind,
    len: u64,
    caller: &'static std::panic::Location<'static>,
) -> Option<(ID3D12Heap, usize, u64)> {
    let size = heap_bytes();
    let desc = D3D12_HEAP_DESC {
        SizeInBytes: size,
        Properties: kind.properties(),
        // The default: 64 KiB (`STEP`), what a placed buffer needs.
        Alignment: 0,
        Flags: D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS,
    };
    let mut heap: Option<ID3D12Heap> = None;
    // SAFETY: plain heap creation on the host's live device.
    let made = unsafe { device.CreateHeap(&desc, &mut heap) };
    let Some(heap) = made.as_ref().ok().and(heap) else {
        let mut pl = pools();
        let pool = &mut pl[kind as usize];
        if !pool.refused {
            pool.refused = true;
            if let Err(e) = &made {
                crate::residency::allocation_error(e);
                tracing::warn!(
                    error = %e,
                    size_mb = size >> 20,
                    kind = ?kind,
                    "no heap for placed buffers: buffers of this kind are committed from now on"
                );
            }
        }
        return None;
    };
    crate::host::name(&heap, || {
        format!(
            "a heap of placed {} buffers of {} MB",
            if kind == Kind::Upload {
                "upload"
            } else {
                "read-back"
            },
            size >> 20
        )
    });
    crate::ledger::note(
        &heap,
        crate::ledger::slot_at("upload heap pool", caller, false),
        size,
        || format!("a heap of placed buffers of {} MB", size >> 20),
    );
    let mut free = BTreeMap::new();
    if size > len {
        free.insert(len, size - len);
    }
    let made = Heap {
        heap: heap.clone(),
        free,
        free_bytes: size - len,
        empty_since: None,
    };
    let mut pl = pools();
    let pool = &mut pl[kind as usize];
    let number = match pool.heaps.iter().position(Option::is_none) {
        Some(i) => {
            pool.heaps[i] = Some(made);
            i
        }
        None => {
            pool.heaps.push(Some(made));
            pool.heaps.len() - 1
        }
    };
    COUNT[3].fetch_add(1, Ordering::Relaxed);
    Some((heap, number, 0))
}

/// A piece of `len` bytes of a heap of `kind`: the heap, its number and the
/// offset. Taken from the fullest heap with a free piece that long (module
/// comment, "Heaps go back"), first fit within it; a heap is made when none
/// has room.
fn take(
    device: &ID3D12Device,
    kind: Kind,
    len: u64,
    caller: &'static std::panic::Location<'static>,
) -> Option<(ID3D12Heap, usize, u64)> {
    {
        let mut pl = pools();
        let pool = &mut pl[kind as usize];
        if let Some(hit) = try_take_locked(pool, len) {
            return Some(hit);
        }
        if pool.refused {
            return None;
        }
    }
    let _making = MAKE_LOCK[kind as usize]
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    {
        let mut pl = pools();
        let pool = &mut pl[kind as usize];
        if let Some(hit) = try_take_locked(pool, len) {
            return Some(hit);
        }
        if pool.refused {
            return None;
        }
    }
    make_heap(device, kind, len, caller)
}

/// Indices of extra empty heaps whose idle hold has expired, releasing the
/// oldest first while always preserving at least one empty spare.
fn expired_extra_empty(
    empty_since: impl IntoIterator<Item = (usize, Option<std::time::Instant>)>,
    now: std::time::Instant,
    hold: std::time::Duration,
) -> Vec<usize> {
    let mut empty: Vec<(usize, std::time::Instant)> = empty_since
        .into_iter()
        .filter_map(|(i, t)| t.map(|since| (i, since)))
        .collect();
    if empty.len() <= 1 {
        return Vec::new();
    }
    empty.sort_by_key(|&(_, since)| since);
    let max_release = empty.len() - 1;
    empty
        .into_iter()
        .take(max_release)
        .filter(|&(_, since)| now.saturating_duration_since(since) >= hold)
        .map(|(i, _)| i)
        .collect()
}

/// Drops the extra empty heaps of `pool` whose hold has expired (`hold`
/// zero: every empty one beyond the spare).
fn take_expired_extra_empty<H>(
    pool: &mut Pool<H>,
    now: std::time::Instant,
    hold: std::time::Duration,
) -> Vec<Heap<H>> {
    let empty_count = pool
        .heaps
        .iter()
        .filter(|h| h.as_ref().is_some_and(Heap::empty))
        .count();
    if empty_count <= 1 {
        return Vec::new();
    }
    let to_drop = expired_extra_empty(
        pool.heaps.iter().enumerate().map(|(i, slot)| {
            (
                i,
                slot.as_ref()
                    .filter(|h| h.empty())
                    .and_then(|h| h.empty_since),
            )
        }),
        now,
        hold,
    );
    let mut out = Vec::with_capacity(to_drop.len());
    for idx in to_drop {
        if let Some(h) = pool.heaps[idx].take() {
            out.push(h);
        }
    }
    out
}

/// Drops every empty heap of `pool`, spare included: for a host short of
/// memory, where the spare a burst would take is not worth keeping.
fn take_all_empty<H>(pool: &mut Pool<H>) -> Vec<Heap<H>> {
    let mut out = Vec::new();
    for slot in &mut pool.heaps {
        if slot.as_ref().is_some_and(Heap::empty) {
            out.extend(slot.take());
        }
    }
    out
}

/// A piece free again: joined with the free pieces beside it. An extra empty
/// heap is released once it has remained empty for [`hold`], keeping one
/// empty spare of its kind.
fn put_back_locked<H>(
    pool: &mut Pool<H>,
    heap: usize,
    mut at: u64,
    mut len: u64,
    now: impl FnOnce() -> std::time::Instant,
) -> Vec<Heap<H>> {
    let Some(Some(h)) = pool.heaps.get_mut(heap) else {
        return Vec::new();
    };
    h.free_bytes += len;
    if let Some((&before, &n)) = h.free.range(..at).next_back()
        && before + n == at
    {
        h.free.remove(&before);
        at = before;
        len += n;
    }
    if let Some(&n) = h.free.get(&(at + len)) {
        h.free.remove(&(at + len));
        len += n;
    }
    h.free.insert(at, len);
    let became_empty = h.empty();
    let mut now_fn = Some(now);
    let mut cached_now = None;
    let mut now =
        || *cached_now.get_or_insert_with(|| (now_fn.take().expect("evaluated at most once"))());
    if became_empty {
        h.empty_since.get_or_insert_with(&mut now);
    }
    let empty_count = pool
        .heaps
        .iter()
        .filter(|h| h.as_ref().is_some_and(Heap::empty))
        .count();
    if empty_count > 1 {
        take_expired_extra_empty(pool, now(), hold())
    } else {
        Vec::new()
    }
}

fn give(kind: Kind, heap: usize, at: u64, len: u64) {
    put_back(kind as usize, heap, at, len);
    COUNT[1].fetch_add(1, Ordering::Relaxed);
}

fn put_back(kind: usize, heap: usize, at: u64, len: u64) {
    let released = {
        let mut pl = pools();
        put_back_locked(&mut pl[kind], heap, at, len, std::time::Instant::now)
    };
    for h in released {
        COUNT[4].fetch_add(1, Ordering::Relaxed);
        drop(h);
    }
}

/// Releases extra empty heaps whose hold has expired, for `host::sweep`:
/// called once a second, so an idle system reclaims them even when no
/// further buffer is given back. Skips if `POOLS` is contended.
pub(crate) fn trim_idle() {
    if !on() {
        return;
    }
    let released = {
        let Ok(mut pl) = POOLS.try_lock() else { return };
        let has_extra = pl.iter().any(|p| {
            p.heaps
                .iter()
                .filter(|h| h.as_ref().is_some_and(Heap::empty))
                .count()
                > 1
        });
        if !has_extra {
            return;
        }
        let now = std::time::Instant::now();
        let hold = hold();
        let mut out = Vec::new();
        for pool in pl.iter_mut() {
            out.extend(take_expired_extra_empty(pool, now, hold));
        }
        out
    };
    for h in released {
        COUNT[4].fetch_add(1, Ordering::Relaxed);
        drop(h);
    }
}

/// Releases every empty heap now, for a system short of memory
/// (`host::sweep` under `crate::residency::pressured` or `crate::commit`'s
/// floor): the hold is for bursts, not for a host that needs the memory, and
/// so is the spare one.
pub(crate) fn trim_pressure() {
    if !on() {
        return;
    }
    let released = {
        let Ok(mut pl) = POOLS.try_lock() else { return };
        let mut out = Vec::new();
        for pool in pl.iter_mut() {
            out.extend(take_all_empty(pool));
        }
        out
    };
    for h in released {
        COUNT[4].fetch_add(1, Ordering::Relaxed);
        drop(h);
    }
}

/// For the line of what the host made: buffers placed, buffers given back,
/// pieces lost, heaps held, heaps released since the start.
#[allow(dead_code)]
pub(crate) fn counts() -> [u64; 5] {
    [0, 1, 2, 3, 4].map(|i| COUNT[i].load(Ordering::Relaxed))
}

/// A placed buffer's piece, given back when the host destroys the buffer:
/// private data of the buffer, a minimal COM object (its first field the
/// table of `IUnknown`'s three methods; as `crate::shared_pool`'s).
#[repr(C)]
struct Piece {
    methods: &'static Methods,
    refs: AtomicU32,
    kind: Kind,
    heap: usize,
    at: u64,
    len: u64,
}

#[repr(C)]
struct Methods {
    query: unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> HRESULT,
    add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
}

static METHODS: Methods = Methods {
    query: Piece::query,
    add_ref: Piece::add_ref,
    release: Piece::release,
};

/// The key of a [`Piece`] in a buffer's private data.
const KEY: GUID = GUID::from_u128(0x6f2b_9d14_3a87_4e51_b0c9_7d28_51e3_8fa4);

impl Piece {
    unsafe extern "system" fn query(
        this: *mut c_void,
        iid: *const GUID,
        out: *mut *mut c_void,
    ) -> HRESULT {
        if out.is_null() {
            return windows::Win32::Foundation::E_POINTER;
        }
        // SAFETY: the caller's pointers; `this` is a live `Piece`.
        unsafe {
            if !iid.is_null() && *iid == IUnknown::IID {
                Piece::add_ref(this);
                *out = this;
                return windows::Win32::Foundation::S_OK;
            }
            *out = std::ptr::null_mut();
        }
        windows::Win32::Foundation::E_NOINTERFACE
    }

    unsafe extern "system" fn add_ref(this: *mut c_void) -> u32 {
        // SAFETY: a live `Piece`.
        unsafe { &*this.cast::<Piece>() }
            .refs
            .fetch_add(1, Ordering::Relaxed)
            + 1
    }

    unsafe extern "system" fn release(this: *mut c_void) -> u32 {
        // SAFETY: a live `Piece`; the last reference is one `Box::into_raw` made.
        let left = unsafe { &*this.cast::<Piece>() }
            .refs
            .fetch_sub(1, Ordering::AcqRel)
            - 1;
        if left == 0 {
            // SAFETY: as above.
            let piece = unsafe { Box::from_raw(this.cast::<Piece>()) };
            give(piece.kind, piece.heap, piece.at, piece.len);
        }
        left
    }
}

/// The piece a buffer of `size` bytes takes, if one can be cut for it: whole
/// [`STEP`]s, no larger than [`most_bytes`].
fn placed_len(size: u64) -> Option<u64> {
    let len = size.max(1).checked_next_multiple_of(STEP)?;
    (len <= most_bytes()).then_some(len)
}

/// A buffer of `size` bytes placed in a heap of ours; `None` where it is too
/// large for one, nothing can be placed (the caller makes a committed one, as
/// before) or the heap cannot be made. When `mapped`, it is mapped for the
/// CPU and the mapping given back with the buffer.
///
/// The bytes of a piece are not zeroed: callers write every byte they later
/// copy or read (module comment). The buffer is given back to its heap by
/// its private-data object when the host destroys it.
#[track_caller]
fn buffer(
    device: &ID3D12Device,
    kind: Kind,
    size: u64,
    mapped: bool,
) -> Option<(ID3D12Resource, *mut u8)> {
    let caller = std::panic::Location::caller();
    let len = placed_len(size)?;
    let (heap, number, at) = take(device, kind, len, caller)?;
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
        Flags: D3D12_RESOURCE_FLAG_NONE,
        ..Default::default()
    };
    let mut made: Option<ID3D12Resource> = None;
    // SAFETY: a heap of ours and a piece of it nothing else lies in.
    let placed =
        unsafe { device.CreatePlacedResource(&heap, at, &desc, kind.state(), None, &mut made) };
    let Some(buffer) = placed.as_ref().ok().and(made) else {
        give(kind, number, at, len);
        static SAID: std::sync::Once = std::sync::Once::new();
        SAID.call_once(|| {
            tracing::warn!(
                error = ?placed.err(),
                size,
                kind = ?kind,
                "a buffer could not be placed in a heap of ours: committed instead (said once)"
            );
        });
        return None;
    };
    let mut data = std::ptr::null_mut();
    if mapped {
        // SAFETY: a live buffer in upload memory, which the CPU maps.
        if let Err(e) = unsafe { buffer.Map(0, None, Some(&mut data)) } {
            tracing::warn!(error = %e, size, kind = ?kind, "a placed buffer could not be mapped: committed instead");
            // (Nothing was attached yet, so its piece is given back here.)
            drop(buffer);
            give(kind, number, at, len);
            return None;
        }
    }
    #[cfg(feature = "diagnostics")]
    crate::book::made(&buffer, || {
        format!(
            "a placed {} buffer",
            if kind == Kind::Upload {
                "upload"
            } else {
                "read-back"
            }
        )
    });
    let piece = Box::into_raw(Box::new(Piece {
        methods: &METHODS,
        refs: AtomicU32::new(1),
        kind,
        heap: number,
        at,
        len,
    }));
    // SAFETY: a COM object of ours, its first field its method table; the
    // `IUnknown` made here owns the reference it was made with.
    let unknown = unsafe { IUnknown::from_raw(piece.cast()) };
    // SAFETY: a plain call on a live buffer; the host takes a reference of its
    // own, and releases it when it destroys the buffer.
    if unsafe { buffer.SetPrivateDataInterface(&KEY, &unknown) }.is_err() {
        // The piece is given back when `unknown` goes, right here: keep it out
        // of the heap instead, so that nothing else is placed in it while this
        // buffer lives.
        std::mem::forget(unknown);
        COUNT[2].fetch_add(1, Ordering::Relaxed);
    }
    COUNT[0].fetch_add(1, Ordering::Relaxed);
    Some((buffer, data.cast()))
}

/// [`buffer`] for upload memory: a buffer of `size` bytes mapped for writing,
/// in the state copies from it need.
pub(crate) fn upload_buffer(device: &ID3D12Device, size: u64) -> Option<(ID3D12Resource, *mut u8)> {
    buffer(device, Kind::Upload, size, true)
}

/// [`buffer`] for read-back memory: a buffer of `size` bytes the card writes
/// and we read, in the state copies into it need. Not mapped: whoever reads it
/// maps it when the submission has run, as it does a committed one.
pub(crate) fn read_back_buffer(device: &ID3D12Device, size: u64) -> Option<ID3D12Resource> {
    buffer(device, Kind::ReadBack, size, false).map(|(buffer, _)| buffer)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn expired_extra_empty_keeps_spare_and_honors_hold() {
        let hold = Duration::from_secs(60);
        let base = Instant::now();
        let now = base + Duration::from_secs(90);

        // Single empty heap is always kept as the spare even if expired.
        assert!(expired_extra_empty([(0, None), (1, Some(base))], now, hold).is_empty());

        // Two empty heaps, neither expired yet -> keep both during bursts.
        let fresh_a = now - Duration::from_secs(15);
        let fresh_b = now - Duration::from_secs(1);
        assert!(
            expired_extra_empty([(0, Some(fresh_a)), (1, Some(fresh_b))], now, hold).is_empty()
        );

        // Two empty heaps, oldest expired -> drop oldest, keep newest as spare.
        let expired_a = now - Duration::from_secs(61);
        assert_eq!(
            expired_extra_empty([(0, Some(fresh_b)), (2, Some(expired_a))], now, hold),
            vec![2]
        );

        // Three empty heaps, all expired -> drop the two oldest, preserve the newest spare.
        let t0 = now - Duration::from_secs(90);
        let t1 = now - Duration::from_secs(75);
        let t2 = now - Duration::from_secs(60);
        assert_eq!(
            expired_extra_empty([(0, Some(t1)), (1, Some(t2)), (2, Some(t0))], now, hold),
            vec![2, 0]
        );

        // The hold at zero releases everything beyond the spare at once.
        assert_eq!(
            expired_extra_empty([(0, Some(now)), (1, Some(now))], now, Duration::ZERO),
            vec![0]
        );
    }

    #[test]
    fn idle_trim_reclaims_extra_empty_heaps_without_further_put_back() {
        let base = Instant::now();
        let heap = heap_bytes();
        let piece = 16 << 20;
        let make_heap = |id: u32| {
            let mut free = BTreeMap::new();
            free.insert(piece, heap - piece);
            Heap {
                heap: id,
                free,
                free_bytes: heap - piece,
                empty_since: None,
            }
        };
        let mut pool: Pool<u32> = Pool::default();
        pool.heaps.push(Some(make_heap(1)));
        pool.heaps.push(Some(make_heap(2)));

        // Return the last piece of both heaps at t=0 and t=1: both become empty
        // and stay retained during the hold.
        assert!(put_back_locked(&mut pool, 0, 0, piece, || base).is_empty());
        assert!(
            put_back_locked(&mut pool, 1, 0, piece, || base + Duration::from_secs(1)).is_empty()
        );
        assert_eq!(pool.heaps.iter().flatten().count(), 2);

        // Before the hold, idle trim retains both heaps.
        assert!(
            take_expired_extra_empty(&mut pool, base + Duration::from_secs(59), hold()).is_empty()
        );
        assert_eq!(pool.heaps.iter().flatten().count(), 2);

        // At the hold's end with NO further put_back, periodic trim reclaims the
        // oldest empty heap (id=1) while keeping the newest (id=2) as spare.
        let dropped = take_expired_extra_empty(&mut pool, base + Duration::from_secs(60), hold());
        assert_eq!(dropped.len(), 1);
        assert_eq!(dropped[0].heap, 1);
        assert!(pool.heaps[0].is_none());
        assert!(
            pool.heaps[1]
                .as_ref()
                .is_some_and(|h| h.heap == 2 && h.empty())
        );

        // Reusing a retained empty heap clears its timestamp so a later trim
        // cannot drop it while in use.
        let (id, slot, at) = try_take_locked(&mut pool, piece).expect("reuse spare");
        assert_eq!((id, slot, at), (2, 1, 0));
        assert!(pool.heaps[1].as_ref().unwrap().empty_since.is_none());
        assert!(
            take_expired_extra_empty(&mut pool, base + Duration::from_secs(120), hold()).is_empty()
        );
    }

    #[test]
    fn pressure_releases_the_spare_too() {
        let heap = heap_bytes();
        let piece = 16 << 20;
        let mut pool: Pool<u32> = Pool::default();
        for id in [1u32, 2] {
            let mut free = BTreeMap::new();
            free.insert(piece, heap - piece);
            pool.heaps.push(Some(Heap { heap: id, free, free_bytes: heap - piece, empty_since: None }));
        }
        assert!(put_back_locked(&mut pool, 0, 0, piece, Instant::now).is_empty());
        assert!(put_back_locked(&mut pool, 1, 0, piece, Instant::now).is_empty());
        assert_eq!(pool.heaps.iter().flatten().count(), 2);
        // Both empty, the spare too: trim under pressure lets both go.
        let let_go = take_all_empty(&mut pool);
        assert_eq!(let_go.len(), 2);
        assert!(pool.heaps.iter().all(Option::is_none));
    }

    #[test]
    fn pieces_are_taken_from_the_fullest_heap_and_joined_back() {
        let heap = heap_bytes();
        let piece = 16 << 20;
        let mut pool: Pool<u32> = Pool::default();
        let make = |id: u32, taken: u64| {
            let mut free = BTreeMap::new();
            free.insert(taken, heap - taken);
            Heap {
                heap: id,
                free,
                free_bytes: heap - taken,
                empty_since: None,
            }
        };
        // Both may hold the 8 MiB piece asked for: the heap with the fewest
        // free bytes (the fullest) is taken.
        pool.heaps.push(Some(make(1, piece)));
        pool.heaps.push(Some(make(2, piece * 2)));
        let (id, slot, at) = try_take_locked(&mut pool, 8 << 20).expect("a piece");
        assert_eq!((id, slot, at), (2, 1, piece * 2));
        assert_eq!(
            pool.heaps[1]
                .as_ref()
                .unwrap()
                .free
                .get(&(piece * 2 + (8 << 20))),
            Some(&(heap - piece * 2 - (8 << 20)))
        );

        // Free pieces that touch join: the piece just given back is one piece
        // again, and the heap is as it was before the take.
        assert!(put_back_locked(&mut pool, 1, piece * 2, 8 << 20, Instant::now).is_empty());
        let h = pool.heaps[1].as_ref().unwrap();
        assert_eq!(h.free.len(), 1);
        assert_eq!(h.free.get(&(piece * 2)), Some(&(heap - piece * 2)));
        assert_eq!(h.free_bytes, heap - piece * 2);

        // A heap emptied by a give-back is stamped; a take from it clears the
        // stamp.
        let mut emptied: Pool<u32> = Pool::default();
        let mut all = BTreeMap::new();
        all.insert(0, heap);
        emptied.heaps.push(Some(Heap {
            heap: 3,
            free: all,
            free_bytes: heap,
            empty_since: None,
        }));
        let (_, slot, at) = try_take_locked(&mut emptied, 1 << 20).expect("a piece");
        assert_eq!((slot, at), (0, 0));
        assert!(put_back_locked(&mut emptied, 0, 0, 1 << 20, Instant::now).is_empty());
        let h = emptied.heaps[0].as_ref().unwrap();
        assert!(
            h.empty() && h.empty_since.is_some(),
            "a heap emptied by a give-back is stamped"
        );
        let _ = try_take_locked(&mut emptied, 1 << 20).unwrap();
        assert!(emptied.heaps[0].as_ref().unwrap().empty_since.is_none());
    }

    #[test]
    fn only_buffers_that_fit_a_heap_are_placed() {
        // Whole 64 KiB pieces; zero still takes one.
        assert_eq!(placed_len(0), Some(STEP));
        assert_eq!(placed_len(STEP - 1), Some(STEP));
        assert_eq!(placed_len(STEP), Some(STEP));
        assert_eq!(
            placed_len(most_bytes()),
            Some(most_bytes().next_multiple_of(STEP))
        );
        assert_eq!(placed_len(most_bytes() + 1), None);
        assert_eq!(placed_len(u64::MAX), None);
        assert!(most_bytes() <= heap_bytes());
    }

    #[test]
    fn settings_are_read_and_clamped() {
        // The heap: 16 MiB to 1 GiB, 128 MiB when unset or junk.
        assert_eq!(heap_mb_for(None), HEAP_MB);
        assert_eq!(heap_mb_for(Some("128")), 128);
        assert_eq!(heap_mb_for(Some(" 64 ")), 64);
        assert_eq!(heap_mb_for(Some("1")), 16);
        assert_eq!(heap_mb_for(Some("16384")), 1024);
        assert_eq!(heap_mb_for(Some("junk")), HEAP_MB);
        // The largest placed buffer: within 1 MiB and the heap's size.
        assert_eq!(most_mb_for(None, 128 << 20), MOST_MB);
        assert_eq!(most_mb_for(Some("16"), 128 << 20), 16);
        assert_eq!(most_mb_for(Some("0"), 128 << 20), 1);
        assert_eq!(most_mb_for(Some("4096"), 64 << 20), 64);
        // The hold: seconds, 60 when unset, 0 releases at once.
        assert_eq!(hold_s_for(None), HOLD_S);
        assert_eq!(hold_s_for(Some("30")), 30);
        assert_eq!(hold_s_for(Some("0")), 0);
        assert_eq!(hold_s_for(Some("junk")), HOLD_S);
    }

    #[test]
    fn a_buffer_too_large_for_a_heap_is_not_placed() {
        let most = most_bytes();
        assert!(most <= heap_bytes());
        // (The decision `buffer` makes before it ever touches the device.)
        assert!((most + STEP).next_multiple_of(STEP) > most);
        assert!(most.next_multiple_of(STEP) <= most);
    }
}
