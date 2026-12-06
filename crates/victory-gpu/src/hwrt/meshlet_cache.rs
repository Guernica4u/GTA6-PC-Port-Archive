//! Bounded ownership of decoded meshlet upload buffers. Recorded lists and
//! retained build inputs own independent resource references; eviction only
//! drops the cache's reference, using the existing fence retirement path.
use super::freed::{AddressMap, Spans};
use std::sync::atomic::{AtomicU64, Ordering};
use std::collections::HashMap;
use std::num::NonZeroU64;

pub(super) const BUDGET: u64 = 512 << 20;
const IDLE_MS: u64 = 30_000;
const SWEEP_MS: u64 = 5_000;
type Key = (u64, u32, bool);

struct Entry<T> {
    value: T,
    charge: u64,
    group: Option<NonZeroU64>,
    used: AtomicU64,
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
}

pub(super) struct MeshletCache<T> {
    // One pointer per map slot, as in the original Arc<DecodedIb> table.
    map: AddressMap<Key, Box<Entry<T>>>,
    budget: u64,
    track_at: u64,
    // committed block address -> (charge, number of cache entries)
    groups: HashMap<u64, (u64, usize)>,
    bytes: u64,
    peak: u64,
    hits: AtomicU64,
    misses: u64,
    evicted: u64,
    expired: u64,
    freed: u64,
    oversized: u64,
    last_sweep: u64,
}

impl<T> MeshletCache<T> {
    pub(super) fn new(indexed: bool, budget: u64) -> Self {
        Self {
            map: AddressMap::new(indexed), budget, track_at: 0, groups: HashMap::new(), bytes: 0, peak: 0,
            hits: AtomicU64::new(0), misses: 0,
            evicted: 0, expired: 0, freed: 0, oversized: 0, last_sweep: 0,
        }
    }

    pub(super) fn new_packed(indexed: bool, budget: u64) -> Self {
        let mut cache = Self::new(indexed, budget);
        cache.track_at = budget / 2;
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
        let entry = self.map.get(key)?;
        if self.bytes >= self.track_at {
            let now = clock();
            if now > entry.used.load(Ordering::Relaxed) {
                entry.used.fetch_max(now, Ordering::Relaxed);
            }
            self.hits.fetch_add(1, Ordering::Relaxed);
        }
        Some(&entry.value)
    }

    fn release_charge(groups: &mut HashMap<u64, (u64, usize)>, bytes: &mut u64, entry: &Entry<T>) {
        if let Some(group) = entry.group {
            let group = group.get();
            let (charge, count) = groups.get_mut(&group).expect("owned block");
            debug_assert_eq!(*charge, entry.charge);
            *count -= 1;
            if *count == 0 {
                *bytes -= *charge;
                groups.remove(&group);
            }
        } else {
            *bytes -= entry.charge;
        }
    }

    fn remove(&mut self, key: &Key, dropped: &mut Vec<T>) -> bool {
        let Some(entry) = self.map.remove(key) else { return false };
        let entry = *entry;
        Self::release_charge(&mut self.groups, &mut self.bytes, &entry);
        dropped.push(entry.value);
        true
    }

    // Evict the least recently used entries in a batch rather than sorting
    // on every miss once the budget fills. Never invalidate a list's lease.
    #[cfg(test)]
    pub(super) fn insert(&mut self, key: Key, value: T, charge: u64, now: u64) -> Vec<T> {
        self.insert_inner(key, value, None, charge, now)
    }

    pub(super) fn insert_shared(&mut self, key: Key, value: T, group: u64, charge: u64, now: u64) -> Vec<T> {
        self.insert_inner(key, value, Some(NonZeroU64::new(group).expect("nonzero committed GPU address")), charge, now)
    }

    fn add_charge(&mut self, group: Option<NonZeroU64>, charge: u64) -> u64 {
        use std::collections::hash_map::Entry as GroupEntry;
        if let Some(group) = group {
            match self.groups.entry(group.get()) {
                GroupEntry::Occupied(mut e) => {
                    let (old_charge, count) = e.get_mut();
                    debug_assert_eq!(*old_charge, charge);
                    *count += 1;
                    0
                }
                GroupEntry::Vacant(e) => { e.insert((charge,1)); charge }
            }
        } else { charge }
    }

    fn insert_inner(&mut self, key: Key, value: T, group: Option<NonZeroU64>, charge: u64, now: u64) -> Vec<T> {
        self.misses += 1;
        let mut dropped = Vec::new();
        if charge == 0 || charge > self.budget {
            self.remove(&key, &mut dropped);
            self.oversized += 1;
            dropped.push(value);
            return dropped;
        }
        // Common admission: one map insertion, not a remove+insert.
        // The returned old entry handles a concurrent miss/replacement.
        // Plenty of room: the group entry operation both discovers whether
        // the block is shared and admits it; no duplicate hash lookup.
        let added = if self.bytes <= self.budget - charge {
            self.add_charge(group, charge)
        } else if let Some(g) = group.filter(|g| self.groups.contains_key(&g.get())) {
            self.add_charge(Some(g), charge)
        } else {
            self.remove(&key, &mut dropped);
            let room = self.budget - charge;
            if self.bytes > room {
                let target = room.min(self.budget - self.budget / 4);
                let mut candidates: Vec<_> = self.map.iter().map(|(key, entry)| {
                    (entry.used.load(Ordering::Relaxed), *key)
                }).collect();
                candidates.sort_unstable();
                for (_, key) in candidates {
                    if self.bytes <= target { break; }
                    if self.remove(&key, &mut dropped) { self.evicted += 1; }
                }
            }
            self.add_charge(group, charge)
        };
        debug_assert!(self.bytes <= self.budget - added);
        self.bytes += added;
        if let Some(old) = self.map.insert(key, Box::new(Entry { value, charge, group, used: AtomicU64::new(now) })) {
            let old = *old;
            Self::release_charge(&mut self.groups, &mut self.bytes, &old);
            dropped.push(old.value);
        }
        self.peak = self.peak.max(self.bytes);
        dropped
    }

    pub(super) fn invalidate(&mut self, spans: &Spans) {
        let groups = &mut self.groups;
        let bytes = &mut self.bytes;
        let removed = self.map.invalidate(spans, |_, entry, _| Self::release_charge(groups, bytes, entry));
        self.freed += removed as u64;
    }

    pub(super) fn trim_idle(&mut self, now: u64) -> Vec<T> {
        if now.saturating_sub(self.last_sweep) < SWEEP_MS { return Vec::new(); }
        self.last_sweep = now;
        let keys: Vec<_> = self.map.iter().filter_map(|(key, entry)| {
            (now.saturating_sub(entry.used.load(Ordering::Relaxed)) >= IDLE_MS).then_some(*key)
        }).collect();
        let mut dropped = Vec::new();
        for key in keys {
            if self.remove(&key, &mut dropped) { self.expired += 1; }
        }
        dropped
    }

    pub(super) fn stats(&self) -> Stats {
        Stats {
            entries: self.map.len(), bytes: self.bytes, peak: self.peak,
            hits: self.hits.load(Ordering::Relaxed), misses: self.misses,
            evicted: self.evicted, expired: self.expired, freed: self.freed, oversized: self.oversized,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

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
