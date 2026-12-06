use std::collections::HashMap;
use std::sync::atomic::{
    AtomicU32, AtomicU64, AtomicUsize,
    Ordering::{AcqRel, Acquire, Relaxed, Release},
};
use std::sync::{Mutex, OnceLock};

use windows::Win32::Graphics::Direct3D12::ID3D12Resource;
use windows::core::Interface;

use crate::descriptor::host::HostHeap;
use crate::descriptor::{Heap, VIEW_TAG, View};

pub(crate) const SLOTS: u32 = 1 << 20;
pub(crate) const RESERVED: u32 = 2 * victory_shader::emit::RECORDS_CHUNKS + 2;
pub(crate) const BUFFER: u32 = 1 << 31;
pub(crate) const UNCOVERED: u32 = 1 << 30;
pub(crate) const SLOT: u32 = victory_shader::emit::RECORD_SLOTS;
const ROW: usize = 16;
const ROWS: usize =
    (victory_shader::emit::RECORDS_ENTRIES + victory_shader::emit::RECORDS_SHAPES) as usize;
const SHARDS: usize = 64;
const AUDIT: u32 = 8192;
const LONG: u32 = 64;
const BUSY: u32 = 1 << 30;
const SIDE: usize = 64 << 20;
const PLACES: usize = victory_shader::emit::RECORD_PLACES as usize;
const PLACE: usize = 16;
const KICKS: usize = 64;
const MOST: u64 = 64 << 10;

type Shard = Mutex<HashMap<u64, u32, std::hash::BuildHasherDefault<crate::host::AddressHash>>>;

pub(crate) struct Canon {
    heap: &'static Heap,
    pub(crate) host: &'static HostHeap,
    start: u64,
    keys: Box<[AtomicU64]>,
    refs: Box<[AtomicU32]>,
    named: Box<[AtomicU32]>,
    shards: Box<[Shard]>,
    free: Mutex<Vec<u32>>,
    next: AtomicU32,
    cursor: AtomicU32,
}

unsafe impl Send for Canon {}
unsafe impl Sync for Canon {}

static STATS: [AtomicU64; 23] = [const { AtomicU64::new(0) }; 23];
static STEP: AtomicU32 = AtomicU32::new(1);
static REST: AtomicU32 = AtomicU32::new(u32::MAX);

fn step() -> u32 {
    STEP.load(Relaxed)
}
const MADE: usize = 0;
const FREED: usize = 1;
const TOLD: usize = 2;
const MOVED: usize = 3;
const STALE: usize = 4;
const RESTED: usize = 16;
pub(crate) const SCANNED: usize = 5;
pub(crate) const SLOW: usize = 6;
const COPIED: usize = 7;
const COPIED_BYTES: usize = 8;
const LEFT: usize = 9;
const STOOD: usize = 10;
const FULL: usize = 11;
pub(crate) const FRESH: usize = 12;
pub(crate) const WRITTEN: usize = 13;
pub(crate) const AGAIN: usize = 14;
pub(crate) const FIRST: usize = 15;
pub(crate) const UNPLANNED: usize = 17;
pub(crate) const APART: usize = 20;
const UNMADE: usize = 21;
const UNPLACED: usize = 22;

pub(crate) fn count(what: usize, n: u64) {
    STATS[what].fetch_add(n, Relaxed);
}

pub(crate) fn apart(address: u64, len: u64, format: u32, unordered: bool) {
    if STATS[APART].fetch_add(1, Relaxed) < 24 {
        tracing::warn!(
            address = format_args!("{address:#x}"),
            len,
            format,
            unordered,
            covered = covered(address, len),
            "records: a buffer view read by number is made on a copy apart from title memory"
        );
    }
}

pub(crate) fn unmade(view: &View) -> bool {
    let Some((start, len)) = range(view).filter(|&(start, len)| start != 0 && len != 0) else {
        return false;
    };
    static SAID: AtomicU32 = AtomicU32::new(0);
    STATS[UNMADE].fetch_add(1, Relaxed);
    if SAID.fetch_add(1, Relaxed) < 16 {
        tracing::warn!(
            start = format_args!("{start:#x}"),
            len,
            covered = covered(start, len),
            word = format_args!("{:#x}", crate::descriptor::host::slot_word(view)),
            "records: a buffer view read by number could not be made yet; it is tried again when it is next named"
        );
    }
    true
}

pub(crate) fn canon() -> &'static Canon {
    static CANON: OnceLock<Canon> = OnceLock::new();
    let mut fresh = false;
    let c = CANON.get_or_init(|| {
        fresh = true;
        Canon::new()
    });
    if fresh {
        READY.store(std::ptr::from_ref(c) as usize, Release);
        for (chunk, buffer, bytes) in crate::um::mirrors() {
            c.show(chunk, &buffer, bytes);
        }
        match table() {
            Some(t) => c.host.raw_at(
                victory_shader::emit::records() + 2 * victory_shader::emit::RECORDS_CHUNKS,
                &t.buffer,
                t.offset,
                (ROWS * ROW) as u64,
            ),
            None => tracing::error!(
                "records: no table of the views' places; buffers read by their records read nothing"
            ),
        }
        match places() {
            Some(p) => c.host.raw_at(
                victory_shader::emit::records() + 2 * victory_shader::emit::RECORDS_CHUNKS + 1,
                &p.card.buffer,
                p.card.offset,
                (PLACES * PLACE) as u64,
            ),
            None => tracing::error!(
                "records: no table of the views' slots; textures read by their records read nothing"
            ),
        }
        tracing::info!(
            slots = SLOTS,
            first = victory_shader::emit::records(),
            "records: the card reads the title's view records and its memory by address"
        );
    }
    c
}

static READY: AtomicUsize = AtomicUsize::new(0);

pub(crate) fn mirrored(chunk: usize, buffer: &ID3D12Resource, bytes: u64) {
    let at = READY.load(Acquire);
    if at != 0 {
        unsafe { &*(at as *const Canon) }.show(chunk, buffer, bytes);
    }
}

pub(crate) fn before_send() {
    crate::um::mirror_wanted();
}

fn shard_of(key: u64) -> usize {
    (key.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 58) as usize % SHARDS
}

fn key_of(i: u32, generation: u32) -> u64 {
    u64::from(generation) << 32 | u64::from(i)
}

fn read(handle: u64) -> [u32; 4] {
    unsafe { (handle as *const [u32; 4]).read_volatile() }
}

struct Table {
    buffer: ID3D12Resource,
    offset: u64,
    data: usize,
}

unsafe impl Send for Table {}
unsafe impl Sync for Table {}

impl Table {
    fn new(bytes: usize, name: &'static str, said: &'static str) -> Option<Table> {
        let card = Some(crate::um::own(bytes, true)).flatten().and_then(|at| {
            let (buffer, offset) = crate::um::mirror_at(at as u64, bytes as u64)?;
            Some(Table {
                buffer,
                offset,
                data: at,
            })
        });
        let table = match card {
            Some(table) => table,
            None => {
                let (buffer, data) = crate::host::host()?.upload_buffer(bytes as u64)?;
                crate::host::name(&buffer, || name.to_owned());
                Table {
                    buffer,
                    offset: 0,
                    data: data as usize,
                }
            }
        };
        unsafe { std::ptr::write_bytes(table.data as *mut u8, 0, bytes) };
        tracing::info!(
            at = format_args!("{:#x}", table.data),
            mb = bytes >> 20,
            card = crate::um::dedicated_vram(table.data, bytes),
            "records: {said}"
        );
        Some(table)
    }
}

fn table() -> Option<&'static Table> {
    static TABLE: OnceLock<Option<Table>> = OnceLock::new();
    TABLE
        .get_or_init(|| {
            Table::new(
                ROWS * ROW,
                "where the views of title memory lie, by record",
                "the table of the views' places",
            )
        })
        .as_ref()
}

struct Places {
    card: Table,
    held: Box<[AtomicU32]>,
    moving: Mutex<()>,
}

fn places() -> Option<&'static Places> {
    static PLACES_TABLE: OnceLock<Option<Places>> = OnceLock::new();
    PLACES_TABLE
        .get_or_init(|| {
            Some(Places {
                card: Table::new(
                    PLACES * PLACE,
                    "the views' slots, by record",
                    "the table of the views' slots",
                )?,
                held: (0..PLACES).map(|_| AtomicU32::new(0)).collect(),
                moving: Mutex::new(()),
            })
        })
        .as_ref()
}

fn places_of(key: u64) -> [usize; 2] {
    victory_shader::emit::record_places(key as u32, (key >> 32) as u32)
        .map(|place| place as usize % PLACES)
}

impl Places {
    fn put(&self, at: usize, key: u64, slot: u32) {
        let to = (self.card.data + at * PLACE) as *mut u32;
        unsafe {
            to.add(2).write_volatile(0);
            to.write_volatile(key as u32);
            to.add(1).write_volatile((key >> 32) as u32);
            to.add(2).write_volatile(slot);
        }
        self.held[at].store(slot, Release);
    }

    fn find(&self, keys: &[AtomicU64], key: u64) -> u32 {
        for at in places_of(key) {
            let slot = self.held[at].load(Acquire);
            if slot != 0
                && keys
                    .get(slot as usize)
                    .is_some_and(|k| k.load(Acquire) == key)
            {
                return slot;
            }
        }
        0
    }

    fn way(&self, keys: &[AtomicU64], first: usize) -> Option<Vec<usize>> {
        let mut way = vec![first];
        while let Some(&at) = way.last() {
            let slot = self.held[at].load(Acquire);
            if slot == 0 {
                return Some(way);
            }
            if way.len() > KICKS {
                return None;
            }
            let [a, b] = places_of(keys.get(slot as usize)?.load(Acquire));
            let next = if a == at { b } else { a };
            if way.contains(&next) {
                return None;
            }
            way.push(next);
        }
        None
    }

    fn insert(&self, keys: &[AtomicU64], key: u64, slot: u32) -> bool {
        let _moving = self.moving.lock().unwrap_or_else(|e| e.into_inner());
        let [a, b] = places_of(key);
        let Some(way) = self.way(keys, a).or_else(|| self.way(keys, b)) else {
            return false;
        };
        for pair in way.windows(2).rev() {
            let moved = self.held[pair[0]].load(Acquire);
            let Some(moved_key) = keys.get(moved as usize).map(|k| k.load(Acquire)) else {
                return false;
            };
            self.put(pair[1], moved_key, moved);
        }
        self.put(way[0], key, slot);
        true
    }

    fn remove(&self, key: u64, slot: u32) {
        let _moving = self.moving.lock().unwrap_or_else(|e| e.into_inner());
        for at in places_of(key) {
            if self.held[at].load(Acquire) == slot {
                self.put(at, 0, 0);
            }
        }
    }
}

fn row(at: usize, view: Option<&View>) {
    let Some(t) = table() else {
        return;
    };
    if at >= ROWS {
        return;
    }
    let words = match view.map(|view| (kind(view), view)) {
        Some((Kind::Buffer, view)) => match range(view) {
            Some((start, len)) => {
                crate::um::lazy::want(start as usize, len as usize);
                crate::um::cpu_pointer(start, len, "raw address in record");
                [
                    start as u32,
                    (start >> 32) as u32,
                    len.min(u64::from(u32::MAX)) as u32,
                    crate::descriptor::host::slot_word(view),
                ]
            }
            None => [0; 4],
        },
        Some((Kind::Structure, view)) => {
            let at = crate::descriptor::host::view_address(view).unwrap_or(0);
            crate::um::cpu_pointer(at, 1, "acceleration structure");
            [at as u32, (at >> 32) as u32, u32::MAX, 0]
        }
        _ => [0; 4],
    };
    let to = (t.data + at * ROW) as *mut u32;
    for (n, word) in words.into_iter().enumerate() {
        unsafe { to.add(n).write_volatile(word) };
    }
}

#[cfg(feature = "diagnostics")]
pub(crate) fn seen(words: &[u32; 4]) -> Option<(u64, u32, u32)> {
    use victory_shader::emit::{RECORD_TAG, RECORDS_ENTRIES};
    let t = table()?;
    let [tag, first, second, _] = *words;
    let kind = second >> 30;
    let row = match kind {
        0 => first.min(RECORDS_ENTRIES - 2),
        2 => RECORDS_ENTRIES + (second >> 8 & 0x3F_FFFF),
        _ => RECORDS_ENTRIES - 1,
    };
    let at = (t.data + row as usize * ROW) as *const [u32; 4];
    let [off_lo, off_hi, table_len, word] = unsafe { at.read_volatile() };
    let at_lo = if kind == 0 { 0 } else { first };
    let at_hi = match kind {
        2 => second & 0xFF,
        1 => second & 0x7FFF,
        _ => 0,
    };
    let (lo, carry) = at_lo.overflowing_add(off_lo);
    let hi = at_hi.wrapping_add(off_hi).wrapping_add(u32::from(carry));
    let code = second >> 15 & 0x7FFF;
    let constant_len = if code < 0x4000 {
        code
    } else {
        (code & 0x3FFF) << 8
    };
    let len = if kind == 1 { constant_len } else { table_len };
    let len = if tag == RECORD_TAG { len } else { 0 };
    Some((u64::from(hi) << 32 | u64::from(lo), len, word))
}

#[cfg(feature = "diagnostics")]
pub(crate) fn expected(view: &View) -> Option<(u64, u64, u32, bool, bool)> {
    let (start, len) = range(view)?;
    Some((
        start,
        len,
        crate::descriptor::host::slot_word(view),
        typed(view),
        start == 0 || len == 0 || covered(start, len),
    ))
}

/// The range a program reading `view` as raw bytes finds for its record in
/// the table ([`row`]: the first byte's title address and the length), for
/// the record to carry it (`victory_shader::emit::records_carry_ranges`).
/// None for a constant buffer view, whose record names it whole, and for a
/// view of no buffer (no bytes there either).
pub(crate) fn carried_range(view: &View) -> Option<(u64, u32)> {
    match kind(view) {
        _ if matches!(view, View::Constant(..)) => None,
        Kind::Buffer => {
            range(view).map(|(start, len)| (start, len.min(u64::from(u32::MAX)) as u32))
        }
        Kind::Structure => Some((
            crate::descriptor::host::view_address(view).unwrap_or(0),
            u32::MAX,
        )),
        Kind::Texture | Kind::Other => None,
    }
}

/// Optional production-path census. Do not mix these diagnostic timings
/// with the uninstrumented paired benchmark or infer physical GPU time.
#[cfg(feature = "diagnostics")]
pub(crate) fn native_profile_start() -> Option<std::time::Instant> {
    static ON: OnceLock<bool> = OnceLock::new();
    (*ON.get_or_init(|| std::env::var("VICTORY_NATIVE_ABI_PROFILE").as_deref()==Ok("1")))
        .then(std::time::Instant::now)
}

#[cfg(feature = "diagnostics")]
pub(crate) fn native_profile_end(start: Option<std::time::Instant>, event: &'static str,
    count: usize, active: bool) {
    if let Some(start) = start {
        let ns = start.elapsed().as_nanos() as u64;
        static ROWS: AtomicU64 = AtomicU64::new(0);
        if ROWS.fetch_add(1,Relaxed) < 32768 {
            tracing::info!(target:"native_abi_profile",frame=crate::frame::current(),
                event,count,active,ns,"NATIVE_ABI_COMPONENT");
        }
    }
}

/// An immutable descriptor slot owned by the recording, not by a submission.
pub(crate) struct NativeRawLease {
    heap: &'static HostHeap,
    slot: u32,
    count: u32,
    // Descriptor heaps do not retain the referenced COM resources.
    _buffers: Vec<ID3D12Resource>,
}

impl NativeRawLease {
    pub(crate) fn index(&self) -> u32 { self.slot }
}

impl Drop for NativeRawLease {
    fn drop(&mut self) {
        // The recording owns these slots until its last execution retires.
        #[cfg(feature = "diagnostics")]
        let started = native_profile_start();
        for slot in self.slot..self.slot+self.count {
            self.heap.null_raw_at(slot);
        }
        self.heap.release(self.slot, self.count);
        #[cfg(feature = "diagnostics")]
        native_profile_end(started,"slot_retirement",self.count as usize,true);
    }
}

/// Pin the canonical generation for every execution of this recording.
pub(crate) struct NativeTextureLease {
    canon: &'static Canon,
    slot: u32,
    key: u64,
    view: View,
}

impl NativeTextureLease {
    pub(crate) fn index(&self) -> u32 { self.slot }
}

impl Drop for NativeTextureLease {
    fn drop(&mut self) { self.canon.release(self.slot); }
}

/// Return the already pinned slot for a validated generation. The canonical
/// places directory remains authoritative even for retained leases. No new
/// slot lookup registry is needed: the recording owns one lease per slot.
pub(crate) fn native_texture_binding(handle: u64, retained: &mut HashMap<u32, NativeTextureLease>, reuse: bool) -> Option<u32> {
    let words = read_native_record(handle)?;
    if words[0] != VIEW_TAG || words[3] & BUFFER != 0
        || words[4..6] != victory_shader::emit::record_place_offsets(words[1], words[2])
    { return None; }
    let c = canon();
    let key = key_of(words[1],words[2]);
    if reuse && !retained.is_empty() {
        let slot = places()?.find(&c.keys, key);
        if let Some(lease) = retained.get(&slot) {
            if lease.key != key || !c.holds(slot, key) { return None; }
            // Exact encoded placed shapes never change. Recycled object
            // views still require a live generation and the original view.
            if read_native_record(handle)? != words
                || (!crate::descriptor::native_placed_record(words[2])
                    && crate::descriptor::view_of(words[1], words[2]).as_ref() != Some(&lease.view))
            { return None; }
            #[cfg(feature = "diagnostics")]
            native_profile_end(native_profile_start(), "native_texture_retained", 1, true);
            return Some(slot);
        }
    }
    let view = crate::descriptor::view_of(words[1], words[2])?;
    if !matches!(kind(&view), Kind::Texture) || !crate::descriptor::host::is_texture_view(&view) {
        return None;
    }
    let header = [words[0],words[1],words[2],words[3]];
    let slot = resolve(c,&header);
    if slot == 0 || !c.hold(slot,key) { return None; }
    let lease = NativeTextureLease { canon:c, slot, key, view };
    // Match the shader's existing lookup, not just its stale slot hint.
    if places()?.find(&c.keys,key) != slot || read_native_record(handle)? != words
        || crate::descriptor::view_of(words[1],words[2]).as_ref() != Some(&lease.view)
    { return None; }
    // The acquired reference must be balanced even on validation failure.
    match retained.entry(slot) {
        std::collections::hash_map::Entry::Occupied(entry) => {
            let previous = entry.get();
            if previous.key != key || previous.view != lease.view { return None; }
        }
        std::collections::hash_map::Entry::Vacant(entry) => {
            entry.insert(lease);
        }
    }
    Some(slot)
}

#[cfg(test)]
fn prc_baseline_native_texture_binding(handle: u64, retained: &mut HashMap<u32, NativeTextureLease>, reuse: bool) -> Option<u32> {
    let words = read_native_record(handle)?;
    if words[0] != VIEW_TAG || words[3] & BUFFER != 0
        || words[4..6] != victory_shader::emit::record_place_offsets(words[1], words[2])
    { return None; }
    let c = canon();
    let key = key_of(words[1],words[2]);
    if reuse && !retained.is_empty() {
        let slot = places()?.find(&c.keys, key);
        if let Some(lease) = retained.get(&slot) {
            if lease.key != key || !c.holds(slot, key) { return None; }
            // Exact encoded placed shapes never change. Recycled object
            // views still require a live generation and the original view.
            if read_native_record(handle)? != words
                || (!crate::descriptor::native_placed_record(words[2])
                    && crate::descriptor::view_of(words[1], words[2]).as_ref() != Some(&lease.view))
            { return None; }
            #[cfg(feature = "diagnostics")]
            native_profile_end(native_profile_start(), "native_texture_retained", 1, true);
            return Some(slot);
        }
    }
    let view = crate::descriptor::view_of(words[1], words[2])?;
    if !matches!(kind(&view), Kind::Texture) || !crate::descriptor::host::is_texture_view(&view) {
        return None;
    }
    let header = [words[0],words[1],words[2],words[3]];
    let slot = resolve(c,&header);
    if slot == 0 || !c.hold(slot,key) { return None; }
    let lease = NativeTextureLease { canon:c, slot, key, view: view.clone() };
    // Match the shader's existing lookup, not just its stale slot hint.
    if places()?.find(&c.keys,key) != slot || read_native_record(handle)? != words
        || crate::descriptor::view_of(words[1],words[2]).as_ref() != Some(&view)
    { return None; }
    if let Some(previous) = retained.get(&slot) {
        if previous.key != key || previous.view != view { return None; }
        // The extra cold-path hold is balanced immediately.
    } else {
        retained.insert(slot, lease);
    }
    Some(slot)
}

#[cfg(test)]
#[test]
#[ignore = "requires a D3D12 host"]
fn native_texture_recording_retains_one_lease() {
    let c = canon();
    let mut record = [0u64; 4];
    let mut duplicate = [0u64; 4];
    let handle = record.as_mut_ptr() as u64;
    let alias = duplicate.as_mut_ptr() as u64;
    // A placed texture record; no physical title texture is needed for
    // this canonical-slot and recording-lease oracle.
    let mut resource = [0u32; 14];
    resource[0] = 3;
    let mut desc = [0u32; 16];
    desc[1] = 4;
    desc[10] = 0x2100_0000;
    desc[11] = 0x32;
    crate::descriptor::create_placed_srv(std::ptr::null(), &resource, &desc, handle);
    duplicate.copy_from_slice(&record);
    let mut retained = HashMap::new();
    let slot = native_texture_binding(handle, &mut retained, true).expect("cold texture");
    let refs = c.refs[slot as usize].load(Acquire);
    assert_ne!(refs, 0);
    for _ in 0..128 {
        assert_eq!(native_texture_binding(alias, &mut retained, true), Some(slot));
    }
    assert_eq!(retained.len(), 1);
    assert_eq!(c.refs[slot as usize].load(Acquire), refs);
    assert_eq!(native_texture_binding(alias, &mut retained, false), Some(slot));
    assert_eq!(c.refs[slot as usize].load(Acquire), refs);
    // compare the same recording-local lifetime under cold, mixed and warm loads
    for workload in 0..3 {
        for pair in 0..8 {
            let mut timings = [0.0f64; 2];
            for mode in [pair % 2, 1 - pair % 2] {
                let mut local = HashMap::new();
                let reuse = mode == 1;
                for _ in 0..32 {
                    assert_eq!(native_texture_binding(alias, &mut local, reuse), Some(slot));
                }
                let started = std::time::Instant::now();
                for i in 0..2048 {
                    if workload == 0 || (workload == 1 && i % 4 == 0) {
                        local.clear();
                    }
                    let result = if reuse {
                        native_texture_binding(alias, &mut local, true)
                    } else {
                        prc_baseline_native_texture_binding(alias, &mut local, false)
                    };
                    assert_eq!(std::hint::black_box(result), Some(slot));
                }
                timings[mode] = started.elapsed().as_nanos() as f64 / 2048.0;
                assert_eq!(local.len(), 1);
                drop(local);
                assert_eq!(c.refs[slot as usize].load(Acquire), refs);
            }
            println!("PRC_TEXTURE_LEASE workload={workload} pair={pair} baseline_ns={:.2} candidate_ns={:.2}", timings[0], timings[1]);
        }
    }
    let words = read_native_record(alias).unwrap();
    let mut changed = words;
    changed[3] |= BUFFER;
    crate::descriptor::put_record(alias, changed[..4].try_into().unwrap());
    assert!(native_texture_binding(alias, &mut retained, true).is_none());
    drop(retained);
    assert_eq!(c.refs[slot as usize].load(Acquire), refs - 1);
    println!("DR14_TEXTURE_RETAINED_EXACT bindings=128 leases=1");
}

pub(crate) struct NativeRawPrepared {
    handle: u64,
    words: [u32; 8],
    view: View,
    buffer: ID3D12Resource,
    offset: u64,
    len: u32,
}

fn read_native_record(handle: u64) -> Option<[u32; 8]> {
    let mut bytes = [0u8; 32];
    crate::host::read_into(handle as *const u8, &mut bytes).then(||
        std::array::from_fn(|i| u32::from_le_bytes(bytes[4*i..4*i+4].try_into().unwrap())))
}

/// Exact recording-local identity: a reused address with a different
/// record, resource object or extent must not reuse a descriptor.
#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub(crate) struct NativeRawKey {
    handle: u64,
    words: [u32; 8],
    buffer: usize,
    offset: u64,
    len: u32,
}

pub(crate) fn native_raw_key(prepared: &[NativeRawPrepared]) -> Option<Vec<NativeRawKey>> {
    if prepared.is_empty() || prepared.len() > 8 { return None; }
    prepared.iter().map(|p| {
        if read_native_record(p.handle) != Some(p.words)
            || crate::descriptor::view_of(p.words[1], p.words[2]).as_ref() != Some(&p.view)
        { return None; }
        Some(NativeRawKey { handle: p.handle, words: p.words,
            buffer: p.buffer.as_raw() as usize, offset: p.offset, len: p.len })
    }).collect()
}

/// Publish a complete table after native_raw_key verified its snapshots.
pub(crate) fn native_raw_publish(prepared: &[NativeRawPrepared]) -> Option<NativeRawLease> {
    native_raw_publish_selected(&prepared.iter().collect::<Vec<_>>())
}

pub(crate) fn native_raw_publish_selected(prepared: &[&NativeRawPrepared]) -> Option<NativeRawLease> {
    let count = u32::try_from(prepared.len()).ok()?;
    if count == 0 || count > 8 { return None; }
    let heap = canon().host;
    #[cfg(feature = "diagnostics")]
    let started = native_profile_start();
    let slot = heap.dynamic(count);
    #[cfg(feature = "diagnostics")]
    native_profile_end(started,"slot_allocation",count as usize,slot.is_some());
    let slot = slot?;
    #[cfg(feature = "diagnostics")]
    let started = native_profile_start();
    for (i,p) in prepared.iter().enumerate() {
        heap.raw_at(slot+i as u32, &p.buffer, p.offset, u64::from(p.len));
    }
    let lease = NativeRawLease { heap, slot, count,
        _buffers: prepared.iter().map(|p| p.buffer.clone()).collect() };
    #[cfg(feature = "diagnostics")]
    native_profile_end(started,"descriptor_publication",count as usize,true);
    Some(lease)
}

/// Validate the complete carried record, not just its tag or slot hint.
/// Only exact read-only placed buffer views are admitted initially.
fn native_record_range(words: [u32; 8], start: u64, len: u64) -> Option<(u64, u32)> {
    let len = u32::try_from(len).ok()?;
    if start == 0 || start >> 40 != 0 || start % 16 != 0 || len == 0 || len % 4 != 0
        || start.checked_add(u64::from(len)).is_none() || words[0] != VIEW_TAG
    { return None; }
    let (tail, high) = victory_shader::emit::record_range_words(words[1], words[2], start, len);
    (words[3] == BUFFER | high && words[4..] == tail).then_some((start, len))
}

/// Prepare one native view from the exact CPU snapshot of a table that
/// the baseline already copies at record time. Direct GPU-read tables
/// must never call this: their contents may change before execution.
fn native_cbv_record_range(words: [u32; 8], start: u64, len: u32) -> Option<(u64, u32)> {
    // The inline constant record names the whole extent in its header.
    // Its trailing words do not carry the range and are not interpreted.
    if words[0] != VIEW_TAG || words[3] != BUFFER
        || start == 0 || start >> 40 != 0 || start % 16 != 0
        || len == 0 || len % 4 != 0 || start.checked_add(u64::from(len)).is_none()
        || crate::descriptor::constant_record(start, len)? != [words[1], words[2]]
    { return None; }
    Some((start, len))
}

fn native_raw_range(words: [u32; 8], view: &View, kind: victory_shader::ResourceType) -> Option<(u64, u32)> {
    use victory_shader::ResourceType;
    match (view, kind) {
        (View::Constant(start, len), ResourceType::Cbv) => native_cbv_record_range(words, *start, *len),
        (View::Placed(false, resource, _), ResourceType::Srv) if resource[0] == 1 => {
            let (start, len) = crate::descriptor::host::buffer_range(view)?;
            native_record_range(words, start, len)
        }
        _ => None,
    }
}

/// A hit on the existing recording-local cache proves the exact previously
/// published extent and owns its buffer. Do not construct COM objects or
/// query GetDesc on that path. Never publish from this non-owning key alone.
pub(crate) fn native_raw_proof(handle: u64, kind: victory_shader::ResourceType) -> Option<NativeRawKey> {
    native_raw_proof_with(handle, kind, crate::um::mirror_identity_at)
}

fn native_raw_proof_with(handle: u64, kind: victory_shader::ResourceType,
    mirror: impl FnOnce(u64, u64) -> Option<(usize, u64)>) -> Option<NativeRawKey>
{
    if !victory_shader::emit::records_carry_ranges() { return None; }
    let words = read_native_record(handle)?;
    // Inline constants and append-only placed shapes cannot change identity
    // under identical record words. A hit can reuse the previously resolved
    // range without reconstructing the shape or acquiring the views lock.
    // Recycled table entries retain their original generation/view checks.
    let (start, len, view) = if let Some((start, len)) =
        crate::descriptor::native_immutable_raw_candidate(words, kind)
    {
        use victory_shader::ResourceType;
        let (start, len) = match kind {
            ResourceType::Cbv => native_cbv_record_range(words, start, len)?,
            ResourceType::Srv => native_record_range(words, start, u64::from(len))?,
            _ => return None,
        };
        (start, len, None)
    } else {
        let view = crate::descriptor::view_of(words[1], words[2])?;
        let (start, len) = native_raw_range(words, &view, kind)?;
        (start, len, Some(view))
    };
    let (buffer, offset) = mirror(start, u64::from(len))?;
    if offset % 16 != 0 || offset.checked_add(u64::from(len)).is_none()
        || read_native_record(handle)? != words
        || view.as_ref().is_some_and(|v|
            crate::descriptor::view_of(words[1], words[2]).as_ref() != Some(v))
    { return None; }
    Some(NativeRawKey { handle, words, buffer, offset, len })
}

/// Materialize only a missing entry from the exact proof that selected it.
/// The final record/view check is authoritative; the proof itself cannot
/// publish without resolving the live view and owning mirror resource.
pub(crate) fn native_raw_materialize(proof: &NativeRawKey, kind: victory_shader::ResourceType) -> Option<NativeRawPrepared> {
    native_raw_materialize_with(proof, kind, crate::um::mirror_at)
}

fn native_raw_materialize_with(proof: &NativeRawKey, kind: victory_shader::ResourceType,
    mirror: impl FnOnce(u64, u64) -> Option<(ID3D12Resource, u64)>) -> Option<NativeRawPrepared>
{
    let words = proof.words;
    let view = crate::descriptor::view_of(words[1], words[2])?;
    let (start, len) = native_raw_range(words, &view, kind)?;
    if len != proof.len { return None; }
    let (buffer, offset) = mirror(start, u64::from(len))?;
    if buffer.as_raw() as usize != proof.buffer || offset != proof.offset
        || offset % 16 != 0 || offset.checked_add(u64::from(len))? > unsafe { buffer.GetDesc().Width }
        || read_native_record(proof.handle)? != words
        || crate::descriptor::view_of(words[1], words[2]).as_ref() != Some(&view)
    { return None; }
    Some(NativeRawPrepared { handle: proof.handle, words, view, buffer, offset, len })
}

pub(crate) fn native_raw_snapshot(handle: u64, kind: victory_shader::ResourceType) -> Option<NativeRawPrepared> {
    if !victory_shader::emit::records_carry_ranges() { return None; }
    let words = read_native_record(handle)?;
    let view = crate::descriptor::view_of(words[1], words[2])?;
    let (start, len) = native_raw_range(words, &view, kind)?;
    let Some((buffer, offset)) = crate::um::mirror_at(start, u64::from(len)) else {
        #[cfg(feature = "diagnostics")]
        native_profile_end(native_profile_start(), "reject_uncovered_or_unmirrored_resource",1,false);
        return None;
    };
    if offset % 16 != 0 || offset.checked_add(u64::from(len))? > unsafe { buffer.GetDesc().Width }
        || read_native_record(handle)? != words
    { return None; }
    Some(NativeRawPrepared { handle, words, view, buffer, offset, len })
}

#[cfg(test)]
mod native_record_tests {
    use super::*;
    #[test]
    fn native_recording_key_requires_exact_identity() {
        let key = NativeRawKey { handle: 32, words: [1; 8], buffer: 64, offset: 16, len: 128 };
        let mut map = HashMap::new();
        map.insert(vec![key.clone()], 7);
        assert_eq!(map.get(&vec![key.clone()]), Some(&7));
        for n in 0..8 {
            let mut changed = key.clone();
            changed.words[n] ^= 1;
            assert_eq!(map.get(&vec![changed]), None);
        }
        for changed in [
            NativeRawKey { handle: 64, ..key.clone() },
            NativeRawKey { buffer: 128, ..key.clone() },
            NativeRawKey { offset: 32, ..key.clone() },
            NativeRawKey { len: 64, ..key.clone() },
        ] { assert_eq!(map.get(&vec![changed]), None); }
        assert_eq!(map.get(&vec![key.clone(), key]), None);
    }

    fn prc_baseline_native_raw_proof_with(handle: u64, kind: victory_shader::ResourceType,
        mirror: impl FnOnce(u64, u64) -> Option<(usize, u64)>) -> Option<NativeRawKey>
    {
        if !victory_shader::emit::records_carry_ranges() { return None; }
        let words = read_native_record(handle)?;
        let view = crate::descriptor::view_of(words[1], words[2])?;
        let (start, len) = native_raw_range(words, &view, kind)?;
        let (buffer, offset) = mirror(start, u64::from(len))?;
        if offset % 16 != 0 || offset.checked_add(u64::from(len)).is_none()
            || read_native_record(handle)? != words
            || crate::descriptor::view_of(words[1], words[2]).as_ref() != Some(&view)
        { return None; }
        Some(NativeRawKey { handle, words, buffer, offset, len })
    }
    
    // Real D3D12 allocation/publication and recording-local reuse.
    // The fixture starts at the prepared-record boundary: it is not a
    // guest dispatch, UM admission, or a physical GPU timing.
    #[test]
    #[ignore]
    fn native_recording_table_publication_paired() {
        let host = crate::host::host().expect("D3D12 host");
        let (buffer, _) = host.shared_buffer(64 << 10).expect("mapped buffer");
        let _ = canon();
        for count in [1usize, 4, 8] {
            let mut slots = vec![[0u64; 4]; count];
            let mut prepared = Vec::new();
            for (i, slot) in slots.iter_mut().enumerate() {
                let handle = slot.as_mut_ptr() as u64;
                let resource: [u32; 14] = std::array::from_fn(|k| match k {
                    0 => 1, 1 | 13 => 0, _ => 0x3a00 + k as u32,
                });
                let start = 0x32_2100_0000u64 + (i as u64)*128;
                let mut desc = [0u32; 16];
                (desc[1], desc[2], desc[6], desc[8]) = (1, 0x1688, 32, 1);
                (desc[10], desc[11]) = (start as u32, (start >> 32) as u32);
                crate::descriptor::create_placed_srv(std::ptr::null(), &resource, &desc, handle);
                let words = read_native_record(handle).expect("record");
                // WARP cannot open the title's unified mirror here. Model
                // its covered record explicitly, while keeping the real
                // descriptor shape, range encoding and descriptor lease.
                let (tail, high) = victory_shader::emit::record_range_words(words[1], words[2], start, 128);
                crate::descriptor::put_record_range(handle, tail);
                crate::descriptor::put_record(handle, [VIEW_TAG, words[1], words[2], BUFFER | high]);
                let words = read_native_record(handle).expect("covered test record");
                let view = crate::descriptor::view_of(words[1], words[2]).expect("view");
                assert_eq!(crate::descriptor::host::buffer_range(&view), Some((start, 128)));
                prepared.push(NativeRawPrepared {handle, words, view, buffer: buffer.clone(),
                    offset: i as u64*128, len: 128});
            }
            let make_key = |p: &NativeRawPrepared, direct: bool| {
                let mirror = |_, len| (len == u64::from(p.len))
                    .then_some((p.buffer.as_raw() as usize, p.offset));
                if direct {
                    native_raw_proof_with(p.handle, victory_shader::ResourceType::Srv, mirror)
                } else {
                    prc_baseline_native_raw_proof_with(p.handle, victory_shader::ResourceType::Srv, mirror)
                }.expect("exact proof")
            };
            for p in &prepared {
                assert!(make_key(p, false) == make_key(p, true));
            }
            let measure = |direct: bool| {
                let begin = std::time::Instant::now();
                for _ in 0..2048 {
                    for p in &prepared {
                        std::hint::black_box(make_key(std::hint::black_box(p), direct));
                    }
                }
                begin.elapsed().as_nanos() as f64 / (2048 * count) as f64
            };
            let _ = (measure(false), measure(true));
            for pair in 0..8 {
                let (baseline, candidate) = if pair % 2 == 0 {
                    (measure(false), measure(true))
                } else {
                    let candidate = measure(true);
                    (measure(false), candidate)
                };
                println!("PRC_IMMUTABLE_PROOF count={count} pair={pair} baseline_ns={baseline:.2} candidate_ns={candidate:.2}");
            }
            // The old missing-entry path snapshots then reconstructs a key.
            // Both arms use the same explicit synthetic mirror and real D3D12 buffer.
            let proofs = prepared.iter().map(|p| make_key(p, true)).collect::<Vec<_>>();
            let materialize = |p: &NativeRawPrepared, key: &NativeRawKey, direct: bool| {
                let kind = victory_shader::ResourceType::Srv;
                let mirror = |_, len| (len == u64::from(p.len)).then(|| (p.buffer.clone(), p.offset));
                if direct {
                    native_raw_materialize_with(key, kind, mirror)
                } else {
                    if !victory_shader::emit::records_carry_ranges() { return None; }
                    let words = read_native_record(p.handle)?;
                    let view = crate::descriptor::view_of(words[1], words[2])?;
                    let (start, len) = native_raw_range(words, &view, kind)?;
                    let (buffer, offset) = mirror(start, u64::from(len))?;
                    if offset % 16 != 0 || offset.checked_add(u64::from(len))? > unsafe { buffer.GetDesc().Width }
                        || read_native_record(p.handle)? != words { return None; }
                    let snapshot = NativeRawPrepared { handle: p.handle, words, view, buffer, offset, len };
                    (native_raw_key(std::slice::from_ref(&snapshot))?.first()? == key).then_some(snapshot)
                }
            };
            for (p, key) in prepared.iter().zip(&proofs) {
                for direct in [false, true] {
                    let actual = materialize(p, key, direct).expect("exact materialization");
                    assert!(native_raw_key(std::slice::from_ref(&actual)).unwrap().first().unwrap() == key);
                }
            }
            let measure_cold = |direct: bool| {
                let begin = std::time::Instant::now();
                for _ in 0..2048 {
                    for (p, key) in prepared.iter().zip(&proofs) {
                        std::hint::black_box(materialize(std::hint::black_box(p), key, direct).expect("materialize"));
                    }
                }
                begin.elapsed().as_nanos() as f64 / (2048 * count) as f64
            };
            let _ = (measure_cold(false), measure_cold(true));
            for pair in 0..8 {
                let (baseline, candidate) = if pair % 2 == 0 {
                    (measure_cold(false), measure_cold(true))
                } else {
                    let candidate = measure_cold(true);
                    (measure_cold(false), candidate)
                };
                println!("PRC_COLD_MATERIALIZE count={count} pair={pair} baseline_ns={baseline:.2} candidate_ns={candidate:.2}");
            }
            if count>=4 {
                let list=host.new_list().expect("incremental recording");
                let first=list.prepare_native_raw(&prepared[..3]).expect("first group");
                // Use the production proof/cache boundary with a real WARP
                // descriptor lease; the synthetic record has no title mirror.
                let proof = |p: &NativeRawPrepared| {
                    native_raw_proof_with(p.handle, victory_shader::ResourceType::Srv,
                        |_, len| (len == u64::from(p.len)).then_some((p.buffer.as_raw() as usize, p.offset)))
                        .expect("exact record proof")
                };
                // The exact placed shape is immutable, but the record can
                // still be rewritten while resolving its current mirror.
                let p = &prepared[0];
                assert!(crate::descriptor::native_immutable_raw_candidate(p.words,
                    victory_shader::ResourceType::Srv).is_some());
                assert!(native_raw_proof_with(p.handle, victory_shader::ResourceType::Cbv,
                    |_, _| panic!("wrong kind reached mirror")).is_none());
                let mut changed = p.words;
                changed[7] ^= 1;
                assert!(native_raw_proof_with(p.handle, victory_shader::ResourceType::Srv, |_, _| {
                    crate::descriptor::put_record_range(p.handle, changed[4..].try_into().unwrap());
                    Some((p.buffer.as_raw() as usize, p.offset))
                }).is_none());
                crate::descriptor::put_record_range(p.handle, p.words[4..].try_into().unwrap());
                let original = prepared[..3].iter().map(proof).collect::<Vec<_>>();
                assert_eq!(list.prepare_native_raw_keys(original, true, |_, _| panic!("warm group resolved again")).unwrap(), first);
                let keys = prepared[1..4].iter().map(proof).collect::<Vec<_>>();
                let second=list.prepare_native_raw_keys(keys, true, |missing, keys| {
                    assert_eq!(missing, &[2]);
                    let p = &prepared[3];
                    let key = &keys[2];
                    let kind = victory_shader::ResourceType::Srv;
                    // Reconstruct from the actual selected proof, not a
                    // second independently prepared descriptor.
                    let materialized = native_raw_materialize_with(key, kind,
                        |_, len| (len == u64::from(p.len)).then(|| (p.buffer.clone(), p.offset)))
                        .expect("exact cold materialization");
                    assert!(native_raw_materialize_with(key, kind,
                        |_, _| Some((p.buffer.clone(), p.offset + 16))).is_none());
                    let mut changed = p.words;
                    changed[7] ^= 1;
                    assert!(native_raw_materialize_with(key, kind, |_, _| {
                        crate::descriptor::put_record_range(p.handle, changed[4..].try_into().unwrap());
                        Some((p.buffer.clone(), p.offset))
                    }).is_none());
                    crate::descriptor::put_record_range(p.handle, p.words[4..].try_into().unwrap());
                    native_raw_publish(std::slice::from_ref(&materialized))
                }).expect("shifted group");
                assert_eq!(&second[..2],&first[1..3]);
                assert!(!first.contains(&second[2]));
                let third=list.prepare_native_raw(&prepared[..3]).expect("original group");
                assert_eq!(first,third);
                let mut changed=prepared[0].words;
                changed[7]^=1;
                // Corrupt the captured snapshot, not guest memory; stale
                // records cannot use the retained slot even on a group hit.
                let saved=prepared[0].words;
                prepared[0].words=changed;
                assert!(list.prepare_native_raw(&prepared[..3]).is_none());
                prepared[0].words=saved;
                println!("DR14_RAW_INCREMENTAL_EXACT count={count} reused=2 new=1");
            }
            for block in 0..8 {
                let order = if block % 2 == 0 { [false,true,true,false] } else { [true,false,false,true] };
                for (pos, reuse) in order.into_iter().enumerate() {
                    let list = host.new_list().expect("recording");
                    let mut uncached = Vec::with_capacity(128);
                    let mut indices = Vec::with_capacity(128);
                    let begin = std::time::Instant::now();
                    let mut cold_ns = 0;
                    for op in 0..128 {
                        let index = if reuse {
                            list.prepare_native_raw(std::hint::black_box(&prepared)).expect("cached table")
                        } else {
                            std::hint::black_box(native_raw_key(&prepared).expect("exact record"));
                            let lease = native_raw_publish(&prepared).expect("uncached table");
                            let index = lease.index();
                            uncached.push(lease);
                            (0..count as u32).map(|i|index+i).collect()
                        };
                        if op == 0 {
                            cold_ns = begin.elapsed().as_nanos();
                        }
                        indices.push(index);
                    }
                    let prepare_ns = begin.elapsed().as_nanos();
                    let unique = indices.into_iter().collect::<std::collections::HashSet<_>>().len();
                    assert_eq!(unique, if reuse {1} else {128});
                    let retire = std::time::Instant::now();
                    drop(uncached);
                    drop(list);
                    let retire_ns = retire.elapsed().as_nanos();
                    println!("DR12_ABI_PREPARED count={count} block={block} pos={pos} cache={} operations=128 allocations={} cold_ns={cold_ns} prepare_ns={prepare_ns} retire_ns={retire_ns}",
                        u32::from(reuse), unique);
                }
            }
        }
    }

    #[test]
    fn native_cbv_inline_record_requires_exact_bounded_header() {
        let start = 0x1234_5670;
        let len = 128;
        let [first, second] = crate::descriptor::constant_record(start, len).unwrap();
        let words = [VIEW_TAG, first, second, BUFFER, 9, 8, 7, 6];
        assert_eq!(native_cbv_record_range(words, start, len), Some((start, len)));
        for i in 0..4 {
            let mut changed = words;
            changed[i] ^= 1;
            assert_eq!(native_cbv_record_range(changed, start, len), None);
        }
        assert_eq!(native_cbv_record_range(words, start + 16, len), None);
        assert_eq!(native_cbv_record_range(words, start, len + 4), None);
        let mut trailing = words;
        trailing[7] ^= 1;
        assert_eq!(native_cbv_record_range(trailing, start, len), Some((start, len)));
    }

    #[test]
    fn native_snapshot_requires_exact_full_record() {
        let start = 0x1234_5670;
        let len = 128;
        let (tail, high) = victory_shader::emit::record_range_words(7, 11, start, len);
        let mut words = [VIEW_TAG, 7, 11, BUFFER | high, 0, 0, 0, 0];
        words[4..].copy_from_slice(&tail);
        assert_eq!(native_record_range(words, start, u64::from(len)), Some((start, len)));
        for i in 0..8 {
            let mut changed = words;
            changed[i] ^= 1;
            assert_eq!(native_record_range(changed, start, u64::from(len)), None, "word {i}");
        }
        assert_eq!(native_record_range(words, start + 16, u64::from(len)), None);
        assert_eq!(native_record_range(words, start, u64::from(len) + 4), None);
        assert_eq!(native_record_range(words, start, 0), None);
    }
}

pub(crate) fn entry_made(i: u32, view: Option<&View>) {
    if i < victory_shader::emit::RECORDS_ENTRIES - 1 {
        row(i as usize, view);
    }
}

pub(crate) fn shape_made(n: u32, view: &View) {
    row(
        victory_shader::emit::RECORDS_ENTRIES as usize + n as usize,
        Some(view),
    );
}

impl Canon {
    fn new() -> Canon {
        crate::descriptor::host::probe_view_limit();
        let made = (victory_shader::emit::records() != 0)
            .then(|| crate::descriptor::canon_heap(SLOTS))
            .flatten()
            .and_then(|heap| heap.host().map(|host| (heap, host)));
        let Some((heap, host)) = made else {
            crate::host::fail(format_args!(
                "records: the heap of views by record could not be made, and shaders read their views through it"
            ));
        };
        let host: &'static HostHeap = unsafe { &*std::ptr::from_ref(host) };
        let cells = |n: u32| (0..n).map(|_| AtomicU32::new(0)).collect::<Box<[_]>>();
        Canon {
            heap,
            host,
            start: heap.start,
            keys: (0..SLOTS).map(|_| AtomicU64::new(0)).collect(),
            refs: cells(SLOTS),
            named: cells(SLOTS),
            shards: (0..SHARDS).map(|_| Shard::default()).collect(),
            free: Mutex::new(Vec::new()),
            next: AtomicU32::new(1),
            cursor: AtomicU32::new(1),
        }
    }

    fn show(&self, chunk: usize, buffer: &ID3D12Resource, bytes: u64) {
        let first = victory_shader::emit::records();
        let chunk = chunk as u32;
        if first == 0 || chunk >= victory_shader::emit::RECORDS_CHUNKS {
            return;
        }
        self.host.raw_at(first + chunk, buffer, 0, bytes);
        self.host.raw_uav_at(
            first + victory_shader::emit::RECORDS_CHUNKS + chunk,
            buffer,
            0,
            bytes,
        );
    }

    pub(crate) fn heap(&self) -> &'static Heap {
        self.heap
    }

    pub(crate) fn handle(&self, slot: u32) -> u64 {
        self.start + u64::from(slot) * 32
    }

    pub(crate) fn holds(&self, slot: u32, key: u64) -> bool {
        slot != 0
            && self
                .keys
                .get(slot as usize)
                .is_some_and(|k| k.load(Acquire) == key)
    }

    pub(crate) fn touch(&self, slot: u32) {
        let now = step();
        if let Some(named) = self.named.get(slot as usize)
            && named.load(Relaxed) != now
        {
            named.store(now, Relaxed);
        }
    }

    fn take(&self) -> u32 {
        if let Some(slot) = self.free.lock().unwrap_or_else(|e| e.into_inner()).pop() {
            return slot;
        }
        let slot = self.next.fetch_add(1, AcqRel);
        if slot < SLOTS {
            return slot;
        }
        self.next.store(SLOTS, Release);
        0
    }

    pub(crate) fn slot(&self, key: u64, view: &View, now: bool) -> u32 {
        let frame = step();
        let shard = &self.shards[shard_of(key)];
        let slot = {
            let mut map = shard.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(&slot) = map.get(&key) {
                self.named[slot as usize].store(frame, Relaxed);
                return slot;
            }
            let mut slot = self.take();
            if slot == 0 {
                drop(map);
                let rest = REST.load(Relaxed);
                self.reclaim(SLOTS, rest, rest);
                map = shard.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(&slot) = map.get(&key) {
                    return slot;
                }
                slot = self.take();
                if slot == 0 {
                    if STATS[FULL].fetch_add(1, Relaxed) == 0 {
                        tracing::error!("records: every view slot is held; new views read nothing");
                    }
                    return 0;
                }
            }
            self.named[slot as usize].store(frame, Relaxed);
            self.keys[slot as usize].store(key, Release);
            let words = [VIEW_TAG, key as u32, (key >> 32) as u32, slot];
            unsafe { (self.handle(slot) as *mut [u32; 4]).write_volatile(words) };
            if !places().is_some_and(|p| p.insert(&self.keys, key, slot))
                && STATS[UNPLACED].fetch_add(1, Relaxed) == 0
            {
                tracing::error!(
                    key = format_args!("{key:#x}"),
                    slot,
                    "records: no place in the table of the views' slots; the view reads nothing"
                );
            }
            map.insert(key, slot);
            slot
        };
        STATS[MADE].fetch_add(1, Relaxed);
        let _ = view;
        if now {
            self.host.mirror(slot, self.handle(slot), true);
        }
        slot
    }

    fn hold(&self, slot: u32, key: u64) -> bool {
        let Some(refs) = self.refs.get(slot as usize) else {
            return false;
        };
        if refs.fetch_add(1, AcqRel) < BUSY && self.keys[slot as usize].load(Acquire) == key {
            return true;
        }
        refs.fetch_sub(1, AcqRel);
        false
    }

    fn release(&self, slot: u32) {
        if let Some(refs) = self.refs.get(slot as usize) {
            self.named[slot as usize].store(step(), Relaxed);
            refs.fetch_sub(1, AcqRel);
        }
    }

    fn reclaim(&self, most: u32, rest: u32, long: u32) {
        let end = self.next.load(Acquire).min(SLOTS);
        if end <= 1 || rest == u32::MAX {
            return;
        }
        let aged = |slot: u32| step().saturating_sub(self.named[slot as usize].load(Relaxed));
        for _ in 0..most.min(end - 1) {
            let mut slot = self.cursor.fetch_add(1, Relaxed);
            if slot >= end {
                self.cursor.store(2, Relaxed);
                slot = 1;
            }
            let key = self.keys[slot as usize].load(Acquire);
            if key == 0 || self.refs[slot as usize].load(Acquire) != 0 || aged(slot) < rest {
                continue;
            }
            if aged(slot) < long {
                if self.host.rests(slot) {
                    continue;
                }
                if let Some(view) = crate::descriptor::view_of(key as u32, (key >> 32) as u32) {
                    self.host.rest(slot);
                    STATS[RESTED].fetch_add(1, Relaxed);
                    if self.refs[slot as usize].load(Acquire) != 0 || aged(slot) < rest {
                        self.host.mirror(
                            slot,
                            self.handle(slot),
                            matches!(kind(&view), Kind::Buffer),
                        );
                    }
                    continue;
                }
            }
            {
                let mut map = self.shards[shard_of(key)]
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                if aged(slot) < rest
                    || self.refs[slot as usize]
                        .compare_exchange(0, BUSY, AcqRel, Acquire)
                        .is_err()
                {
                    continue;
                }
                map.remove(&key);
                if let Some(p) = places() {
                    p.remove(key, slot);
                }
                self.keys[slot as usize].store(0, Release);
                unsafe { (self.handle(slot) as *mut [u32; 4]).write_volatile([0; 4]) };
            }
            self.host.mirror(slot, self.handle(slot), false);
            self.refs[slot as usize].store(0, Release);
            self.free
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(slot);
            STATS[FREED].fetch_add(1, Relaxed);
        }
    }

    fn long(&self, rest: u32) -> u32 {
        let crowded = self.next.load(Relaxed) > SLOTS / 2
            && self.free.lock().unwrap_or_else(|e| e.into_inner()).len() < (SLOTS / 16) as usize;
        if crowded {
            rest.saturating_mul(LONG)
        } else {
            u32::MAX
        }
    }
}

fn typed(view: &View) -> bool {
    matches!(
        crate::descriptor::host::view_elements(view),
        Some((0, false, _))
    )
}

fn range(view: &View) -> Option<(u64, u64)> {
    match view {
        View::Constant(address, size) => Some((*address, u64::from(*size))),
        View::Shader(r, None) | View::Unordered(r, _, None) => {
            let (data, len) = crate::resource::buffer_bytes(*r as crate::object::This)?;
            Some((data as u64, len))
        }
        _ => crate::descriptor::host::buffer_range(view),
    }
}

fn covered(start: u64, len: u64) -> bool {
    const PAGE: u64 = 1 << 16;
    let len = len.max(1);
    if len <= 64 * PAGE {
        return crate::um::covers(start, len);
    }
    let last = start + len - 1;
    (0..=(last - start) / (16 * PAGE)).all(|step| crate::um::covers(start + step * 16 * PAGE, 1))
        && crate::um::covers(last, 1)
}

enum Kind {
    Buffer,
    Structure,
    Texture,
    Other,
}

fn kind(view: &View) -> Kind {
    const STRUCTURE: u32 =
        windows::Win32::Graphics::Direct3D12::D3D12_SRV_DIMENSION_RAYTRACING_ACCELERATION_STRUCTURE
            .0 as u32;
    let object = |r: &usize| crate::resource::buffer_bytes(*r as crate::object::This).is_some();
    match view {
        View::Constant(..) => Kind::Buffer,
        View::Placed(_, resource, _) if resource[0] == 1 => Kind::Buffer,
        View::Placed(..) => Kind::Texture,
        View::Shader(_, Some(desc)) if desc[1] == STRUCTURE => Kind::Structure,
        View::Shader(r, _) | View::Unordered(r, _, _) if object(r) => Kind::Buffer,
        View::Shader(..) | View::Unordered(..) => Kind::Texture,
        View::Sampler(_) | View::ConsoleSampler(_) => Kind::Other,
    }
}

pub(crate) fn describe(view: &View, i: u32, generation: u32) -> u32 {
    match kind(view) {
        Kind::Buffer => {
            let mut word = BUFFER;
            if let Some((start, bytes)) = range(view)
                && start != 0
                && bytes != 0
            {
                crate::um::lazy::want(start as usize, bytes as usize);
                if !covered(start, bytes) {
                    word |= UNCOVERED;
                }
            }
            if typed(view) {
                word |= canon().slot(key_of(i, generation), view, true);
            }
            word
        }
        Kind::Structure => BUFFER,
        Kind::Texture => canon().slot(key_of(i, generation), view, false),
        Kind::Other => 0,
    }
}

pub(crate) fn viewed(words: &[u32; 4]) -> bool {
    words[0] == VIEW_TAG && (words[3] & BUFFER == 0 || words[3] & SLOT != 0)
}

fn made(c: &Canon, key: u64, words: &[u32; 4]) -> u32 {
    let buffer = words[3] & BUFFER != 0;
    match crate::descriptor::view_of(words[1], words[2]) {
        Some(view)
            if match kind(&view) {
                Kind::Texture => !buffer,
                Kind::Buffer => buffer && typed(&view),
                Kind::Structure | Kind::Other => false,
            } =>
        {
            c.slot(key, &view, buffer)
        }
        _ => 0,
    }
}

pub(crate) fn resolve(c: &Canon, words: &[u32; 4]) -> u32 {
    let key = key_of(words[1], words[2]);
    let named = words[3] & SLOT;
    if c.holds(named, key) {
        return named;
    }
    let found = places().map_or(0, |p| p.find(&c.keys, key));
    if found != 0 {
        return found;
    }
    STATS[STALE].fetch_add(1, Relaxed);
    made(c, key, words)
}

pub(crate) fn slot_at(handle: u64) -> Option<u32> {
    let c = canon();
    let words = read(handle);
    if !viewed(&words) {
        return None;
    }
    Some(resolve(c, &words)).filter(|&slot| slot != 0)
}

pub(crate) fn place(handle: u64) -> Option<(u64, u64)> {
    range(&crate::descriptor::view(handle)?)
}

pub(crate) fn reached(handle: u64) -> bool {
    place(handle).is_none_or(|(start, len)| start == 0 || len == 0 || covered(start, len))
}

pub(crate) fn told(heap: &Heap, index: u32, handle: u64) {
    if let Some(cell) = heap.named.get(index as usize) {
        let (moved, stood) = told_at(canon(), cell, handle);
        if moved != 0 {
            STATS[MOVED].fetch_add(moved, Relaxed);
        }
        if stood != 0 {
            STATS[STOOD].fetch_add(stood, Relaxed);
        }
    }
}

fn told_at(c: &Canon, cell: &AtomicU32, handle: u64) -> (u64, u64) {
    let words = read(handle);
    let viewed = viewed(&words);
    if !viewed && cell.load(Relaxed) == 0 {
        return (0, 0);
    }
    let mut slot = 0;
    if viewed {
        let key = key_of(words[1], words[2]);
        slot = resolve(c, &words);
        if slot == cell.load(Relaxed) {
            return (0, 0);
        }
        let mut tries = 0;
        while slot != 0 && !c.hold(slot, key) {
            tries += 1;
            slot = if tries < 4 { made(c, key, &words) } else { 0 };
        }
    }
    let old = cell.swap(slot, AcqRel);
    if old != 0 {
        c.release(old);
    }
    if slot != 0 && c.host.quick_key(slot) != key_of(words[1], words[2]) {
        c.host.mirror(slot, c.handle(slot), words[3] & BUFFER != 0);
    }
    let stood = u64::from(
        slot != 0
            && old != 0
            && slot != old
            && words[3] & BUFFER == 0
            && c.host.stand_in(slot, old),
    );
    (1, stood)
}

pub(crate) fn forgotten(i: u32, generation: u32) {
    let c = canon();
    let key = key_of(i, generation);
    let slot = c.shards[shard_of(key)]
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&key)
        .copied();
    if let Some(slot) = slot {
        c.host.mirror(slot, c.handle(slot), false);
    }
}

/// Rebuilds (`remake == true`) or unmakes (`remake == false`) every live
/// canonical descriptor slot mirroring one of `entries` or a placed texture
/// starting at `start`.
pub(crate) fn refresh_texture(entries: &[(u32, u32)], start: u64, remake: bool) {
    let at = READY.load(Acquire);
    if at == 0 {
        return;
    }
    // SAFETY: `READY` stores `&'static Canon` with `Release` once initialized.
    let c = unsafe { &*(at as *const Canon) };
    for &(i, generation) in entries {
        let key = key_of(i, generation);
        let slot = c.shards[shard_of(key)]
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&key)
            .copied();
        if let Some(slot) = slot {
            c.host.refresh_slot(slot, key, remake);
        }
    }
    if start != 0 {
        c.host.refresh_placed_at(start, remake);
        // Also cover tabled `View::Placed` slots skipped by `HostHeap::placed`
        // (`tabled_lately`): inline placed keys encode `PLACED` and `start`.
        let limit = (c.next.load(Relaxed) as usize).min(c.keys.len());
        for slot in 1..limit {
            let key = c.keys[slot].load(Acquire);
            if crate::descriptor::is_placed_key_at(key, start) {
                c.host.refresh_slot(slot as u32, key, remake);
            }
        }
    }
}

pub(crate) fn round(required: bool) {
    let c = canon();
    let mut all = 0u64;
    let mut sweep = 0u32;
    crate::descriptor::title_view_heaps(|heap| {
        let (start, count) = (heap.start, heap.count());
        let mut runs = crate::port_descriptors::take(start).unwrap_or_default();
        if required && count != 0 {
            let first = heap.audited.load(Relaxed) % count;
            let len = AUDIT.min(count - first);
            heap.audited.store((first + len) % count, Relaxed);
            runs.push((first, len));
            sweep += count.div_ceil(AUDIT) + 1;
        }
        all += runs.iter().map(|&(_, n)| u64::from(n)).sum::<u64>();
        const A_JOB: usize = 64;
        let cells: &[AtomicU32] = &heap.named;
        crate::jobs::each_view(true, runs.len().div_ceil(A_JOB), &|n| {
            let (mut moved, mut stood) = (0u64, 0u64);
            for &(first, len) in runs.chunks(A_JOB).nth(n).unwrap_or_default() {
                for index in first..(first + len).min(count) {
                    if let Some(cell) = cells.get(index as usize) {
                        let (m, s) = told_at(c, cell, start + u64::from(index) * 32);
                        moved += m;
                        stood += s;
                    }
                }
            }
            if moved != 0 {
                STATS[MOVED].fetch_add(moved, Relaxed);
            }
            if stood != 0 {
                STATS[STOOD].fetch_add(stood, Relaxed);
            }
        });
    });
    STATS[TOLD].fetch_add(all, Relaxed);
    if required && sweep != 0 {
        let rest = 2 * sweep + 2;
        REST.store(rest, Relaxed);
        STEP.fetch_add(1, Relaxed);
        c.reclaim(AUDIT, rest, c.long(rest));
    }
}

struct Side {
    at: usize,
    next: AtomicUsize,
}

fn side() -> Option<&'static Side> {
    static SIDE_SPACE: OnceLock<Option<Side>> = OnceLock::new();
    SIDE_SPACE
        .get_or_init(|| {
            let at = crate::um::own(SIDE, false);
            match at {
                Some(at) => tracing::info!(at = format_args!("{at:#x}"), mb = SIDE >> 20, "records: memory of ours among the title's, for what it keeps outside the card's reach"),
                None => tracing::warn!("records: no memory of ours among the title's; what it keeps outside the card's reach reads nothing"),
            }
            at.map(|at| Side { at, next: AtomicUsize::new(0) })
        })
        .as_ref()
}

pub(crate) fn aside(bytes: usize) -> Option<usize> {
    let side = side()?;
    let bytes = bytes.next_multiple_of(32);
    if bytes > SIDE / 4 {
        return None;
    }
    loop {
        let at = side.next.load(Relaxed);
        let (from, to) = if at + bytes > SIDE {
            (0, bytes)
        } else {
            (at, at + bytes)
        };
        if side.next.compare_exchange(at, to, AcqRel, Relaxed).is_ok() {
            return Some(side.at + from);
        }
    }
}

pub(crate) fn copy_aside(list: &crate::host::HostList, from: u64, len: u64) -> Option<u64> {
    if len > MOST {
        if STATS[LEFT].fetch_add(1, Relaxed) < 16 {
            tracing::warn!(
                from = format_args!("{from:#x}"),
                len,
                "records: title memory outside the card's reach, too long to copy for a draw; it reads nothing"
            );
        }
        return None;
    }
    let len = len.max(4) as usize;
    let to = aside(len)?;
    STATS[COPIED].fetch_add(1, Relaxed);
    STATS[COPIED_BYTES].fetch_add(len as u64, Relaxed);
    list.defer_host(move || {
        let into = unsafe { std::slice::from_raw_parts_mut(to as *mut u8, len) };
        crate::host::read_there(from as *const u8, into);
    });
    Some(to as u64)
}

pub(crate) fn line(frames: f64) {
    let s: Vec<f64> = STATS
        .iter()
        .map(|s| s.swap(0, Relaxed) as f64 / frames)
        .collect();
    let c = canon();
    let (held, free) = (
        c.next.load(Relaxed).min(SLOTS),
        c.free.lock().unwrap_or_else(|e| e.into_inner()).len(),
    );
    tracing::info!(
        "records per frame: {:.0} title slots told, {:.0} changed what they name, {:.1} named a view slot given away; {:.1} view slots made, {:.1} put to rest, {:.1} freed ({held} taken so far, {free} free again), {:.1} stood in for by what their slot showed; {:.0} tables looked at by draws, {:.0} of their views brought up to date ({:.0} not made yet, {:.0} written by the shader, {:.0} after the list changed, {:.0} first in the list); outside the card's reach: {:.0} copied for a draw ({:.1} KB), {:.0} left; {:.2} buffer views by number made on a copy apart from title memory; {:.0} tables' bases given outside the tables looked at; {:.1} views by number not made for want of their memory",
        s[TOLD],
        s[MOVED],
        s[STALE],
        s[MADE],
        s[RESTED],
        s[FREED],
        s[STOOD],
        s[SCANNED],
        s[SLOW],
        s[FRESH],
        s[WRITTEN],
        s[AGAIN],
        s[FIRST],
        s[COPIED],
        s[COPIED_BYTES] / 1024.0,
        s[LEFT],
        s[APART],
        s[UNPLANNED],
        s[UNMADE]
    );
}
