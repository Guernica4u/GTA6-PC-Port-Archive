//! Bounded ownership of decoded meshlet upload buffers. Recorded lists and
//! retained build inputs own independent resource references; eviction only
//! drops the cache's reference, using the existing fence retirement path.
use super::freed::{AddressMap, DirectHashBuilder, Spans};
use std::sync::atomic::{AtomicU64, Ordering};
use std::collections::{HashMap, VecDeque};
use std::num::NonZeroU64;

pub(super) const BUDGET: u64 = 512 << 20;
const IDLE_MS: u64 = 30_000;
const SWEEP_MS: u64 = 5_000;
const REUSED: u64 = 1 << 63;
type Key = (u64, u32, bool);

struct Entry<T> {
    value: T,
    // Low bit distinguishes a shared block identity from a dedicated charge.
    allocation: u64,
    used: AtomicU64,
    serial: u64,
}

// Sequential admissions usually append to the current shared upload block.
// Keep that group's accounting inline; only a block change needs hashing.
struct Groups {
    last_id: u64,
    last_charge: u64,
    last_count: usize,
    rest: HashMap<u64,(u64,usize),DirectHashBuilder>,
}
impl Groups {
    fn new()->Self { Self {last_id:0,last_charge:0,last_count:0,rest:HashMap::with_hasher(DirectHashBuilder::seeded())} }

    // Under pressure, try adding a reference to an already charged block.
    // A miss must leave accounting completely untouched.
    #[inline]
    fn add_existing(&mut self,id:u64,charge:u64)->bool {
        if self.last_id==id {
            debug_assert_eq!(self.last_charge,charge);
            self.last_count+=1;
            return true;
        }
        if let Some((old,count))=self.rest.get_mut(&id) {
            debug_assert_eq!(*old,charge);
            *count+=1;
            return true;
        }
        false
    }

    #[inline(always)]
    fn add(&mut self,id:u64,charge:u64)->u64 {
        // IDs are nonzero. A sequential upload changes only this counter.
        if self.last_id==id {
            debug_assert_eq!(self.last_charge,charge);
            self.last_count+=1;
            return 0;
        }
        self.switch_group(id,charge)
    }

    #[cold]
    #[inline(never)]
    fn switch_group(&mut self,id:u64,charge:u64)->u64 {
        // Revisited blocks already have a stable accounting slot. Do not
        // remove/reinsert both groups just to change which one is inline.
        if let Some((old,count))=self.rest.get_mut(&id) {
            debug_assert_eq!(*old,charge);
            *count+=1;
            return 0;
        }
        if self.last_id!=0 {
            self.rest.insert(self.last_id,(self.last_charge,self.last_count));
        }
        self.last_id=id;
        self.last_charge=charge;
        self.last_count=1;
        charge
    }

    #[inline]
    fn release(&mut self,id:u64)->u64 {
        if self.last_id==id {
            self.last_count-=1;
            if self.last_count==0 {self.last_id=0;return self.last_charge;}
            return 0;
        }
        use std::collections::hash_map::Entry;
        let Entry::Occupied(mut e)=self.rest.entry(id) else {panic!("owned block")};
        let (old,count)=e.get_mut();
        *count-=1;
        if *count==0 {let charge=*old;e.remove();charge}else{0}
    }

    #[cfg(test)]
    fn is_empty(&self)->bool {self.last_id==0&&self.rest.is_empty()}
}

// Bounded probation for one-pass streaming once the cache is full.
// This stores only keys, never decoded data or GPU references.
const PROBATION_SLOTS:usize=4096;
struct Probation {
    slots:Box<[Option<(Key,u64)>]>,
}
impl Probation {
    fn new()->Self {Self {slots:vec![None;PROBATION_SLOTS].into_boxed_slice()}}
    fn seen(&mut self,key:Key,serial:u64,window:u64)->bool {
        let shape=(u64::from(key.1)<<1)|u64::from(key.2);
        let mut h=(key.0>>2)^shape.wrapping_mul(0x9e37_79b9_7f4a_7c15);
        h=(h^(h>>30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        let at=((h^(h>>27)) as usize)&(PROBATION_SLOTS-1);
        let slot=&mut self.slots[at];
        if slot.is_some_and(|(k,stamp)|k==key&&serial.saturating_sub(stamp)<=window) {
            *slot=None; true
        } else {
            *slot=Some((key,serial)); false
        }
    }
}

// Most removals are a single replacement or pressure bypass. Preserve
// drop-outside-lock semantics without allocating a temporary Vec for one.
pub(super) enum Removed<T> {
    Empty,
    One(T),
    Many(Vec<T>),
}
impl<T> Removed<T> {
    #[inline]
    fn new()->Self {Self::Empty}
    fn push(&mut self,value:T) {
        match self {
            Self::Empty => *self=Self::One(value),
            Self::One(_) => {
                let Self::One(first)=std::mem::replace(self,Self::Empty) else {unreachable!()};
                *self=Self::Many(vec![first,value]);
            }
            Self::Many(values) => values.push(value),
        }
    }
    #[cfg(test)]
    fn is_empty(&self)->bool {matches!(self,Self::Empty)}
    #[cfg(test)]
    fn as_slice(&self)->&[T] {
        match self {
            Self::Empty=>&[],
            Self::One(value)=>std::slice::from_ref(value),
            Self::Many(values)=>values,
        }
    }
}
#[cfg(test)]
impl<T:std::fmt::Debug> std::fmt::Debug for Removed<T> {
    fn fmt(&self,f:&mut std::fmt::Formatter<'_>)->std::fmt::Result {
        f.debug_list().entries(self.as_slice()).finish()
    }
}
#[cfg(test)]
impl<T:PartialEq> PartialEq<Vec<T>> for Removed<T> {
    fn eq(&self,other:&Vec<T>)->bool {self.as_slice()==other.as_slice()}
}

pub(super) struct Stats {
    pub entries: usize,
    pub bytes: u64,
    pub peak: u64,
    pub hits: u64,
    pub misses: u64,
    pub evicted: u64,
    pub expired: u64,
    pub freed: u64,
    pub oversized: u64,
    pub bypassed: u64,
}

pub(super) struct MeshletCache<T> {
    // One pointer per map slot, as in the original Arc<DecodedIb> table.
    map: AddressMap<Key, Entry<T>, DirectHashBuilder>,
    budget: u64,
    track_at: u64,
    tracking: bool,
    small_started: bool,
    epoch_shift: u32,
    epoch_policy: bool,
    // Created only after actual pressure. Stale keys are generation checked.
    eviction: Option<VecDeque<(Key,u64)>>,
    probation: Option<Probation>,
    entries: usize,
    // committed block identity -> (charge, number of cache entries)
    groups: Groups,
    bytes: u64,
    peak: u64,
    hits: AtomicU64,
    misses: u64,
    evicted: u64,
    expired: u64,
    freed: u64,
    oversized: u64,
    bypassed: u64,
    last_sweep: u64,
}

impl<T> MeshletCache<T> {
    pub(super) fn new(indexed: bool, budget: u64) -> Self {
        let groups=Groups::new();
        let map=AddressMap::new_with_hasher(indexed,groups.rest.hasher().separate());
        Self {
            map, budget, track_at: 0, tracking: true, small_started: false, epoch_shift: (budget >> 20).max(1).ilog2().saturating_sub(3).min(6), epoch_policy: false, eviction: None, probation: None, entries: 0, groups, bytes: 0, peak: 0,
            hits: AtomicU64::new(0), misses: 0,
            evicted: 0, expired: 0, freed: 0, oversized: 0, bypassed: 0, last_sweep: 0,
        }
    }

    pub(super) fn new_packed(indexed: bool, budget: u64) -> Self {
        let mut cache = Self::new(indexed, budget);
        cache.track_at = budget / 2;
        cache.tracking = cache.track_at == 0;
        cache.epoch_policy = true;
        cache
    }

    #[cfg(test)]
    pub(super) fn get(&self, key: &Key, now: u64) -> Option<&T> {
        self.get_lazy(key, || now)
    }

    // Most cache hits do not need a clock or atomics. Start recording
    // recency only as ownership approaches the budget, before eviction.
    #[inline]
    pub(super) fn get_lazy(&self, key: &Key, clock: impl FnOnce() -> u64) -> Option<&T> {
        let entry = self.map.get_inline(key)?;
        if self.bytes >= self.track_at {
            let now = clock();
            if now > entry.used.load(Ordering::Relaxed) {
                entry.used.fetch_max(now, Ordering::Relaxed);
            }
            self.hits.fetch_add(1, Ordering::Relaxed);
        }
        Some(&entry.value)
    }

    // Admission epochs are sufficient for pressure ordering. No wall
    // clock on misses or hits, and at most one recency write per epoch.
    #[inline(always)]
    pub(super) fn get_packed(&self,key:&Key)->Option<&T> {
        let entry=self.map.get_inline(key)?;
        if self.tracking { self.touch(entry); }
        Some(&entry.value)
    }

    // Read under the existing cache lock on a miss only. This is a hint,
    // never a reservation; actual block charge is checked on admission.
    #[inline(always)]
    pub(super) fn upload_admission(&self) -> (bool, bool) {
        // Packing can start before recency accounting becomes necessary.
        // On the production 512 MiB cache, preserve dedicated cold uploads
        // through 32 MiB, then amortize medium committed allocations earlier.
        (self.small_started, self.bytes >= self.track_at/8)
    }

    #[inline(always)]
    pub(super) fn note_small_upload(&mut self, small: bool) {
        self.small_started |= small;
    }

    #[cold]
    #[inline(never)]
    fn touch(&self,entry:&Entry<T>) {
        let epoch=((self.misses>>self.epoch_shift)+1)|REUSED;
        if epoch>entry.used.load(Ordering::Relaxed) {
            entry.used.fetch_max(epoch,Ordering::Relaxed);
            self.hits.fetch_add(1,Ordering::Relaxed);
        }
    }

    #[inline]
    pub(super) fn insert_packed(&mut self,key:Key,value:T,group:Option<u64>,charge:u64)->Removed<T> {
        // All admitted bytes are bounded by budget. One remaining-capacity
        // comparison covers both the per-charge and total-charge checks.
        if charge!=0 && charge<=self.budget-self.bytes && self.eviction.is_none() {
            // An empty cache cannot replace an existing entry or own a
            // shared charge. Publish its first dedicated entry directly.
            if self.entries==0 && group.is_none() {
                debug_assert_eq!(self.bytes,0);
                self.misses+=1;
                let allocation=charge.checked_mul(2).expect("budget charge");
                let old=self.map.insert_inline(key,Entry {
                    value,allocation,used:AtomicU64::new(0),serial:self.misses,
                });
                debug_assert!(old.is_none());
                self.entries=1;
                self.bytes=charge;
                self.tracking=charge>=self.track_at;
                self.peak=self.peak.max(charge);
                return Removed::Empty;
            }
            self.misses+=1;
            // Dedicated allocations need no group lookup or Option conversion.
            let (allocation,added)=match group {
                None=>(charge.checked_mul(2).expect("budget charge"),charge),
                Some(id)=>{
                    let id=NonZeroU64::new(id).expect("nonzero committed block identity");
                    (Self::allocation(Some(id),charge),self.groups.add(id.get(),charge))
                }
            };
            self.bytes+=added;
            let entry=Entry {value,allocation,used:AtomicU64::new(0),serial:self.misses};
            if let Some(old)=self.map.insert_inline(key,entry) {
                Self::release_charge(&mut self.groups,&mut self.bytes,&old);
                self.tracking=self.bytes>=self.track_at;
                self.peak=self.peak.max(self.bytes);
                return Removed::One(old.value);
            }
            self.entries+=1;
            if added!=0 {
                self.tracking=self.bytes>=self.track_at;
                self.peak=self.peak.max(self.bytes);
            }
            return Removed::Empty;
        }
        let group=group.map(|g|NonZeroU64::new(g).expect("nonzero committed block identity"));
        self.insert_inner(key,value,group,charge,0)
    }

    #[inline]
    fn allocation(group:Option<NonZeroU64>,charge:u64)->u64 {
        if let Some(group)=group {group.get().checked_mul(2).expect("block identity")|1}
        else {charge.checked_mul(2).expect("budget charge")}
    }

    fn release_charge(groups: &mut Groups, bytes: &mut u64, entry: &Entry<T>) {
        let allocation=entry.allocation;
        *bytes-=if allocation&1!=0 {groups.release(allocation>>1)} else {allocation>>1};
    }

    fn remove(&mut self, key: &Key, dropped: &mut Removed<T>) -> bool {
        let Some(entry) = self.map.remove_inline(key) else { return false };
        self.entries -= 1;
        Self::release_charge(&mut self.groups, &mut self.bytes, &entry);
        dropped.push(entry.value);
        true
    }

    // Evict the least recently used entries in a batch rather than sorting
    // on every miss once the budget fills. Never invalidate a list's lease.
    #[cfg(test)]
    pub(super) fn insert(&mut self, key: Key, value: T, charge: u64, now: u64) -> Removed<T> {
        self.insert_inner(key, value, None, charge, now)
    }

    pub(super) fn insert_shared(&mut self, key: Key, value: T, group: u64, charge: u64, now: u64) -> Removed<T> {
        self.insert_inner(key, value, Some(NonZeroU64::new(group).expect("nonzero committed GPU address")), charge, now)
    }

    #[inline]
    fn add_charge(&mut self,group:Option<NonZeroU64>,charge:u64)->u64 {
        if let Some(group)=group {self.groups.add(group.get(),charge)} else {charge}
    }

    #[cold]
    fn rebuild_eviction(&mut self) {
        let mut keys = Vec::with_capacity(self.entries);
        self.map.visit(|key, entry| keys.push((entry.serial, *key)));
        keys.sort_unstable();
        self.eviction = Some(keys.into_iter().map(|(serial,key)|(key,serial)).collect());
    }

    #[cold]
    fn evict_packed(&mut self, target: u64, dropped: &mut Removed<T>) {
        if self.eviction.is_none() { self.rebuild_eviction(); }
        let mut queue = self.eviction.take().expect("pressure queue");
        let epoch = (self.misses >> self.epoch_shift) + 1;
        let window = ((self.entries.max(64) as u64) >> self.epoch_shift).max(1);
        // Keep recently reused keys on the first pass, preferring cold
        // admissions. If all remaining bytes are hot, a second pass is
        // required to preserve the hard ownership budget.
        for protect in [true,false] {
            let count = queue.len();
            for _ in 0..count {
                if self.bytes <= target { break; }
                let Some((key,serial))=queue.pop_front() else { break; };
                let mut keep=false;
                let removed=self.map.take_if(key,|entry| {
                    if entry.serial!=serial {return false;}
                    if protect {
                        let used=entry.used.load(Ordering::Relaxed);
                        keep=used & REUSED != 0 && epoch.saturating_sub(used & !REUSED)<=window;
                    }
                    !keep
                });
                if keep {queue.push_back((key,serial));}
                if let Some(entry)=removed {
                    self.entries-=1;
                    Self::release_charge(&mut self.groups,&mut self.bytes,&entry);
                    dropped.push(entry.value);
                    self.evicted+=1;
                }
            }
        }
        debug_assert!(self.bytes<=target);
        self.eviction=Some(queue);
    }

    #[cold]
    #[inline(never)]
    fn insert_inner(&mut self, key: Key, value: T, group: Option<NonZeroU64>, charge: u64, now: u64) -> Removed<T> {
        self.misses += 1;
        let mut dropped = Removed::new();
        if charge == 0 || charge > self.budget {
            self.remove(&key, &mut dropped);
            self.oversized += 1;
            self.tracking=self.bytes>=self.track_at;
            dropped.push(value);
            return dropped;
        }
        // Common admission: one map insertion, not a remove+insert.
        // The returned old entry handles a concurrent miss/replacement.
        // Plenty of room: the group entry operation both discovers whether
        // the block is shared and admits it; no duplicate hash lookup.
        let added = if self.bytes <= self.budget - charge {
            self.add_charge(group, charge)
        } else if group.is_some_and(|g| self.groups.add_existing(g.get(),charge)) {
            0
        } else {
            // One-pass misses must not repeatedly displace useful cached
            // data. At full capacity admit new keys only after a second
            // observation; replacements and already owned groups retain
            // their existing behavior. The caller/list still owns bytes.
            if self.epoch_policy && self.map.get_inline(&key).is_none() {
                let serial=self.misses;
                let window=self.entries.max(PROBATION_SLOTS) as u64;
                let probation=self.probation.get_or_insert_with(Probation::new);
                if !probation.seen(key,serial,window) {
                    self.bypassed+=1;
                    dropped.push(value);
                    return dropped;
                }
            }
            self.remove(&key, &mut dropped);
            let room = self.budget - charge;
            if self.bytes > room {
                let target = room.min(self.budget - self.budget / 4);
                if self.epoch_policy {
                    self.evict_packed(target,&mut dropped);
                } else {
                    let epoch = (self.misses >> self.epoch_shift) + 1;
                    let window = ((self.map.len().max(64) as u64) >> self.epoch_shift).max(1);
                    let mut candidates: Vec<_> = self.map.iter().map(|(key, entry)| {
                        let mut used = entry.used.load(Ordering::Relaxed);
                        // Reused entries are protected against a one-pass scan.
                        // Expire the protection, not the entry, after enough
                        // intervening admissions to preserve changing hot sets.
                        if self.epoch_policy && epoch.saturating_sub(used & !REUSED) > window {
                            used &= !REUSED;
                        }
                        (used, *key)
                    }).collect();
                    // Partition into oldest quarters rather than sorting the
                    // entire registry. Sort only the next eviction chunk to
                    // preserve exact age/tie ordering and avoid over-eviction.
                    let chunk = (candidates.len() / 4).max(1);
                    let mut rest = candidates.as_mut_slice();
                    while self.bytes > target && !rest.is_empty() {
                        let n = chunk.min(rest.len());
                        if n < rest.len() { rest.select_nth_unstable(n); }
                        let (oldest, tail) = rest.split_at_mut(n);
                        oldest.sort_unstable();
                        for &mut (_, key) in oldest {
                            if self.bytes <= target { break; }
                            if self.remove(&key, &mut dropped) { self.evicted += 1; }
                        }
                        rest = tail;
                    }
                }
            }
            self.add_charge(group, charge)
        };
        debug_assert!(self.bytes <= self.budget - added);
        self.bytes += added;
        let serial = self.misses;
        let allocation=Self::allocation(group,charge);
        if let Some(old) = self.map.insert_inline(key, Entry { value, allocation, used: AtomicU64::new(now), serial }) {
            Self::release_charge(&mut self.groups, &mut self.bytes, &old);
            dropped.push(old.value);
        } else { self.entries += 1; }
        if let Some(queue)=self.eviction.as_mut() {
            queue.push_back((key,serial));
            // Do not let title frees or duplicate admissions accumulate an
            // unbounded queue of stale generations between pressure events.
            if queue.len()>self.entries.saturating_mul(2).saturating_add(1024) {
                self.rebuild_eviction();
            }
        }
        self.tracking=self.bytes>=self.track_at;
        self.peak = self.peak.max(self.bytes);
        dropped
    }

    pub(super) fn invalidate(&mut self, spans: &Spans) {
        let groups = &mut self.groups;
        let bytes = &mut self.bytes;
        let removed = self.map.invalidate(spans, |_, entry, _| Self::release_charge(groups, bytes, entry));
        self.entries -= removed;
        self.tracking=self.bytes>=self.track_at;
        self.freed += removed as u64;
        if self.entries==0 { self.eviction=None; self.probation=None; }
        else if self.eviction.as_ref().is_some_and(|q|q.len()>self.entries.saturating_mul(2).saturating_add(1024)) {
            self.rebuild_eviction();
        }
    }

    pub(super) fn trim_idle(&mut self, now: u64) -> Removed<T> {
        if now.saturating_sub(self.last_sweep) < SWEEP_MS { return Removed::new(); }
        self.last_sweep = now;
        let keys: Vec<_> = self.map.iter().filter_map(|(key, entry)| {
            (now.saturating_sub(entry.used.load(Ordering::Relaxed)) >= IDLE_MS).then_some(*key)
        }).collect();
        let mut dropped = Removed::new();
        for key in keys {
            if self.remove(&key, &mut dropped) { self.expired += 1; }
        }
        self.tracking=self.bytes>=self.track_at;
        dropped
    }

    pub(super) fn stats(&self) -> Stats {
        Stats {
            entries: self.entries, bytes: self.bytes, peak: self.peak,
            hits: self.hits.load(Ordering::Relaxed), misses: self.misses,
            evicted: self.evicted, expired: self.expired, freed: self.freed, oversized: self.oversized, bypassed:self.bypassed,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn hwrt_meshlet_cache_first_dedicated_after_free_is_exact() {
        for budget in [64,128,512<<20] {
            let mut c=MeshletCache::new_packed(true,budget);
            let k=(0x1000,3,false);
            let other=(0x2000,3,true);
            assert!(c.insert_packed(k,1,None,64).is_empty());
            assert_eq!(c.stats().bytes,64);
            assert_eq!(c.stats().entries,1);
            assert_eq!(c.stats().misses,1);
            assert_eq!(c.tracking,64>=c.track_at);
            assert_eq!(c.insert_packed(k,2,None,64).as_slice(),&[1]);
            assert_eq!(c.get_packed(&k),Some(&2));
            c.invalidate(&Spans::One((0x1000,0x1001)));
            assert_eq!((c.stats().bytes,c.stats().entries),(0,0));
            assert!(c.insert_packed(other,3,None,64).is_empty());
            assert_eq!(c.get_packed(&other),Some(&3));
            assert_eq!((c.stats().bytes,c.stats().entries,c.stats().peak),(64,1,64));
            assert_eq!(c.stats().misses,3);
        }
    }

    #[test]
    fn hwrt_meshlet_cache_retirement_preserves_order_and_ownership() {
        let mut removed=Removed::new();
        let a=Arc::new(1);
        let b=Arc::new(2);
        let c=Arc::new(3);
        assert!(removed.is_empty());
        removed.push(a.clone());
        assert_eq!(removed.as_slice(), &[a.clone()]);
        removed.push(b.clone());
        removed.push(c.clone());
        assert_eq!(removed.as_slice(), &[a.clone(),b.clone(),c.clone()]);
        assert_eq!(Arc::strong_count(&a),2);
        drop(removed);
        assert_eq!(Arc::strong_count(&a),1);
        assert_eq!(Arc::strong_count(&b),1);
        assert_eq!(Arc::strong_count(&c),1);
    }

    #[test]
    fn hwrt_meshlet_cache_medium_packing_threshold_is_independent_of_tracking() {
        let mut c=MeshletCache::new_packed(true,512<<20);
        for i in 0..512u64 {
            assert_eq!(c.upload_admission(),(false,false));
            c.insert_packed((i*256,3,false),i,None,64<<10);
        }
        assert_eq!(c.stats().bytes,32<<20);
        assert_eq!(c.upload_admission(),(false,true));
        assert!(!c.tracking);
        c.invalidate(&Spans::One((0,512*256)));
        assert_eq!(c.stats().bytes,0);
        assert_eq!(c.upload_admission(),(false,false));
    }

    #[test]
    fn hwrt_meshlet_cache_group_revisits_stay_in_place() {
        let mut g=Groups::new();
        assert_eq!(g.add(1,64),64);
        assert_eq!(g.add(2,128),128);
        assert!(!g.add_existing(3,256));
        assert!(g.add_existing(1,64));
        assert!(g.add_existing(2,128));
        assert_eq!(g.release(1),0);
        assert_eq!(g.release(2),0);
        for _ in 0..256 {
            assert_eq!(g.add(1,64),0);
            assert_eq!(g.add(2,128),0);
            assert_eq!(g.last_id,2);
        }
        for _ in 0..256 {
            assert_eq!(g.release(1),0);
            assert_eq!(g.release(2),0);
        }
        assert_eq!(g.release(1),64);
        assert_eq!(g.release(2),128);
        assert!(g.is_empty());
    }

    #[test]
    fn hwrt_meshlet_cache_interleaved_group_accounting() {
        let mut c=MeshletCache::new_packed(true,1024);
        for (i,g) in [1,2,1,3,2,3,1,4,4,2].into_iter().enumerate() {
            c.insert_packed((0x1000+i as u64*256,3,false),i,Some(g),64);
        }
        assert_eq!(c.stats().bytes,256);
        c.invalidate(&Spans::One((0x1000,0x1700)));
        assert_eq!(c.stats().bytes,128);
        c.insert_packed((0x1900,3,false),99,Some(4),64);
        assert_eq!(c.stats().bytes,64);
        c.invalidate(&Spans::One((0,u64::MAX)));
        assert_eq!(c.stats().bytes,0);
        assert!(c.groups.is_empty());
    }

    #[test]
    fn hwrt_meshlet_cache_probation_preserves_hot_and_admits_new_working_set() {
        let mut c=MeshletCache::new_packed(true,4*64);
        for i in 1..=4u64 {c.insert_packed((i*256,3,false),i,None,64);}
        let hot=(256,3,false);
        for i in 5..=100u64 {
            assert_eq!(c.get_packed(&hot),Some(&1));
            let key=(i*256,3,false);
            assert_eq!(c.insert_packed(key,i,None,64),vec![i]);
            assert!(c.get_packed(&key).is_none());
        }
        assert_eq!(c.stats().bypassed,96);
        assert_eq!(c.stats().evicted,0);
        let new=(0x100000,3,false);
        c.insert_packed(new,101,None,64);
        assert!(c.get_packed(&new).is_none());
        c.insert_packed(new,102,None,64);
        assert_eq!(c.get_packed(&new),Some(&102));
        assert_eq!(c.get_packed(&hot),Some(&1));
        assert!(c.stats().bytes<=256);
        assert!(c.stats().evicted>0);
        c.invalidate(&Spans::One((0,u64::MAX)));
        assert!(c.probation.is_none());
    }

    #[test]
    fn hwrt_meshlet_cache_pressure_queue_stale_generations_are_bounded() {
        let mut c = MeshletCache::new_packed(true, 4*64);
        for i in 1..=8u64 {
            let key=(i*256,3,false);
            c.insert_packed(key,i,None,64);
            if c.get_packed(&key).is_none() {c.insert_packed(key,i,None,64);}
        }
        assert!(c.eviction.is_some());
        for i in 0..5000u64 {
            let key=(0x10000,3,false);
            c.insert_packed(key,i,None,64);
            c.invalidate(&Spans::One((key.0,key.0+1)));
            assert!(c.stats().bytes<=256);
            assert!(c.eviction.as_ref().is_none_or(|q|q.len()<=c.entries*2+1024));
            assert_eq!(c.entries,c.map.len());
        }
        c.invalidate(&Spans::One((0,u64::MAX)));
        assert_eq!(c.entries,0);
        assert!(c.eviction.is_none());
    }

    #[test]
    fn hwrt_meshlet_cache_pressure_keeps_repeated_hot_keys() {
        let mut c = MeshletCache::new_packed(true, 2<<20);
        for i in 1..=16u64 {
            c.insert_packed((i*256, 3, false), i, None, 64<<10);
        }
        for i in 17..=256u64 {
            let hot = ((i%16+1)*256, 3, false);
            assert!(c.get_packed(&hot).is_some(), "hot key lost at {i}");
            c.insert_packed((i*256, 3, false), i, None, 64<<10);
        }
        assert!(c.stats().bytes <= 2<<20);
    }

    #[test]
    fn hwrt_meshlet_cache_epoch_and_dedicated_charge() {
        let mut c = MeshletCache::new_packed(true, 1024);
        for i in 1..=8u64 { c.insert_packed((i*256, 3, false), i, None, 64); }
        assert!(c.groups.is_empty());
        assert_eq!(c.stats().bytes, 512);
        for i in 0..128u64 {
            c.insert_packed((256, 3, false), i, None, 64);
            assert_eq!(c.stats().bytes, 512);
        }
        assert_eq!(c.get_packed(&(512, 3, false)), Some(&2));
        for i in 9..=64u64 {
            c.insert_packed((i*256, 3, false), i, None, 64);
            assert!(c.stats().bytes <= 1024);
        }
        assert!(c.groups.is_empty());
        c.invalidate(&Spans::One((0,u64::MAX)));
        assert_eq!(c.stats().bytes,0);
    }

    #[test]
    fn hwrt_meshlet_cache_key_shape_and_range_identity() {
        let mut c=MeshletCache::new_packed(true, 1024);
        for (i,key) in [(0x1000,3,false),(0x1000,3,true),(0x1000,4,false),(0x2000,3,false)].into_iter().enumerate() {
            c.insert_packed(key,i,None,64);
            assert_eq!(c.get_packed(&key),Some(&i));
        }
        c.invalidate(&Spans::One((0x1000,0x2000)));
        assert_eq!(c.stats().entries,1);
        assert_eq!(c.get_packed(&(0x2000,3,false)),Some(&3));
    }

    #[test]
    fn hwrt_meshlet_cache_packed_hot_hits_do_not_read_clock() {
        let mut cache = MeshletCache::new_packed(true, 1024);
        let key = (256, 3, false);
        cache.insert_shared(key, 1, 1, 64, 1);
        assert_eq!(cache.get_lazy(&key, || panic!("clock below pressure threshold")), Some(&1));
        for page in 2..=8u64 {
            cache.insert_shared((page*256, 3, false), page, page, 64, page);
        }
        assert_eq!(cache.get_lazy(&key, || 100), Some(&1));
        assert_eq!(cache.stats().hits, 1);
        assert_eq!(cache.stats().misses, 8);
        assert_eq!(cache.insert_shared(key, 99, 1, 64, 101), vec![1]);
        assert_eq!(cache.stats().bytes, 512);
    }

    #[test]
    fn hwrt_meshlet_cache_shared_blocks_charge_once_until_last_owner() {
        for indexed in [false, true] {
            let mut cache = MeshletCache::new(indexed, 256);
            for i in 0..8 {
                cache.insert_shared((0x1000+i*256, 3, false), i, 100, 64, i);
            }
            assert_eq!(cache.stats().bytes, 64);
            cache.invalidate(&Spans::One((0x1000, 0x1700)));
            assert_eq!(cache.stats().bytes, 64);
            cache.invalidate(&Spans::One((0x1700, 0x1800)));
            assert_eq!(cache.stats().bytes, 0);
            for page in 0..16u64 {
                for j in 0..16u64 {
                    cache.insert_shared((0x2000+(page*16+j)*256, 3, false), j, page+1, 64, page);
                    assert!(cache.stats().bytes <= 256);
                }
            }
            assert!(cache.stats().evicted > 0);
            cache.invalidate(&Spans::One((0, u64::MAX)));
            assert_eq!(cache.stats().bytes, 0);
            assert!(cache.groups.is_empty());
        }
    }

    #[test]
    fn hwrt_meshlet_cache_repeated_laps_remain_bounded() {
        for indexed in [false, true] {
            let mut cache = MeshletCache::new(indexed, 64 * 1024);
            for lap in 0..8u64 {
                for n in 0..4096u64 {
                    let key = (0x10000 + (n + lap * 4096) * 256, 12, false);
                    assert!(cache.get(&key, lap * 4096 + n).is_none());
                    cache.insert(key, n, 256, lap * 4096 + n);
                    assert!(cache.stats().bytes <= 64 * 1024);
                    assert_eq!(cache.get(&key, lap * 4096 + n), Some(&n));
                }
            }
            assert!(cache.stats().evicted > 0);
            assert!(cache.stats().peak <= 64 * 1024);
            let expired = cache.trim_idle(100_000);
            assert!(!expired.is_empty());
            assert_eq!(cache.stats().bytes, 0);
            assert_eq!(cache.stats().entries, 0);
        }
    }

    #[test]
    fn hwrt_meshlet_cache_evicts_ownership_not_in_flight_data() {
        let mut cache = MeshletCache::new(true, 4 * 64);
        let key = (0x100, 12, false);
        let data = Arc::new(vec![1u16, 2, 3]);
        let weak = Arc::downgrade(&data);
        cache.insert(key, data, 64, 1);
        let list = cache.get(&key, 2).unwrap().clone();
        for i in 1..10 {
            cache.insert((0x100 + i * 0x100, 12, false), Arc::new(vec![0]), 64, i + 10);
        }
        assert!(cache.get(&key, 30).is_none());
        assert_eq!(&*list, &[1, 2, 3]);
        assert!(weak.upgrade().is_some());
        drop(list);
        assert!(weak.upgrade().is_none());
    }

    #[test]
    fn hwrt_meshlet_cache_free_replacement_and_oversize_account_exactly() {
        for indexed in [false, true] {
            let mut cache = MeshletCache::new(indexed, 1024);
            let a = (0x1000, 3, false);
            let b = (0x1000, 3, true);
            let c = (0x2000, 3, false);
            cache.insert(a, 1, 64, 1);
            cache.insert(b, 2, 128, 1);
            cache.insert(c, 3, 256, 1);
            assert_eq!(cache.insert(a, 4, 192, 2), vec![1]);
            assert_eq!(cache.stats().bytes, 576);
            cache.invalidate(&Spans::One((0x1000, 0x2000)));
            assert_eq!(cache.stats().freed, 2);
            assert_eq!(cache.stats().bytes, 256);
            assert_eq!(cache.get(&c, 3), Some(&3));
            assert_eq!(cache.insert(a, 5, 2048, 4), vec![5]);
            assert_eq!(cache.stats().oversized, 1);
            assert_eq!(cache.stats().entries, 1);
            assert_eq!(cache.stats().bytes, 256);
        }
    }

    #[test]
    fn hwrt_meshlet_cache_keeps_recent_entries_under_pressure_and_idle_sweep() {
        let mut cache = MeshletCache::new(false, 256);
        for i in 1..=4 {
            cache.insert((i * 256, 3, false), i, 64, i);
        }
        let hot = (256, 3, false);
        assert_eq!(cache.get(&hot, 29_999), Some(&1));
        cache.insert((1280, 3, false), 5, 64, 30_000);
        assert_eq!(cache.get(&hot, 30_001), Some(&1));
        cache.trim_idle(35_000);
        assert_eq!(cache.get(&hot, 35_001), Some(&1));
        assert_eq!(cache.stats().bytes, 128);
        assert!(cache.stats().evicted > 0);
        assert!(cache.stats().expired > 0);
    }
}
