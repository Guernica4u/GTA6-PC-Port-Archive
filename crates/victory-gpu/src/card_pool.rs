//! Small device-local buffers placed together. Every buffer `Host::uav_buffer`
//! makes is a committed resource, and GPU drivers (notably AMD's) round each
//! committed resource in local video memory up to 256 KiB however small it is.
//! Most small device-local buffers are:
//! - indirect batch buffers of 64 KiB, two or three per host list
//!   (`take_batch_buffer`);
//! - a list's indirect budget, 256 bytes (`HostList::make_card_budget`);
//! - indirect argument scratch buffers up to 256 KiB (`HostList::indirect_args`);
//! - a card copy's piece hashes, a few dozen bytes (`Host::card_before`).
//!
//! Buffers of [`MOST`] bytes or less are placed in [`BLOCK`]-byte heaps of
//! their own instead, at [`SLOT`] multiples (a buffer's own alignment).
//!
//! Three kinds of heap ([`Kind`], after iceboerg00/larp-amd PR #787's
//! `heaps.rs`):
//! - **Card**: the card's own memory, for the buffers that live as long as
//!   their owners (a copy's piece hashes, a small title buffer's card side);
//! - **Brief**: the card's own memory in heaps of their own, for buffers that
//!   live a submission or two (a list's batch buffers, budgets and indirect
//!   argument scratch). Among the long-lived pieces they left holes, and a
//!   heap made for a burst of them kept the long-lived pieces placed in it
//!   meanwhile. `VICTORY_CARD_SPLIT=0` places them with the others.
//! - **Zeroed**: GPU upload heaps (`D3D12_HEAP_TYPE_GPU_UPLOAD`: the card's
//!   memory the CPU also maps, with Resizable BAR), each with a buffer over
//!   the whole heap mapped for writing, through which a piece is cleared as it
//!   is taken. A committed buffer of 64 to 512 KiB that must start zeroed
//!   takes 256 or 512 KiB of the card's memory on AMD (`Host::uav_buffer`);
//!   placed here it takes its size on 64 KiB. `VICTORY_ZEROED_HEAPS=0` keeps
//!   such buffers committed; hosts without GPU upload heaps fall back to
//!   committed. `VICTORY_ZEROED_HEAP_MB` (4 to 64, 16 by default) is a heap's
//!   size.
//!
//! The pool keeps a reference to each buffer it placed. A slot is free again
//! once that reference is the last one: no copy, list or heap slot holds the
//! buffer, so no work recorded or in flight can read it ([`Pool::reclaim`]).
//! Owners just drop their buffers, as they did committed ones.
//!
//! Once a second ([`second`]) a kind's heap that has stayed empty for
//! `VICTORY_HEAP_SPARE_SECS` (30; `0` keeps it always) is released off the
//! thread that presents (`crate::host::retire`), rather than on the frame it
//! emptied: a 4 MiB `ID3D12Heap` drop is a `D3DKMTDestroyAllocation`.
//!
//! `VICTORY_CARD_POOL=0`: every such buffer committed, as before.

use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC;
use windows::core::Interface;

/// Bytes of one [`Kind::Card`] or [`Kind::Brief`] heap.
const BLOCK: u64 = 4 << 20;
/// Bytes of one slot: a buffer's placement alignment.
const SLOT: u64 = 64 << 10;
/// The largest buffer placed in a [`Kind::Card`] or [`Kind::Brief`] heap
/// (four slots).
pub(crate) const MOST: u64 = 256 << 10;
/// The largest buffer placed in a [`Kind::Zeroed`] heap: on an RX 7700 XT the
/// driver gives a committed buffer of over 60 and up to 256 KiB 256 KiB of the
/// card's memory, and one up to 512 KiB 512; placed, a buffer takes its size
/// on 64 KiB. Larger ones cost their size committed.
const ZEROED_MOST: u64 = 512 << 10;
/// Free slots are looked for among buffers nothing holds at most this often,
/// unless there is no room without them.
const RECLAIM_EVERY: Duration = Duration::from_secs(1);
/// The kinds of heap.
const KINDS: usize = 3;

/// What a buffer is placed on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// The card's own memory, for the buffers that live as long as their
    /// owners.
    Card = 0,
    /// The card's own memory, in heaps of their own, for buffers that live a
    /// submission or two.
    Brief = 1,
    /// The card's memory the CPU also writes (a GPU upload heap, with
    /// resizable BAR): pieces for buffers that must start zeroed, cleared
    /// through the heap's mapping as they are taken.
    Zeroed = 2,
}

const KIND_OF: [Kind; KINDS] = [Kind::Card, Kind::Brief, Kind::Zeroed];

impl Kind {
    fn index(self) -> usize {
        self as usize
    }

    fn name(self) -> &'static str {
        match self {
            Kind::Card => "card",
            Kind::Brief => "card, brief",
            Kind::Zeroed => "zeroed",
        }
    }

    /// The kind whose heaps it is cut from: [`Kind::Brief`] is [`Kind::Card`]
    /// with `VICTORY_CARD_SPLIT=0`.
    fn heaps(self) -> Kind {
        if self == Kind::Brief && !split_on() {
            return Kind::Card;
        }
        self
    }

    /// The largest buffer placed in its heaps.
    fn most(self) -> u64 {
        match self {
            Kind::Zeroed => ZEROED_MOST,
            _ => MOST,
        }
    }

    /// A heap's size.
    fn heap_size(self) -> u64 {
        match self {
            Kind::Zeroed => zeroed_heap_size(),
            _ => BLOCK,
        }
    }
}

/// A heap of placed buffers, its free slots and, for [`Kind::Zeroed`], the
/// mapping pieces are cleared through.
struct Block {
    heap: ID3D12Heap,
    /// [`Kind::Zeroed`]: a buffer over the whole heap, mapped for writing,
    /// that pieces are cleared through; nothing on the card uses it.
    span: Option<(ID3D12Resource, *mut u8)>,
    /// Its size ([`Kind::heap_size`]).
    size: u64,
    /// Slots in use: one bit each, in 64-bit words.
    used: Vec<u64>,
    /// Since when every slot of it has been free (none while one is in use).
    empty_since: Option<Instant>,
}

// SAFETY: D3D12 heaps are free-threaded. A released heap has every slot free,
// so nothing writes through `span`'s mapping any more, and dropping it on
// another thread only releases the driver objects.
unsafe impl Send for Block {}

impl Block {
    fn slots(&self) -> u32 {
        (self.size / SLOT) as u32
    }

    fn empty(&self) -> bool {
        self.used.iter().all(|&word| word == 0)
    }

    /// Marks `n` slots from `first` used (or free).
    fn set(&mut self, first: u32, n: u32, used: bool) {
        set_bits(&mut self.used, first, n, used);
    }

    /// The first run of `n` free slots.
    fn run(&self, n: u32) -> Option<u32> {
        if n == 0 || n > self.slots() {
            return None;
        }
        let slots = self.slots();
        let mut at = 0u32;
        while at + n <= slots {
            if run_free(&self.used, at, n) {
                return Some(at);
            }
            at += 1;
        }
        None
    }
}

/// Whether the `n` slots from `at` are free.
fn run_free(used: &[u64], at: u32, n: u32) -> bool {
    (at..at + n).all(|slot| used[(slot / 64) as usize] & (1u64 << (slot % 64)) == 0)
}

/// Marks `n` slots from `first` used (or free) in a heap's bitmap.
fn set_bits(used: &mut [u64], first: u32, n: u32, mark: bool) {
    let mut left = n;
    let mut first = first;
    while left > 0 {
        let word = (first / 64) as usize;
        let bit = first % 64;
        let take = (64 - bit).min(left);
        let mask = mask_of(take) << bit;
        if mark {
            used[word] |= mask;
        } else {
            used[word] &= !mask;
        }
        first += take;
        left -= take;
    }
}

/// The low `n` bits of a word (`n` at most 64).
fn mask_of(n: u32) -> u64 {
    if n >= 64 { u64::MAX } else { (1u64 << n) - 1 }
}

#[derive(Default)]
struct KindPool {
    /// By number; `None`: released, the number free for the next heap made.
    blocks: Vec<Option<Block>>,
    /// Each buffer placed (by raw pointer), the pool's own reference to it,
    /// its block, first slot and slots.
    live: HashMap<usize, (ID3D12Resource, usize, u32, u32)>,
    reclaimed: Option<Instant>,
    /// Said once: no more heaps of this kind can be made.
    refused: bool,
}

impl KindPool {
    /// The slots of buffers only the pool holds any more are free again.
    fn reclaim(&mut self, now: Instant) {
        self.reclaimed = Some(now);
        let blocks = &mut self.blocks;
        self.live.retain(|_, (buffer, block, first, n)| {
            if crate::host::references(buffer) <= 1 {
                if let Some(Some(block)) = blocks.get_mut(*block) {
                    block.set(*first, *n, false);
                    if block.empty() {
                        block.empty_since = Some(now);
                    }
                }
                false
            } else {
                true
            }
        });
    }

    /// A heap and its first run of `n` free slots in a row.
    fn room(&self, n: u32) -> Option<(usize, u32)> {
        self.blocks.iter().enumerate().find_map(|(at, block)| {
            let block = block.as_ref()?;
            block.run(n).map(|first| (at, first))
        })
    }

    /// Room for `n` slots: in a heap there, else after a reclaim, else in a
    /// new heap.
    #[track_caller]
    fn place(
        &mut self,
        kind: Kind,
        device: &ID3D12Device,
        n: u32,
        caller: &'static std::panic::Location<'static>,
    ) -> Option<(usize, u32, Option<*mut u8>)> {
        let now = Instant::now();
        if self.reclaimed.is_none_or(|t| now.duration_since(t) >= RECLAIM_EVERY) {
            self.reclaim(now);
        }
        if let Some((at, first)) = self.room(n) {
            return Some((at, first, self.span_of(at, first)));
        }
        self.reclaim(now);
        if let Some((at, first)) = self.room(n) {
            return Some((at, first, self.span_of(at, first)));
        }
        if kind == Kind::Zeroed && self.refused {
            return None;
        }
        let size = kind.heap_size();
        let properties = match kind {
            Kind::Zeroed => D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_GPU_UPLOAD, ..Default::default() },
            _ => D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() },
        };
        let desc = D3D12_HEAP_DESC {
            SizeInBytes: size,
            Properties: properties,
            // A GPU upload heap's alignment is the system's; a default heap
            // of buffers is placed at the resource's own.
            Alignment: if kind == Kind::Zeroed { 0 } else { D3D12_DEFAULT_RESOURCE_PLACEMENT_ALIGNMENT as u64 },
            Flags: D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS | crate::host::not_resident(),
        };
        let mut heap: Option<ID3D12Heap> = None;
        // SAFETY: plain creation of a heap of the kind asked for.
        let made = unsafe { device.CreateHeap(&desc, &mut heap) };
        let Some(heap) = made.ok().and(heap) else {
            if kind == Kind::Zeroed && !self.refused {
                self.refused = true;
                tracing::warn!("zeroed placed buffers: no GPU upload heap could be made; such buffers stay committed");
            }
            static SAID: Mutex<Vec<usize>> = Mutex::new(Vec::new());
            if !SAID.lock().unwrap_or_else(|e| e.into_inner()).contains(&kind.index()) {
                SAID.lock().unwrap_or_else(|e| e.into_inner()).push(kind.index());
                tracing::warn!(kind = kind.name(), size, "no heap for small buffers; committed ones are made");
            }
            return None;
        };
        if let Err(e) = crate::host::resident(device, &heap).and_then(|()| crate::host::mapped_at(device, caller)) {
            tracing::warn!(error = %e, kind = kind.name(), "heap for small buffers could not be made resident; committed ones are made");
            return None;
        }
        let span = if kind == Kind::Zeroed {
            let Some(span) = span_of(device, &heap, size) else {
                if !self.refused {
                    self.refused = true;
                    tracing::warn!(
                        "zeroed placed buffers: a GPU upload heap could not be mapped; such buffers stay committed"
                    );
                }
                return None;
            };
            Some(span)
        } else {
            None
        };
        crate::ledger::note(&heap, crate::ledger::slot_at("card buffer pool", caller, true), size, || {
            format!("a {} MB heap of small {} buffers", size >> 20, kind.name())
        });
        let slots = (size / SLOT) as usize;
        let words = slots.div_ceil(64);
        let made = Block { heap, span, size, used: vec![0u64; words], empty_since: Some(Instant::now()) };
        let at = match self.blocks.iter().position(Option::is_none) {
            Some(i) => {
                self.blocks[i] = Some(made);
                i
            }
            None => {
                self.blocks.push(Some(made));
                self.blocks.len() - 1
            }
        };
        if self.blocks.len() % 16 == 1 {
            let used: u64 = self
                .blocks
                .iter()
                .flatten()
                .map(|b| u64::from(b.used.iter().map(|w| w.count_ones()).sum::<u32>()) * SLOT)
                .sum();
            tracing::info!(
                kind = kind.name(),
                heaps = self.blocks.iter().flatten().count(),
                mb = (self.blocks.iter().flatten().count() as u64 * size) >> 20,
                used_mb = used >> 20,
                buffers = self.live.len(),
                "small device-local buffers: a heap more (VICTORY_CARD_POOL)"
            );
        }
        Some((at, 0, self.span_of(at, 0)))
    }

    /// The address of slot `first` in block `at`'s mapping, for
    /// [`Kind::Zeroed`].
    fn span_of(&self, at: usize, first: u32) -> Option<*mut u8> {
        let block = self.blocks.get(at)?.as_ref()?;
        let &(_, data) = block.span.as_ref()?;
        // SAFETY: inside the heap's mapping.
        Some(unsafe { data.add(first as usize * SLOT as usize) })
    }

    /// Gives the piece `first, n` of block `at` back without a buffer placed
    /// in it (the buffer could not be made).
    fn give(&mut self, at: usize, first: u32, n: u32) {
        if let Some(Some(block)) = self.blocks.get_mut(at) {
            block.set(first, n, false);
            if block.empty() {
                block.empty_since = Some(Instant::now());
            }
        }
    }

    /// Takes out the heaps that have stayed empty for `secs` seconds (none
    /// for `0`, which keeps them). The caller drops them off the thread that
    /// presents.
    fn release_old(&mut self, now: Instant, secs: u64) -> Vec<Block> {
        let mut released = Vec::new();
        if secs == 0 {
            return released;
        }
        for at in 0..self.blocks.len() {
            let old = self.blocks[at].as_ref().is_some_and(|block| {
                block.empty() && block.empty_since.is_some_and(|since| now.duration_since(since).as_secs() >= secs)
            });
            if old && let Some(block) = self.blocks[at].take() {
                released.push(block);
            }
        }
        released
    }
}

struct Pool {
    kinds: [KindPool; KINDS],
}

static POOL: Mutex<Option<Pool>> = Mutex::new(None);

fn pool() -> std::sync::MutexGuard<'static, Option<Pool>> {
    POOL.lock().unwrap_or_else(|e| e.into_inner())
}

fn new_pool() -> Pool {
    Pool { kinds: std::array::from_fn(|_| KindPool::default()) }
}

/// Whether small buffers are placed here (`VICTORY_CARD_POOL=0`: no).
pub(crate) fn on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_CARD_POOL").is_none_or(|v| v != "0"))
}

/// Whether short-lived buffers get heaps of their own (`VICTORY_CARD_SPLIT=0`:
/// placed with the long-lived ones).
fn split_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| split_for(std::env::var_os("VICTORY_CARD_SPLIT").as_deref()))
}

fn split_for(value: Option<&std::ffi::OsStr>) -> bool {
    value.is_none_or(|v| v != "0")
}

/// How long a kind's heap may stay empty before it is released
/// (`VICTORY_HEAP_SPARE_SECS`, 30 by default; `0` keeps it, as before).
fn spare_secs() -> u64 {
    static SECS: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    *SECS.get_or_init(|| spare_secs_for(std::env::var("VICTORY_HEAP_SPARE_SECS").ok().as_deref()))
}

fn spare_secs_for(value: Option<&str>) -> u64 {
    value.and_then(|v| v.trim().parse::<u64>().ok()).unwrap_or(30)
}

/// A zeroed heap's size (`VICTORY_ZEROED_HEAP_MB`, 4 to 64, 16 by default).
fn zeroed_heap_size() -> u64 {
    static SIZE: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    *SIZE.get_or_init(|| zeroed_heap_mb_for(std::env::var("VICTORY_ZEROED_HEAP_MB").ok().as_deref()) << 20)
}

fn zeroed_heap_mb_for(value: Option<&str>) -> u64 {
    value
        .and_then(|v| v.trim().parse::<u64>().ok())
        .filter(|mb| (4..=64).contains(mb))
        .unwrap_or(16)
}

/// Whether [`zeroed_buffer`] places: the host has GPU upload heaps and
/// `VICTORY_ZEROED_HEAPS` is not `0`.
fn zeroed_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        let asked = std::env::var_os("VICTORY_ZEROED_HEAPS").is_none_or(|v| v != "0");
        let supported = crate::host::host().is_some_and(|h| h.mapped_card_memory());
        let on = zeroed_allowed(asked, supported);
        tracing::info!(
            on,
            asked,
            supported,
            "zeroed placed buffers (VICTORY_ZEROED_HEAPS): buffers of 64 to 512 KiB that start zeroed are placed in GPU upload heaps"
        );
        on
    })
}

fn zeroed_allowed(asked: bool, supported: bool) -> bool {
    asked && supported
}

/// The length `zeroed_buffer` places for `size`, or `None` past
/// [`ZEROED_MOST`] (or for nothing).
fn zeroed_len(size: u64) -> Option<u64> {
    let len = size.max(1).next_multiple_of(SLOT);
    (size > 0 && len <= ZEROED_MOST).then_some(len)
}

/// A buffer in the heap itself, over the whole of it, mapped for writing: what
/// [`Kind::Zeroed`] pieces are cleared through.
fn span_of(device: &ID3D12Device, heap: &ID3D12Heap, size: u64) -> Option<(ID3D12Resource, *mut u8)> {
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Width: size,
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        ..Default::default()
    };
    let mut made: Option<ID3D12Resource> = None;
    let mut data = std::ptr::null_mut();
    // SAFETY: a heap of ours; the buffer is only mapped, never used on the card.
    unsafe {
        device.CreatePlacedResource(heap, 0, &desc, D3D12_RESOURCE_STATE_COMMON, None, &mut made).ok()?;
        let span = made?;
        // An empty read range: the CPU only writes through it.
        span.Map(0, Some(&D3D12_RANGE { Begin: 0, End: 0 }), Some(&mut data)).ok()?;
        (!data.is_null()).then_some((span, data.cast()))
    }
}

/// A buffer of `size` bytes from the heaps of `kind`: placed in a slot of
/// theirs (in a [`Kind::Zeroed`] heap, its piece cleared through the heap's
/// mapping first), or `None` if it is too big for them, the pool is off, or
/// the heap or the buffer could not be made (the caller then makes a
/// committed one).
#[track_caller]
fn place(kind: Kind, device: &ID3D12Device, size: u64) -> Option<ID3D12Resource> {
    if !on() || size == 0 || size > kind.most() {
        return None;
    }
    let kind = kind.heaps();
    let caller = std::panic::Location::caller();
    let mut guard = pool();
    let pool = guard.get_or_insert_with(new_pool);
    let n = size.div_ceil(SLOT) as u32;
    let (block, first, data) = pool.kinds[kind.index()].place(kind, device, n, caller)?;
    if let Some(data) = data {
        // SAFETY: the piece's bytes in the heap's mapping, ours alone now.
        unsafe { std::ptr::write_bytes(data, 0, n as usize * SLOT as usize) };
        // The write-combined stores done before the buffer is handed out.
        std::sync::atomic::fence(Ordering::SeqCst);
    }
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
    let heap = pool.kinds[kind.index()].blocks[block].as_ref()?.heap.clone();
    // SAFETY: a buffer at a 64 KiB multiple of a buffer heap, inside it, over
    // slots no live buffer has.
    let made = unsafe {
        device.CreatePlacedResource(&heap, u64::from(first) * SLOT, &desc, D3D12_RESOURCE_STATE_COMMON, None, &mut buffer)
    };
    if let Err(e) = made {
        pool.kinds[kind.index()].give(block, first, n);
        tracing::warn!(error = %e, size, kind = kind.name(), "no placed small buffer; a committed one is made");
        return None;
    }
    let Some(buffer) = buffer else {
        pool.kinds[kind.index()].give(block, first, n);
        return None;
    };
    #[cfg(feature = "diagnostics")]
    crate::book::made(&buffer, || "a pooled unordered access buffer".into());
    let kind_pool = &mut pool.kinds[kind.index()];
    if let Some(Some(block_at)) = kind_pool.blocks.get_mut(block) {
        block_at.set(first, n, true);
        block_at.empty_since = None;
    }
    kind_pool.live.insert(buffer.as_raw() as usize, (buffer.clone(), block, first, n));
    Some(buffer)
}

/// A buffer of `size` bytes in the card's own memory that shaders may write
/// and indirect execution may read, starting in the common state (as
/// `Host::uav_buffer` makes one), placed in a shared heap; `None` if it is
/// too big for the pool, the pool is off, or the heap or the buffer could not
/// be made (the caller then makes a committed one).
///
/// Only use for buffers that are fully written or zeroed before being read:
/// reused slots can hold bytes from an earlier dropped buffer.
#[track_caller]
pub(crate) fn buffer(device: &ID3D12Device, size: u64) -> Option<ID3D12Resource> {
    place(Kind::Card, device, size)
}

/// [`buffer`] for a buffer that lives a submission or two (a list's batch
/// buffers, budgets and indirect argument scratch): its own heaps
/// (`VICTORY_CARD_SPLIT=0`: with the long-lived ones).
#[track_caller]
pub(crate) fn brief_buffer(device: &ID3D12Device, size: u64) -> Option<ID3D12Resource> {
    place(Kind::Brief, device, size)
}

/// A buffer of `size` bytes in the card's memory for a committed one that must
/// start zeroed: placed in a [`Kind::Zeroed`] heap (a GPU upload heap), its
/// piece cleared through the heap's mapping before it is placed. `None` past
/// [`ZEROED_MOST`], where the host has no GPU upload heaps or none can be made
/// (the caller makes a committed one). Its piece was a buffer's that the host
/// destroyed, so no submission uses it; a later one sees the cleared bytes
/// (`ExecuteCommandLists` orders what the CPU wrote before it).
#[track_caller]
pub(crate) fn zeroed_buffer(device: &ID3D12Device, size: u64) -> Option<ID3D12Resource> {
    if zeroed_len(size).is_none() || !zeroed_on() {
        return None;
    }
    place(Kind::Zeroed, device, size)
}

/// Once a second: releases each kind's heaps that have stayed empty for
/// [`spare_secs`]. Called by the host's sweep (`crate::host`).
pub(crate) fn second() {
    let secs = spare_secs();
    if secs == 0 {
        return;
    }
    let now = Instant::now();
    let mut released: Vec<(Kind, Block)> = Vec::new();
    {
        let mut guard = pool();
        let Some(pool) = guard.as_mut() else { return };
        for (i, kind) in KIND_OF.iter().enumerate() {
            let kind_pool = &mut pool.kinds[i];
            for block in kind_pool.release_old(now, secs) {
                released.push((*kind, block));
            }
        }
    }
    for (kind, block) in released {
        tracing::debug!(kind = kind.name(), mb = block.size >> 20, "small buffers: releasing a heap that has stayed empty");
        // No byte weight: a heap is a driver object, not RAM. Dropped only
        // once what runs now has finished, off the presenting thread.
        if let Some((span, _)) = block.span {
            crate::host::retire((block.heap, span));
        } else {
            crate::host::retire(block.heap);
        }
    }
}

/// The kind of heap `buffer` was placed in, if the pool still holds it
/// (tests).
#[cfg(test)]
fn kind_holding(buffer: &ID3D12Resource) -> Option<Kind> {
    let guard = pool();
    let pool = guard.as_ref()?;
    let raw = buffer.as_raw() as usize;
    KIND_OF.iter().copied().find(|kind| pool.kinds[kind.index()].live.contains_key(&raw))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn masks_cover_the_slots_asked() {
        assert_eq!(mask_of(1), 1);
        assert_eq!(mask_of(3), 0b111);
        assert_eq!(mask_of(64), u64::MAX);
        let mut used = vec![0u64; 4];
        set_bits(&mut used, 3, 2, true);
        assert_eq!(used[0], 0b11000);
        set_bits(&mut used, 3, 2, false);
        assert_eq!(used[0], 0);
        // Across a word: 70 slots from 60 in a heap of four words.
        set_bits(&mut used, 60, 70, true);
        assert_eq!(used[0], 0xF << 60);
        assert_eq!(used[1], u64::MAX);
        assert_eq!(used[2], 0b11);
        assert_eq!(used[3], 0);
        set_bits(&mut used, 60, 70, false);
        assert_eq!(used, vec![0; 4]);
        assert!(run_free(&used, 0, 70));
        set_bits(&mut used, 63, 2, true);
        assert!(!run_free(&used, 62, 2), "a used slot breaks the run");
    }

    #[test]
    fn room_finds_runs_of_free_slots() {
        let Some(host) = crate::host::host() else {
            return;
        };
        let mut pool = KindPool::default();
        assert_eq!(pool.room(1), None, "no heaps");
        let desc = D3D12_HEAP_DESC {
            SizeInBytes: BLOCK,
            Properties: D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() },
            Alignment: D3D12_DEFAULT_RESOURCE_PLACEMENT_ALIGNMENT as u64,
            Flags: D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS,
        };
        let mut heap: Option<ID3D12Heap> = None;
        unsafe { host.device.CreateHeap(&desc, &mut heap) }.unwrap();
        pool.blocks.push(Some(Block {
            heap: heap.unwrap(),
            span: None,
            size: BLOCK,
            used: vec![0b1011],
            empty_since: None,
        }));
        assert_eq!(pool.room(1), Some((0, 2)));
        assert_eq!(pool.room(2), Some((0, 4)));
        pool.blocks[0].as_mut().unwrap().used[0] = u64::MAX >> 1;
        assert_eq!(pool.room(1), Some((0, 63)), "the first free slot past the used ones");
        assert_eq!(pool.room(2), None, "no two free in a row");
    }

    /// A slot is placed again only once nothing but the pool holds the buffer
    /// that was there.
    #[test]
    fn a_slot_is_taken_again_only_when_nothing_holds_its_buffer() {
        let Some(host) = crate::host::host() else {
            return;
        };
        let _one = crate::watch::one_test_at_a_time();
        let at = |r: &ID3D12Resource| unsafe { r.GetGPUVirtualAddress() };
        let held = buffer(&host.device, 64 << 10).expect("placed");
        let place = at(&held);
        // Many more while it is held: none lands on its slot.
        let others: Vec<_> = (0..200).map(|_| buffer(&host.device, 256).expect("placed")).collect();
        assert!(others.iter().all(|o| at(o) != place), "a held buffer's slot is not given out");
        drop(others);
        drop(held);
        // Not held any more: its slot (and the others') come back.
        let used = {
            let mut guard = pool();
            let kind_pool = &mut guard.as_mut().unwrap().kinds[Kind::Card.index()];
            kind_pool.reclaim(Instant::now());
            kind_pool
                .blocks
                .iter()
                .flatten()
                .map(|b| u64::from(b.used.iter().map(|w| w.count_ones()).sum::<u32>()) * SLOT)
                .sum::<u64>()
        };
        assert!(used < 200 * SLOT, "the dropped buffers' slots are free again");
    }

    /// The buffers that must start zeroed are only placed where the host has
    /// GPU upload heaps and the switch is not `0`.
    #[test]
    fn zeroed_placement_needs_the_switch_and_the_host() {
        assert!(zeroed_allowed(true, true));
        assert!(!zeroed_allowed(false, true));
        assert!(!zeroed_allowed(true, false));
        assert!(!zeroed_allowed(false, false));
        // The sizes it takes: over 60 and up to 512 KiB, on 64 KiB.
        assert_eq!(zeroed_len(64 << 10), Some(64 << 10));
        assert_eq!(zeroed_len((60 << 10) + 1), Some(64 << 10));
        assert_eq!(zeroed_len(512 << 10), Some(512 << 10));
        assert_eq!(zeroed_len((512 << 10) + 1), None);
        assert_eq!(zeroed_len(0), None);
        assert_eq!(zeroed_len((256 << 10) + 1), Some(320 << 10));
    }

    /// The zeroed heap's size comes from `VICTORY_ZEROED_HEAP_MB`, 4 to 64 MiB.
    #[test]
    fn a_zeroed_heaps_size_is_parsed_and_clamped() {
        assert_eq!(zeroed_heap_mb_for(None), 16);
        assert_eq!(zeroed_heap_mb_for(Some("0")), 16);
        assert_eq!(zeroed_heap_mb_for(Some("64")), 64);
        assert_eq!(zeroed_heap_mb_for(Some("65")), 16);
        assert_eq!(zeroed_heap_mb_for(Some("4")), 4);
        assert_eq!(zeroed_heap_mb_for(Some("junk")), 16);
    }

    /// `VICTORY_CARD_SPLIT=0` places the short-lived buffers with the
    /// long-lived ones; the spare time is 30 s unless asked otherwise and `0`
    /// keeps a heap for good.
    #[test]
    fn the_split_switch_and_the_spare_time_are_parsed() {
        use std::ffi::OsStr;
        assert!(split_for(None));
        assert!(split_for(Some(OsStr::new("1"))));
        assert!(!split_for(Some(OsStr::new("0"))));
        assert_eq!(spare_secs_for(None), 30);
        assert_eq!(spare_secs_for(Some("0")), 0);
        assert_eq!(spare_secs_for(Some("5")), 5);
        assert_eq!(spare_secs_for(Some("junk")), 30);
        // The kinds' heaps: brief is card's with the split off.
        assert_eq!(Kind::Brief.heaps(), Kind::Brief);
        assert_eq!(Kind::Card.heaps(), Kind::Card);
        assert_eq!(Kind::Zeroed.heaps(), Kind::Zeroed);
        assert_eq!(Kind::Zeroed.heap_size(), zeroed_heap_size());
        assert_eq!(Kind::Card.heap_size(), BLOCK);
        assert_eq!(Kind::Zeroed.most(), ZEROED_MOST);
        assert_eq!(Kind::Brief.most(), MOST);
    }

    /// A zeroed buffer comes back with its bytes zeroed however much the
    /// buffer before it wrote, and takes its size on 64 KiB.
    #[test]
    fn zeroed_buffers_are_cleared_as_they_are_taken() {
        let Some(host) = crate::host::host() else {
            return;
        };
        if !crate::host::host().is_some_and(|h| h.mapped_card_memory()) {
            return;
        }
        let _one = crate::watch::one_test_at_a_time();
        let size = 64 << 10;
        let Some(buffer) = zeroed_buffer(&host.device, size) else {
            return;
        };
        let mut rig = match crate::inplace::Rig::new(&host.device) {
            Ok(rig) => rig,
            Err(_) => return,
        };
        rig.store(&buffer, 0, &[0x5a; 256]).expect("the card writes the piece");
        let wrote = rig.fetch(&buffer, 0, 256).expect("the card reads it back");
        assert!(wrote.iter().all(|&b| b == 0x5a));
        drop(buffer);
        // Nothing holds it any more: its slot comes back.
        {
            let mut guard = pool();
            guard.as_mut().unwrap().kinds[Kind::Zeroed.index()].reclaim(Instant::now());
        }
        // The next buffer of that size goes in the same slot and starts zeroed.
        let again = zeroed_buffer(&host.device, size).expect("placed again");
        let bytes = rig.fetch(&again, 0, 256).expect("the card reads it");
        assert!(bytes.iter().all(|&b| b == 0), "a reused piece is cleared before it is handed out");
    }

    /// The buffers that live a submission or two are cut from heaps of their
    /// own, so a burst of them cannot keep a long-lived piece's heap.
    #[test]
    fn brief_buffers_get_heaps_of_their_own() {
        let Some(host) = crate::host::host() else {
            return;
        };
        let _one = crate::watch::one_test_at_a_time();
        let long = buffer(&host.device, 64 << 10).expect("placed");
        let short = brief_buffer(&host.device, 64 << 10).expect("placed");
        if split_on() {
            assert_eq!(kind_holding(&long), Some(Kind::Card), "a long-lived buffer is cut from the card kind");
            assert_eq!(kind_holding(&short), Some(Kind::Brief), "a short-lived buffer is cut from its own kind");
        } else {
            assert_eq!(kind_holding(&short), Some(Kind::Card), "VICTORY_CARD_SPLIT=0 places it with the others");
        }
        assert_ne!(unsafe { long.GetGPUVirtualAddress() }, unsafe { short.GetGPUVirtualAddress() });
    }

    /// A heap that has stayed empty for the spare time is released; `0`
    /// seconds keeps it, as `VICTORY_HEAP_SPARE_SECS=0` asks.
    #[test]
    fn empty_heaps_are_released_after_the_spare_time() {
        let Some(host) = crate::host::host() else {
            return;
        };
        let _one = crate::watch::one_test_at_a_time();
        let first = buffer(&host.device, 64 << 10).expect("placed");
        drop(first);
        let now = Instant::now();
        let mut guard = pool();
        let kind_pool = &mut guard.as_mut().unwrap().kinds[Kind::Card.index()];
        kind_pool.reclaim(now);
        for block in kind_pool.blocks.iter_mut().flatten() {
            if block.empty() {
                // As if it had emptied longer ago than the spare time.
                block.empty_since = Some(now - Duration::from_secs(31));
            }
        }
        assert!(kind_pool.release_old(now, 0).is_empty(), "VICTORY_HEAP_SPARE_SECS=0 keeps every heap");
        let released = kind_pool.release_old(now, 30);
        assert!(!released.is_empty(), "a heap empty for longer than the spare time goes");
        drop(released);
        // The pool makes a new heap for the next buffer.
        drop(guard);
        let again = buffer(&host.device, 64 << 10).expect("placed again");
        assert_eq!(kind_holding(&again), Some(Kind::Card));
    }
}
