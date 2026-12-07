use std::collections::{HashMap, hash_map::Entry};
use std::hash::{BuildHasher, Hash, Hasher, RandomState};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

pub(super) type Span = (u64, u64);

/// RT free optimizations are enabled unless explicitly disabled.
pub(super) fn enabled(value: Option<&std::ffi::OsStr>) -> bool {
    value.is_none_or(|value| value != "0")
}

/// Half-open ranges. Keep the one-range case allocation-free.
#[derive(Clone)]
pub(super) enum Spans {
    One(Span),
    Joined(Vec<Span>),
}

impl Spans {
    pub(super) fn joined(mut ranges: Vec<Span>) -> Self {
        ranges.sort_unstable();
        let mut kept = 0;
        for i in 0..ranges.len() {
            let (lo, hi) = ranges[i];
            if lo >= hi {
                continue;
            }
            if kept > 0 && lo <= ranges[kept - 1].1 {
                ranges[kept - 1].1 = ranges[kept - 1].1.max(hi);
            } else {
                ranges[kept] = (lo, hi);
                kept += 1;
            }
        }
        ranges.truncate(kept);
        match ranges.as_slice() {
            &[one] => Self::One(one),
            _ => Self::Joined(ranges),
        }
    }

    fn from_notices(notices: &[Span]) -> Self {
        let mut valid = notices.iter().copied().filter(|&(lo, hi)| lo < hi);
        let Some((mut lo, mut hi)) = valid.next() else {
            return Self::Joined(Vec::new());
        };
        for (next_lo, next_hi) in valid {
            if hi < next_lo || next_hi < lo {
                return Self::joined(notices.to_vec());
            }
            lo = lo.min(next_lo);
            hi = hi.max(next_hi);
        }
        Self::One((lo, hi))
    }

    pub(super) fn containing(&self, address: u64) -> Option<Span> {
        match self {
            &Self::One((lo, hi)) => (lo <= address && address < hi).then_some((lo, hi)),
            Self::Joined(spans) => spans
                .get(spans.partition_point(|&(_, hi)| hi <= address))
                .copied()
                .filter(|&(lo, _)| lo <= address),
        }
    }

    pub(super) fn as_slice(&self) -> &[Span] {
        match self {
            Self::One(span) => std::slice::from_ref(span),
            Self::Joined(spans) => spans,
        }
    }

    fn overlaps(&self, first: u64, last: u64) -> bool {
        let spans = self.as_slice();
        spans
            .get(spans.partition_point(|&(_, hi)| hi <= first))
            .is_some_and(|&(lo, _)| lo <= last)
    }
}

pub(super) fn invalidate<K, V, S>(
    map: &mut HashMap<K, V, S>,
    spans: &Spans,
    mut address: impl FnMut(&K) -> u64,
    mut removed: impl FnMut(u64, &V, Span),
) -> usize {
    let before = map.len();
    map.retain(|key, value| {
        let va = address(key);
        if let Some(span) = spans.containing(va) {
            removed(va, value, span);
            false
        } else {
            true
        }
    });
    before - map.len()
}

/// The ordered index sorts by address first, then any additional key fields.
pub(super) trait AddressKey: Copy + Ord + Hash {
    fn address(self) -> u64;
}

impl AddressKey for u64 {
    fn address(self) -> u64 {
        self
    }
}

impl AddressKey for (u64, u32, bool) {
    fn address(self) -> u64 {
        self.0
    }
}

impl AddressKey for (u64, u32, i32) {
    fn address(self) -> u64 {
        self.0
    }
}

/// Two adjacent bands have direct 16 MiB partitions. Other bands are
/// keyed by their full address so distant addresses cannot share a table.
const BLOCK_SHIFT: u32 = 24;
const SHARDS: usize = 16;
const DIRECT_SHARDS: usize = SHARDS * 2;
const BAND_SHIFT: u32 = BLOCK_SHIFT + SHARDS.trailing_zeros();

fn direct_mask(base: u64, spans: &Spans) -> u64 {
    let end = base.saturating_add(((DIRECT_SHARDS as u64) << BLOCK_SHIFT) - 1);
    let mut mask = 0;
    for &(lo, hi) in spans.as_slice() {
        if lo >= hi || hi <= base || lo > end {
            continue;
        }
        let first = (lo.max(base) - base) >> BLOCK_SHIFT;
        let last = ((hi - 1).min(end) - base) >> BLOCK_SHIFT;
        mask |= (u64::MAX >> (63 - (last - first))) << first;
    }
    mask
}

fn shards_in(mut mask: u64) -> impl Iterator<Item = usize> {
    std::iter::from_fn(move || {
        if mask == 0 {
            return None;
        }
        let bit = mask.trailing_zeros() as usize;
        mask &= mask - 1;
        Some(bit)
    })
}

struct Shard<K, V> {
    map: HashMap<K, V>,
    /// Conservative inclusive address bounds. Deletion need not shrink
    /// them; they are reset when the shard gets its next first entry.
    first: u64,
    last: u64,
}

impl<K: AddressKey, V> Shard<K, V> {
    fn new() -> Self {
        Self {
            map: HashMap::new(),
            first: 0,
            last: 0,
        }
    }

    fn insert(&mut self, key: K, value: V) -> Option<V> {
        let address = key.address();
        let previous = self.map.insert(key, value);
        if previous.is_none() {
            if self.map.len() == 1 {
                self.first = address;
                self.last = address;
            } else {
                self.first = self.first.min(address);
                self.last = self.last.max(address);
            }
        }
        previous
    }

    fn invalidate(&mut self, spans: &Spans, removed: &mut impl FnMut(u64, &V, Span)) -> usize {
        if self.map.is_empty() {
            return 0;
        }
        if let Some(span) = spans
            .containing(self.first)
            .filter(|&(_, hi)| self.last < hi)
        {
            let before = self.map.len();
            for (key, value) in self.map.drain() {
                removed(key.address(), &value, span);
            }
            return before;
        }
        if spans.overlaps(self.first, self.last) {
            invalidate(&mut self.map, spans, |key| key.address(), removed)
        } else {
            0
        }
    }
}

/// All values live in one table. The indexed layout partitions that table
/// by address instead of maintaining a second copy of its keys.
pub(super) struct AddressMap<K, V, S = RandomState>(Layout<K, V, S>);

enum Layout<K, V, S> {
    Flat(HashMap<K, V, S>),
    Learning(HashMap<K, V, S>),
    Partitioned(Box<Partitions<K, V>>),
}

// Choose a layout before enough entries accumulate to make moving them
// expensive. Addresses that start out dispersed stay in one hash table.
const LEARN_KEYS: usize = 12;
const MAX_FLATTEN_KEYS: usize = 1024;
const LAYOUT_SAMPLE: usize = 384;

fn concentrated<K: AddressKey, V, S>(map: &HashMap<K, V, S>) -> bool {
    // Stop as soon as the sample exceeds the permitted number of distinct
    // bands. The bounded set avoids allocation during layout selection.
    let mut bands = [0u64; LAYOUT_SAMPLE / 8];
    let mut len = 0;
    for key in map.keys() {
        let band = key.address() >> BAND_SHIFT;
        if let Err(at) = bands[..len].binary_search(&band) {
            if len == bands.len() {
                return false;
            }
            bands.copy_within(at..len, at + 1);
            bands[at] = band;
            len += 1;
        }
    }
    true
}

/// Seeded integer hash for address-partitioned tables. Aligned guest VAs
/// need entropy in both the bucket bits and the control-byte fingerprint.
/// Keep the ordinary flat and overflow tables on RandomState.
#[derive(Clone, Copy)]
pub(super) struct DirectHashBuilder(u64);

pub(super) struct DirectHash(u64);

impl DirectHashBuilder {
    pub(super) fn seeded() -> Self { Self(RandomState::new().hash_one(0u64)) }
}

impl BuildHasher for DirectHashBuilder {
    type Hasher = DirectHash;

    #[inline]
    fn build_hasher(&self) -> DirectHash {
        DirectHash(self.0)
    }
}

impl Hasher for DirectHash {
    #[inline]
    fn finish(&self) -> u64 {
        // SplitMix64 finalizer: diffuse high address bits into low bucket bits.
        let mut h = self.0;
        h = (h ^ (h >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        h = (h ^ (h >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        h ^ (h >> 31)
    }

    #[inline]
    fn write_u64(&mut self, value: u64) {
        self.0 = (self.0.rotate_left(21) ^ value).wrapping_mul(0x9e37_79b9_7f4a_7c15);
    }

    #[inline]
    fn write_u32(&mut self, value: u32) {
        self.write_u64(u64::from(value));
    }

    #[inline]
    fn write_i32(&mut self, value: i32) {
        self.write_u32(value as u32);
    }

    #[inline]
    fn write_u8(&mut self, value: u8) {
        self.write_u64(u64::from(value));
    }

    fn write(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            self.write_u8(byte);
        }
    }
}

// Only callers explicitly selecting a flat hasher change behavior.
// The default path preserves the original map on early flattening.
pub(super) trait FlatHash: BuildHasher + Default {
    fn from_flat<K: AddressKey,V>(map:HashMap<K,V>)->HashMap<K,V,Self> where Self:Sized;
}
impl FlatHash for RandomState {
    fn from_flat<K: AddressKey,V>(map:HashMap<K,V>)->HashMap<K,V,Self> {map}
}
impl Default for DirectHashBuilder {
    fn default()->Self {Self::seeded()}
}
impl FlatHash for DirectHashBuilder {
    fn from_flat<K:AddressKey,V>(map:HashMap<K,V>)->HashMap<K,V,Self> {
        let mut out=HashMap::with_capacity_and_hasher(map.len(),Self::seeded());
        out.extend(map);
        out
    }
}
impl DirectHashBuilder {
    pub(super) fn separate(self)->Self {Self(self.0 ^ 0x9e37_79b9_7f4a_7c15)}
}

type DirectMap<K, V> = HashMap<K, V, DirectHashBuilder>;

struct Partitions<K, V> {
    base: u64,
    // Direct shard bounds are implied by the slot; keep only the hot map here.
    direct: [DirectMap<K, V>; DIRECT_SHARDS],
    overflow: Overflow<K, V>,
}

enum Overflow<K, V> {
    Learning(Shard<K, V>),
    Flat(Shard<K, V>),
    Bands(HashMap<u64, Shard<K, V>>),
}

impl<K: AddressKey, V> Overflow<K, V> {
    fn new() -> Self {
        Self::Learning(Shard::new())
    }

    fn shard(&self, address: u64) -> Option<&Shard<K, V>> {
        match self {
            Self::Learning(shard) | Self::Flat(shard) => Some(shard),
            Self::Bands(bands) => bands.get(&(address >> BAND_SHIFT)),
        }
    }

    fn shard_mut(&mut self, address: u64) -> Option<&mut Shard<K, V>> {
        match self {
            Self::Learning(shard) | Self::Flat(shard) => Some(shard),
            Self::Bands(bands) => bands.get_mut(&(address >> BAND_SHIFT)),
        }
    }

    fn insert(&mut self, key: K, value: V) -> (Option<V>, bool) {
        let band = key.address() >> BAND_SHIFT;
        match self {
            Self::Flat(shard) => (shard.insert(key, value), false),
            Self::Bands(bands) => (
                bands
                    .entry(band)
                    .or_insert_with(Shard::new)
                    .insert(key, value),
                false,
            ),
            Self::Learning(shard) => {
                let dispersed = shard
                    .map
                    .keys()
                    .next()
                    .is_some_and(|first| first.address() >> BAND_SHIFT != band);
                let old = shard.insert(key, value);
                if dispersed {
                    *self = Self::Flat(std::mem::replace(shard, Shard::new()));
                } else if shard.map.len() >= LEARN_KEYS {
                    *self = Self::Bands(HashMap::from([(
                        band,
                        std::mem::replace(shard, Shard::new()),
                    )]));
                }
                (old, dispersed)
            }
        }
    }

    fn remove(&mut self, key: &K) -> Option<V> {
        match self {
            Self::Learning(shard) | Self::Flat(shard) => shard.map.remove(key),
            Self::Bands(bands) => {
                let Entry::Occupied(mut entry) = bands.entry(key.address() >> BAND_SHIFT) else {
                    return None;
                };
                let old = entry.get_mut().map.remove(key);
                if entry.get().map.is_empty() {
                    entry.remove();
                }
                old
            }
        }
    }

    fn take_if(&mut self,key:K,predicate:impl FnOnce(&V)->bool)->Option<V> {
        match self {
            Self::Learning(shard)|Self::Flat(shard)=>take_if(&mut shard.map,key,predicate),
            Self::Bands(bands)=>{
                let Entry::Occupied(mut entry)=bands.entry(key.address()>>BAND_SHIFT) else {return None;};
                let old=take_if(&mut entry.get_mut().map,key,predicate);
                if entry.get().map.is_empty() {entry.remove();}
                old
            }
        }
    }

    fn iter(&self) -> impl Iterator<Item = &Shard<K, V>> {
        let (flat, bands) = match self {
            Self::Learning(shard) | Self::Flat(shard) => (Some(shard), None),
            Self::Bands(bands) => (None, Some(bands)),
        };
        flat.into_iter()
            .chain(bands.into_iter().flat_map(HashMap::values))
    }
}

impl<K: AddressKey, V> Partitions<K, V> {
    fn new(home: u64) -> Self {
        let base = home << BAND_SHIFT;
        Self {
            base,
            direct: {
                let seed = RandomState::new().hash_one(base);
                std::array::from_fn(|_| HashMap::with_hasher(DirectHashBuilder(seed)))
            },
            overflow: Overflow::new(),
        }
    }

    #[inline]
    fn direct_at(&self, address: u64) -> Option<usize> {
        let slot = (address >> BLOCK_SHIFT).wrapping_sub(self.base >> BLOCK_SHIFT);
        (slot < DIRECT_SHARDS as u64).then_some(slot as usize)
    }

    fn insert(&mut self, key: K, value: V) -> (Option<V>, bool) {
        if let Some(slot) = self.direct_at(key.address()) {
            let map = &mut self.direct[slot];
            if slot >= SHARDS && map.capacity() == 0 {
                map.reserve(256);
            }
            (map.insert(key, value), false)
        } else {
            self.overflow.insert(key, value)
        }
    }

    fn flatten_early(&mut self) -> Option<HashMap<K, V>> {
        let count = self.len();
        if count > MAX_FLATTEN_KEYS {
            return None;
        }
        let Overflow::Flat(spill) = &mut self.overflow else {
            return None;
        };
        let mut map = std::mem::take(&mut spill.map);
        map.reserve(count - map.len());
        for shard in &mut self.direct {
            map.extend(shard.drain());
        }
        Some(map)
    }

    fn len(&self) -> usize {
        self.direct.iter().map(HashMap::len).sum::<usize>()
            + self.overflow.iter().map(|shard| shard.map.len()).sum::<usize>()
    }

    fn iter(&self) -> impl Iterator<Item = (&K, &V)> {
        self.direct.iter().flat_map(|map| map.iter()).chain(
            self.overflow.iter().flat_map(|shard| shard.map.iter()),
        )
    }

    fn keys_in(&self, (lo, hi): Span) -> Vec<K> {
        let inside = |key: &K| lo <= key.address() && key.address() < hi;
        if lo >> BLOCK_SHIFT == (hi - 1) >> BLOCK_SHIFT {
            if let Some(slot) = self.direct_at(lo) {
                return self.direct[slot].keys().copied().filter(inside).collect();
            }
            return self
                .overflow
                .shard(lo)
                .filter(|shard| lo <= shard.last && shard.first < hi)
                .into_iter()
                .flat_map(|shard| shard.map.keys().copied().filter(inside))
                .collect();
        }
        let mut keys = Vec::new();
        let spans = Spans::One((lo, hi));
        for slot in shards_in(direct_mask(self.base, &spans)) {
            keys.extend(self.direct[slot].keys().copied().filter(inside));
        }
        let first = lo >> BAND_SHIFT;
        let last = (hi - 1) >> BAND_SHIFT;
        match &self.overflow {
            Overflow::Learning(shard) | Overflow::Flat(shard) => {
                if lo <= shard.last && shard.first < hi {
                    keys.extend(shard.map.keys().copied().filter(inside));
                }
            }
            Overflow::Bands(bands) if last - first < bands.len() as u64 => {
                for band in first..=last {
                    if let Some(shard) = bands.get(&band) {
                        keys.extend(shard.map.keys().copied().filter(inside));
                    }
                }
            }
            Overflow::Bands(bands) => {
                for (&band, shard) in bands {
                    if first <= band && band <= last {
                        keys.extend(shard.map.keys().copied().filter(inside));
                    }
                }
            }
        }
        keys
    }

    fn invalidate(&mut self, spans: &Spans, mut removed: impl FnMut(u64, &V, Span)) -> usize {
        let mut count = 0;
        for slot in shards_in(direct_mask(self.base, spans)) {
            let map = &mut self.direct[slot];
            if map.is_empty() {
                continue;
            }
            let first = self.base.saturating_add((slot as u64) << BLOCK_SHIFT);
            let last = first | ((1 << BLOCK_SHIFT) - 1);
            if let Some(span) = spans.containing(first).filter(|&(_, hi)| last < hi) {
                count += map.len();
                for (key, value) in map.drain() {
                    removed(key.address(), &value, span);
                }
            } else {
                count += invalidate(map, spans, |key| key.address(), &mut removed);
            }
        }
        let bands_by_address = match &mut self.overflow {
            Overflow::Learning(shard) | Overflow::Flat(shard) => {
                return count + shard.invalidate(spans, &mut removed);
            }
            Overflow::Bands(bands) => bands,
        };
        if bands_by_address.is_empty() {
            return count;
        }
        // A sparse free probes its band directly. For a wide free the
        // populated directory is smaller than the address range itself.
        let bands = spans
            .as_slice()
            .iter()
            .filter(|&&(lo, hi)| lo < hi)
            .map(|&(lo, hi)| ((hi - 1) >> BAND_SHIFT) - (lo >> BAND_SHIFT) + 1)
            .sum::<u64>();
        if bands >= bands_by_address.len() as u64 {
            bands_by_address.retain(|_, shard| {
                count += shard.invalidate(spans, &mut removed);
                !shard.map.is_empty()
            });
        } else {
            let mut next = 0;
            for &(lo, hi) in spans.as_slice() {
                if lo >= hi {
                    continue;
                }
                let first = (lo >> BAND_SHIFT).max(next);
                let last = (hi - 1) >> BAND_SHIFT;
                for band in first..=last {
                    if let Entry::Occupied(mut entry) = bands_by_address.entry(band) {
                        count += entry.get_mut().invalidate(spans, &mut removed);
                        if entry.get().map.is_empty() {
                            entry.remove();
                        }
                    }
                }
                next = last + 1;
            }
        }
        count
    }
}

#[inline]
fn take_if<K:AddressKey,V,S:BuildHasher>(map:&mut HashMap<K,V,S>,key:K,predicate:impl FnOnce(&V)->bool)->Option<V> {
    let Entry::Occupied(entry)=map.entry(key) else {return None;};
    if predicate(entry.get()) {Some(entry.remove())} else {None}
}

impl<K: AddressKey, V> AddressMap<K,V> {
    pub(super) fn new(indexed:bool)->Self {
        Self::new_with_hasher(indexed,RandomState::new())
    }
}
impl<K: AddressKey, V, S:FlatHash> AddressMap<K,V,S> {
    pub(super) fn new_with_hasher(indexed:bool,hasher:S)->Self {
        let map=HashMap::with_hasher(hasher);
        Self(if indexed {Layout::Learning(map)} else {Layout::Flat(map)})
    }

    pub(super) fn get(&self,key:&K)->Option<&V> {self.get_inline(key)}

    #[inline(always)]
    pub(super) fn get_inline(&self, key: &K) -> Option<&V> {
        match &self.0 {
            Layout::Flat(map) | Layout::Learning(map) => map.get(key),
            Layout::Partitioned(parts) => {
                if let Some(slot) = parts.direct_at(key.address()) {
                    parts.direct[slot].get(key)
                } else {
                    parts.overflow.shard(key.address())?.map.get(key)
                }
            }
        }
    }

    pub(super) fn get_mut(&mut self, key: &K) -> Option<&mut V> {
        match &mut self.0 {
            Layout::Flat(map) | Layout::Learning(map) => map.get_mut(key),
            Layout::Partitioned(parts) => {
                if let Some(slot) = parts.direct_at(key.address()) {
                    parts.direct[slot].get_mut(key)
                } else {
                    parts.overflow.shard_mut(key.address())?.map.get_mut(key)
                }
            }
        }
    }

    pub(super) fn insert(&mut self,key:K,value:V)->Option<V> {self.insert_inline(key,value)}

    #[inline(always)]
    pub(super) fn insert_inline(&mut self, key: K, value: V) -> Option<V> {
        match &mut self.0 {
            Layout::Flat(map) => map.insert(key, value),
            Layout::Partitioned(parts) => {
                let slot = (key.address() >> BLOCK_SHIFT).wrapping_sub(parts.base >> BLOCK_SHIFT);
                if slot < DIRECT_SHARDS as u64 {
                    let slot = slot as usize;
                    let map = &mut parts.direct[slot];
                    if slot >= SHARDS && map.capacity() == 0 {
                        map.reserve(256);
                    }
                    return map.insert(key, value);
                }
                self.insert_overflow(key, value)
            }
            Layout::Learning(map) => {
                let old = map.insert(key, value);
                if map.len() == LAYOUT_SAMPLE {
                    self.choose_layout();
                }
                old
            }
        }
    }

    #[cold]
    #[inline(never)]
    fn choose_layout(&mut self) {
        let Layout::Learning(map) = &mut self.0 else {
            return;
        };
        if concentrated(map) {
            let home = map.keys().map(|key| key.address() >> BAND_SHIFT)
                .min().expect("nonempty layout sample");
            let mut parts = Box::new(Partitions::new(home));
            let mut entries: Vec<_> = map.drain().collect();
            entries.sort_unstable_by_key(|(key, _)| key.address());
            for (key, value) in entries {
                let _ = parts.insert(key, value);
            }
            self.0 = Layout::Partitioned(parts);
        } else {
            self.0 = Layout::Flat(std::mem::take(map));
        }
    }

    #[inline(never)]
    fn insert_overflow(&mut self, key: K, value: V) -> Option<V> {
        let Layout::Partitioned(parts) = &mut self.0 else {
            unreachable!("overflow requires partitioned layout");
        };
        let (old, dispersed) = parts.overflow.insert(key, value);
        if dispersed && let Some(map) = parts.flatten_early() {
            self.0 = Layout::Flat(S::from_flat(map));
        }
        old
    }

    pub(super) fn remove(&mut self,key:&K)->Option<V> {self.remove_inline(key)}

    #[inline(always)]
    pub(super) fn remove_inline(&mut self, key: &K) -> Option<V> {
        match &mut self.0 {
            Layout::Flat(map) | Layout::Learning(map) => map.remove(key),
            Layout::Partitioned(parts) => {
                if let Some(slot) = parts.direct_at(key.address()) {
                    parts.direct[slot].remove(key)
                } else {
                    parts.overflow.remove(key)
                }
            }
        }
    }

    // Inspect the exact generation and remove it with a single hash probe.
    #[inline]
    pub(super) fn take_if(&mut self,key:K,predicate:impl FnOnce(&V)->bool)->Option<V> {
        match &mut self.0 {
            Layout::Flat(map)|Layout::Learning(map)=>take_if(map,key,predicate),
            Layout::Partitioned(parts)=>{
                if let Some(slot)=parts.direct_at(key.address()) {
                    take_if(&mut parts.direct[slot],key,predicate)
                } else {
                    parts.overflow.take_if(key,predicate)
                }
            }
        }
    }

    #[allow(dead_code)] // Also used by the portable benchmark.
    pub(super) fn len(&self) -> usize {
        match &self.0 {
            Layout::Flat(map) | Layout::Learning(map) => map.len(),
            Layout::Partitioned(parts) => parts.len(),
        }
    }

    pub(super) fn iter(&self) -> impl Iterator<Item = (&K, &V)> {
        let (flat, parts) = match &self.0 {
            Layout::Flat(map) | Layout::Learning(map) => (Some(map), None),
            Layout::Partitioned(parts) => (None, Some(parts)),
        };
        flat.into_iter().flatten().chain(
            parts.into_iter().flat_map(|parts| parts.iter()),
        )
    }

    pub(super) fn values(&self) -> impl Iterator<Item = &V> {
        self.iter().map(|(_, value)| value)
    }

    pub(super) fn visit<'a>(&'a self, mut entry: impl FnMut(&'a K, &'a V)) {
        match &self.0 {
            Layout::Flat(map) | Layout::Learning(map) => {
                for (key, value) in map {
                    entry(key, value);
                }
            }
            Layout::Partitioned(parts) => {
                // Keep direct and overflow traversal separate. No iterator
                // dispatch for each shard and no scan of empty retained capacity.
                for map in &parts.direct {
                    if !map.is_empty() {
                        for (key, value) in map {
                            entry(key, value);
                        }
                    }
                }
                for shard in parts.overflow.iter() {
                    if !shard.map.is_empty() {
                        for (key, value) in &shard.map {
                            entry(key, value);
                        }
                    }
                }
            }
        }
    }

    pub(super) fn keys_in(&self, (lo, hi): Span) -> Vec<K> {
        if lo >= hi {
            return Vec::new();
        }
        let inside = |key: &K| lo <= key.address() && key.address() < hi;
        match &self.0 {
            Layout::Flat(map) | Layout::Learning(map) => {
                map.keys().copied().filter(inside).collect()
            }
            Layout::Partitioned(parts) => parts.keys_in((lo, hi)),
        }
    }

    pub(super) fn invalidate(
        &mut self,
        spans: &Spans,
        mut removed: impl FnMut(u64, &V, Span),
    ) -> usize {
        match &mut self.0 {
            Layout::Flat(map) | Layout::Learning(map) => {
                invalidate(map, spans, |key| key.address(), removed)
            }
            Layout::Partitioned(parts) => parts.invalidate(spans, &mut removed),
        }
    }
}

#[cfg(test)]
impl<K: AddressKey, V, S:FlatHash> std::ops::Index<&K> for AddressMap<K,V,S> {
    type Output = V;

    fn index(&self, key: &K) -> &V {
        self.get(key).expect("no entry found for key")
    }
}

pub(super) fn first_notice(address: u64, notices: &[Span]) -> Option<Span> {
    notices
        .iter()
        .copied()
        .find(|&(lo, hi)| lo <= address && address < hi)
}

/// The high bit announces a batch; the remaining bits count active or
/// entering RT operations. Both share one modification order.
const PENDING: usize = 1 << (usize::BITS - 1);

pub(super) struct Gate {
    state: AtomicUsize,
    ranges: Mutex<Vec<Span>>,
}

impl Gate {
    pub(super) const fn new() -> Self {
        Self {
            state: AtomicUsize::new(0),
            ranges: Mutex::new(Vec::new()),
        }
    }

    pub(super) fn gather(&self, span: Span) -> bool {
        if self.state.load(Ordering::Relaxed) & !PENDING != 0 {
            return false;
        }
        let mut ranges = self.ranges.lock().unwrap_or_else(|e| e.into_inner());
        let can_append = if ranges.is_empty() {
            self.state
                .compare_exchange(0, PENDING, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
        } else {
            // The first notice already announced this batch. The mutex
            // orders appending with the flush even if an entrant is waiting.
            self.state.load(Ordering::Relaxed) == PENDING
        };
        if !can_append {
            return false;
        }
        // A waiter may now register, but the queue mutex keeps it from
        // flushing until this notice is visible.
        ranges.push(span);
        true
    }

    pub(super) fn flush(&self, apply: impl FnOnce(Spans, &[Span])) {
        if self.state.load(Ordering::Acquire) & PENDING != 0 {
            self.flush_pending(apply);
        }
    }

    fn flush_pending(&self, apply: impl FnOnce(Spans, &[Span])) {
        let mut ranges = self.ranges.lock().unwrap_or_else(|e| e.into_inner());
        if ranges.is_empty() {
            return;
        }
        // Publish completion while still holding the queue mutex, including
        // during unwinding. Waiters may enter only after this publication.
        struct Clear<'a>(&'a AtomicUsize);
        impl Drop for Clear<'_> {
            fn drop(&mut self) {
                self.0.fetch_and(!PENDING, Ordering::Release);
            }
        }
        let _clear = Clear(&self.state);
        let mut original = std::mem::take(&mut *ranges);
        apply(Spans::from_notices(&original), &original);
        original.clear();
        *ranges = original;
    }

    pub(super) fn enter(&self, apply: impl FnOnce(Spans, &[Span])) -> Activity<'_> {
        let state = self.state.fetch_add(1, Ordering::AcqRel);
        let active = Activity(self);
        if state & PENDING != 0 {
            self.flush_pending(apply);
        }
        active
    }
}

#[must_use]
pub(super) struct Activity<'a>(&'a Gate);

impl Drop for Activity<'_> {
    fn drop(&mut self) {
        self.0.state.fetch_sub(1, Ordering::Release);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn conditional_removal_matches_original_exact_layouts() {
        for indexed in [false,true] {
            let mut a=AddressMap::new(indexed);
            let mut b=AddressMap::new(indexed);
            for i in 0..1024u64 {
                let key=(i*64,3,false);
                a.insert(key,i);b.insert(key,i);
            }
            for i in 0..512u64 {
                let key=((64+i%4)*(1u64<<BLOCK_SHIFT)+i*64,9,true);
                a.insert(key,i);b.insert(key,i);
            }
            for i in 0..2048u64 {
                for key in [(i*64,3,false),((64+i%4)*(1u64<<BLOCK_SHIFT)+i*64,9,true)] {
                    let old=if a.get(&key).is_some_and(|v|*v%3==0) {a.remove(&key)} else {None};
                    assert_eq!(b.take_if(key,|v|*v%3==0),old);
                }
            }
            let mut x:Vec<_>=a.iter().map(|(k,v)|(*k,*v)).collect();
            let mut y:Vec<_>=b.iter().map(|(k,v)|(*k,*v)).collect();
            x.sort_unstable();y.sort_unstable();
            assert_eq!(x,y);
        }
    }

    #[test]
    fn hot_index_paths_match_flat_after_churn_and_eviction() {
        let mut indexed = AddressMap::new(true);
        let mut flat = AddressMap::new(false);
        let block = 1u64 << BLOCK_SHIFT;
        for i in 0..4096u64 {
            let key = (i / 256 * block + (i % 256) * 64, 0, false);
            assert_eq!(indexed.insert(key, i), flat.insert(key, i));
        }
        for i in 0..4096u64 {
            let key = (i / 256 * block + (i % 256) * 64, 0, false);
            assert_eq!(indexed.get(&key), flat.get(&key));
            assert_eq!(indexed.insert(key, i + 1), flat.insert(key, i + 1));
        }
        for i in 0..512u64 {
            let key = ((32 + i % 4) * block + i * 64, 1, true);
            assert_eq!(indexed.insert(key, i), flat.insert(key, i));
        }
        for span in [(0, block), (2 * block, 8 * block), (32 * block, 33 * block)] {
            let mut a = Vec::new();
            let mut b = Vec::new();
            assert_eq!(indexed.invalidate(&Spans::One(span), |k,v,_| a.push((k,*v))),
                flat.invalidate(&Spans::One(span), |k,v,_| b.push((k,*v))));
            a.sort_unstable();
            b.sort_unstable();
            assert_eq!(a,b);
        }
        let mut a = Vec::new();
        let mut b = Vec::new();
        indexed.visit(|k,v| a.push((*k,*v)));
        flat.visit(|k,v| b.push((*k,*v)));
        a.sort_unstable();
        b.sort_unstable();
        assert_eq!(a,b);
    }

    #[test]
    fn free_optimizations_are_on_unless_explicitly_disabled() {
        use std::ffi::OsStr;
        assert!(enabled(None));
        assert!(enabled(Some(OsStr::new("1"))));
        assert!(!enabled(Some(OsStr::new("0"))));
    }

    #[test]
    fn joined_eviction_matches_single_spans_on_randomized_registries() {
        let mut rng = 384_u64;
        for _ in 0..200 {
            let mut next = || {
                rng ^= rng << 13;
                rng ^= rng >> 7;
                rng ^= rng << 17;
                rng
            };
            let mut ranges: Vec<_> = (0..32)
                .map(|_| {
                    let lo = next() % 256;
                    (lo, lo + next() % 12)
                })
                .collect();
            ranges.extend([
                (0, 0),
                (12, 16),
                (16, 20),
                (17, 18),
                (u64::MAX - 2, u64::MAX),
            ]);
            let mut old: HashMap<_, _> = (0..280)
                .chain(u64::MAX - 3..=u64::MAX)
                .map(|k| (k, k % 5))
                .collect();
            let mut batched = old.clone();
            let mut removed_old = 0;
            for &span in &ranges {
                removed_old += invalidate(&mut old, &Spans::One(span), |&k| k, |_, _, _| {});
            }
            let removed = invalidate(&mut batched, &Spans::joined(ranges), |&k| k, |_, _, _| {});
            assert_eq!(removed, removed_old);
            assert_eq!(batched, old);
        }
    }

    #[test]
    fn an_intervening_operation_flushes_and_prevents_gathering() {
        let pending = Gate::new();
        assert!(pending.gather((1, 3)));
        let outer = pending.enter(|spans, _| assert_eq!(spans.containing(2), Some((1, 3))));
        let inner = pending.enter(|_, _| panic!("another operation is active"));
        assert!(!pending.gather((3, 5)));
        drop(inner);
        assert!(!pending.gather((3, 5)));
        drop(outer);
        assert!(pending.gather((3, 5)));
        pending.flush(|spans, _| {
            assert_eq!(spans.containing(2), None);
            assert_eq!(spans.containing(3), Some((3, 5)));
        });
    }

    #[test]
    fn pending_flush_keeps_the_first_original_notice_for_diagnostics() {
        let gate = Gate::new();
        for notice in [(5, 15), (10, 20), (1, 5)] {
            assert!(gate.gather(notice));
        }
        gate.flush(|spans, original| {
            assert_eq!(spans.containing(10), Some((1, 20)));
            assert_eq!(first_notice(10, original), Some((5, 15)));
            assert_eq!(first_notice(15, original), Some((10, 20)));
            assert_eq!(first_notice(20, original), None);
        });
    }

    #[test]
    fn concurrent_entrants_wait_for_exactly_one_pending_flush() {
        use std::{
            sync::Barrier,
            thread,
            time::{Duration, Instant},
        };

        let gate = Gate::new();
        let flushing = Barrier::new(2);
        let flushed = AtomicUsize::new(0);
        assert!(gate.gather((1, 3)));
        thread::scope(|scope| {
            scope.spawn(|| {
                let _active = gate.enter(|_, _| {
                    flushing.wait();
                    let start = Instant::now();
                    while gate.state.load(Ordering::Acquire) != (PENDING | 2) {
                        assert!(start.elapsed() < Duration::from_secs(5));
                        thread::yield_now();
                    }
                    flushed.store(1, Ordering::Relaxed);
                });
            });
            flushing.wait();
            let _active = gate.enter(|_, _| panic!("the first entrant applies the queue"));
            assert_eq!(flushed.load(Ordering::Relaxed), 1);
        });
        assert!(gate.gather((3, 4)));
    }

    #[test]
    fn indexed_and_scanned_maps_match_after_mixed_mutations() {
        let mut scanned = AddressMap::new(false);
        let mut indexed = AddressMap::new(true);
        let mut rng = 384_u64;
        for step in 0..4000 {
            rng ^= rng << 13;
            rng ^= rng >> 7;
            rng ^= rng << 17;
            let lo = if (rng & 8) == 0 {
                rng % 128
            } else {
                u64::MAX - rng % 128
            };
            let key = (lo, (rng % 3) as u32, i32::MIN + (rng % 7) as i32);
            match rng % 16 {
                0..=1 => assert_eq!(indexed.remove(&key), scanned.remove(&key)),
                2..=3 => {
                    let hi = lo.saturating_add(rng % 5);
                    let spans = Spans::joined(vec![(lo, hi), (2, 4), (7, 7)]);
                    let mut a = Vec::new();
                    let mut b = Vec::new();
                    let count =
                        scanned.invalidate(&spans, |va, value, span| a.push((va, *value, span)));
                    assert_eq!(
                        indexed.invalidate(&spans, |va, value, span| b.push((va, *value, span))),
                        count
                    );
                    a.sort_unstable();
                    b.sort_unstable();
                    assert_eq!(a, b);
                }
                4 => {
                    let hi = lo.saturating_add(16);
                    let mut expected = scanned.keys_in((lo, hi));
                    let mut actual = indexed.keys_in((lo, hi));
                    expected.sort_unstable();
                    actual.sort_unstable();
                    assert_eq!(actual, expected);
                }
                _ => assert_eq!(indexed.insert(key, step), scanned.insert(key, step)),
            }
            assert_eq!(indexed.len(), scanned.len());
            assert!(
                scanned
                    .iter()
                    .all(|(key, value)| indexed.get(key) == Some(value))
            );
        }
    }

    #[test]
    fn indexed_ranges_cover_all_keys_at_the_lower_boundary() {
        let mut index = AddressMap::new(true);
        for key in [(3, 0, i32::MIN), (3, 0, -1), (3, 1, 0), (4, 0, i32::MIN)] {
            index.insert(key, key);
        }
        assert_eq!(index.invalidate(&Spans::One((3, 4)), |_, _, _| {}), 3);
        assert!(index.get(&(4, 0, i32::MIN)).is_some());
        let mut flips = AddressMap::new(true);
        flips.insert((3, 0, false), 0);
        flips.insert((3, 0, true), 1);
        let mut keys = flips.keys_in((3, 4));
        keys.sort_unstable();
        assert_eq!(keys, [(3, 0, false), (3, 0, true)]);
    }

    #[test]
    fn dense_eviction_leaves_the_index_ready_for_later_sparse_frees() {
        let ranges = [
            vec![(0, 900)],
            vec![(500, 1400)],
            vec![(250, 850)],
            vec![(20, 40), (150, 500)],
        ];
        for ranges in ranges {
            let mut scanned = AddressMap::new(false);
            let mut indexed = AddressMap::new(true);
            for key in 0..1024 {
                scanned.insert(key, key);
                indexed.insert(key, key);
            }
            for spans in [
                Spans::joined(ranges),
                Spans::One((2, 4)),
                Spans::One((995, 1000)),
            ] {
                let mut a = Vec::new();
                let mut b = Vec::new();
                assert_eq!(
                    scanned.invalidate(&spans, |va, _, _| a.push(va)),
                    indexed.invalidate(&spans, |va, _, _| b.push(va)),
                );
                a.sort_unstable();
                b.sort_unstable();
                assert_eq!(a, b);
                assert_eq!(indexed.len(), scanned.len());
                assert!(
                    scanned
                        .iter()
                        .all(|(key, value)| indexed.get(key) == Some(value))
                );
                let mut expected = scanned.keys_in((0, 1024));
                let mut actual = indexed.keys_in((0, 1024));
                expected.sort_unstable();
                actual.sort_unstable();
                assert_eq!(actual, expected);
            }
        }
    }

    #[test]
    fn block_edges_and_multiple_dense_ranges_keep_exact_composite_keys() {
        const BLOCK: u64 = 1 << BLOCK_SHIFT;
        let mut scanned = AddressMap::new(false);
        let mut indexed = AddressMap::new(true);
        for block in 0..10 {
            for offset in (0..256).chain([BLOCK - 1]) {
                for tail in [i32::MIN, 0] {
                    let key = (block * BLOCK + offset, 0, tail);
                    indexed.insert(key, block);
                    scanned.insert(key, block);
                }
            }
        }
        let ranges = [
            (BLOCK - 1, BLOCK + 1),
            (2 * BLOCK + 30, 5 * BLOCK + 20),
            (7 * BLOCK, 8 * BLOCK),
        ];
        let removed = indexed.invalidate(&Spans::joined(ranges.to_vec()), |_, _, _| {});
        assert_eq!(
            removed,
            scanned.invalidate(&Spans::joined(ranges.to_vec()), |_, _, _| {})
        );
        assert_eq!(indexed.len(), scanned.len());
        assert!(
            scanned
                .iter()
                .all(|(key, value)| indexed.get(key) == Some(value))
        );
        let mut kept = scanned.keys_in((0, 10 * BLOCK));
        let mut actual = indexed.keys_in((0, 10 * BLOCK));
        kept.sort_unstable();
        actual.sort_unstable();
        assert_eq!(actual, kept);
        let mut edge = indexed.keys_in((BLOCK, BLOCK + 2));
        edge.sort_unstable();
        assert_eq!(edge, [(BLOCK + 1, 0, i32::MIN), (BLOCK + 1, 0, 0)]);
    }

    #[test]
    fn wrapped_shards_do_not_collect_unrelated_addresses() {
        const BLOCK: u64 = 1 << BLOCK_SHIFT;
        const CYCLE: u64 = BLOCK * SHARDS as u64;
        let mut map = AddressMap::<_,_,RandomState>(Layout::Partitioned(Box::new(Partitions::new(0))));
        for key in [
            0,
            CYCLE - 1,
            CYCLE,
            CYCLE + 48,
            2 * CYCLE,
            u64::MAX - 1,
            u64::MAX,
        ] {
            map.insert(key, key);
        }
        let spans = Spans::joined(vec![(CYCLE - 1, CYCLE + 1), (u64::MAX - 1, u64::MAX)]);
        let mut removed = Vec::new();
        assert_eq!(map.invalidate(&spans, |va, _, _| removed.push(va)), 3);
        removed.sort_unstable();
        assert_eq!(removed, [CYCLE - 1, CYCLE, u64::MAX - 1]);
        assert_eq!(
            map.invalidate(&Spans::One((1, 2 * CYCLE + 1)), |_, _, _| {}),
            2
        );
        assert_eq!(map.len(), 2);
        assert_eq!(map.get(&0), Some(&0));
        assert_eq!(map.get(&u64::MAX), Some(&u64::MAX));
    }

    #[test]
    fn seeded_direct_hash_preserves_composite_keys_and_aligned_addresses() {
        let home = (1u64 << 40) >> BAND_SHIFT;
        let mut map = AddressMap::<_,_,RandomState>(Layout::Partitioned(Box::new(Partitions::new(home))));
        let mut reference = HashMap::new();
        let base = home << BAND_SHIFT;
        for i in 0..1536u64 {
            for tail in [i32::MIN, -1, 0, i32::MAX] {
                let key = (base + (i << 16), (i % 7) as u32, tail);
                assert_eq!(map.insert(key, i), reference.insert(key, i));
                assert_eq!(map.get(&key), reference.get(&key));
            }
        }
        let spans = Spans::joined(vec![
            (base + (16 << 16), base + (64 << 16)),
            (base + (512 << 16), base + (1024 << 16)),
        ]);
        let mut expected = Vec::new();
        let mut actual = Vec::new();
        assert_eq!(
            map.invalidate(&spans, |va, value, span| actual.push((va, *value, span))),
            invalidate(&mut reference, &spans, |key| key.address(), |va, value, span| {
                expected.push((va, *value, span));
            })
        );
        expected.sort_unstable();
        actual.sort_unstable();
        assert_eq!(actual, expected);
        for (key, value) in &reference {
            assert_eq!(map.get(key), Some(value));
        }
        let mut visited = HashMap::new();
        map.visit(|key, value| { assert!(visited.insert(*key, *value).is_none()); });
        assert_eq!(visited, reference);
    }

    #[test]
    fn direct_window_at_top_of_address_space_does_not_wrap() {
        let home = u64::MAX >> BAND_SHIFT;
        let mut map = AddressMap::<_,_,RandomState>(Layout::Partitioned(Box::new(Partitions::new(home))));
        for key in [0, u64::MAX - 1, u64::MAX] {
            map.insert(key, key);
        }
        assert_eq!(
            map.invalidate(&Spans::One((u64::MAX - 1, u64::MAX)), |_, _, _| {}),
            1
        );
        assert_eq!(map.get(&0), Some(&0));
        assert_eq!(map.get(&u64::MAX), Some(&u64::MAX));
    }

    #[test]
    fn distant_bands_with_matching_low_bits_still_count_as_dispersed() {
        let mut map = AddressMap::new(true);
        for n in 0..LAYOUT_SAMPLE as u64 {
            let key = n << (BAND_SHIFT + 9);
            map.insert(key, key);
        }
        assert!(matches!(map.0, Layout::Flat(_)));
    }

    #[test]
    fn disjoint_notices_in_one_overflow_band_remove_each_key_once() {
        const BAND: u64 = 2 << BAND_SHIFT;
        let mut map = AddressMap::<_,_,RandomState>(Layout::Partitioned(Box::new(Partitions::new(0))));
        for key in [0, BAND + 1, BAND + 4, BAND + 7, 2 * BAND] {
            map.insert(key, key);
        }
        let spans = Spans::joined(vec![
            (BAND, BAND + 2),
            (BAND + 6, BAND + 8),
            (2 * BAND, 2 * BAND + 1),
        ]);
        let mut evicted = Vec::new();
        assert_eq!(map.invalidate(&spans, |va, _, _| evicted.push(va)), 3);
        evicted.sort_unstable();
        assert_eq!(evicted, [BAND + 1, BAND + 7, 2 * BAND]);
        assert_eq!(map.len(), 2);
        *map.get_mut(&(BAND + 4)).unwrap() = 12;
        assert_eq!(map.remove(&(BAND + 4)), Some(12));
        assert_eq!(map.insert(2 * BAND, 11), None);
        assert_eq!(map.get(&(2 * BAND)), Some(&11));
    }

    #[test]
    fn layout_learning_preserves_values_and_rejects_dispersed_addresses() {
        let mut clustered = AddressMap::new(true);
        let mut scattered = AddressMap::new(true);
        for n in 0..LAYOUT_SAMPLE as u64 {
            assert_eq!(clustered.insert(n * 256, n), None);
            assert_eq!(scattered.insert(n << BAND_SHIFT, n), None);
        }
        assert!(matches!(clustered.0, Layout::Partitioned(_)));
        assert!(matches!(scattered.0, Layout::Flat(_)));
        for n in 0..LAYOUT_SAMPLE as u64 {
            assert_eq!(clustered.get(&(n * 256)), Some(&n));
            assert_eq!(scattered.get(&(n << BAND_SHIFT)), Some(&n));
        }
    }

    #[test]
    fn dispersed_overflow_stays_flat_after_home_promotion() {
        let mut map = AddressMap::new(true);
        for key in 0..(MAX_FLATTEN_KEYS as u64 + 1) {
            map.insert(key, key);
        }
        for band in 2..16 {
            let key = band << BAND_SHIFT;
            map.insert(key, key);
        }
        let Layout::Partitioned(parts) = &map.0 else {
            panic!("expected direct home partitions");
        };
        assert!(matches!(parts.overflow, Overflow::Flat(_)));
        assert_eq!(
            map.invalidate(
                &Spans::One((3 << BAND_SHIFT, 9 << BAND_SHIFT)),
                |_, _, _| {}
            ),
            6
        );
        assert_eq!(map.get(&(2 << BAND_SHIFT)), Some(&(2 << BAND_SHIFT)));
        assert_eq!(map.get(&(9 << BAND_SHIFT)), Some(&(9 << BAND_SHIFT)));
    }

    #[test]
    fn a_small_table_flattens_when_growth_becomes_dispersed() {
        let mut map = AddressMap::new(true);
        for key in 0..LAYOUT_SAMPLE as u64 {
            map.insert(key, key);
        }
        for key in [2 << BAND_SHIFT, 3 << BAND_SHIFT] {
            map.insert(key, key);
        }
        assert!(matches!(map.0, Layout::Flat(_)));
        let mut seen = Vec::new();
        map.visit(|&key, &value| {
            assert_eq!(key, value);
            seen.push(key);
        });
        seen.sort_unstable();
        assert!(
            seen.into_iter()
                .eq((0..LAYOUT_SAMPLE as u64).chain([2 << BAND_SHIFT, 3 << BAND_SHIFT]))
        );
    }
}
