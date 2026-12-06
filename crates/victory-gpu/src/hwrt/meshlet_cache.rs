//! Bounded ownership of decoded meshlet upload buffers. Recorded lists and
//! retained build inputs own independent resource references; eviction only
//! drops the cache's reference, using the existing fence retirement path.
use super::freed::{AddressMap, Spans};
use std::sync::atomic::{AtomicU64, Ordering};

pub(super) const BUDGET: u64 = 512 << 20;
const IDLE_MS: u64 = 30_000;
const SWEEP_MS: u64 = 5_000;
type Key = (u64, u32, bool);

struct Entry<T> {
    value: T,
    charge: u64,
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
    map: AddressMap<Key, Entry<T>>,
    budget: u64,
    bytes: u64,
    peak: u64,
    hits: AtomicU64,
    misses: AtomicU64,
    evicted: u64,
    expired: u64,
    freed: u64,
    oversized: u64,
    last_sweep: u64,
}

impl<T> MeshletCache<T> {
    pub(super) fn new(indexed: bool, budget: u64) -> Self {
        Self {
            map: AddressMap::new(indexed), budget, bytes: 0, peak: 0,
            hits: AtomicU64::new(0), misses: AtomicU64::new(0),
            evicted: 0, expired: 0, freed: 0, oversized: 0, last_sweep: 0,
        }
    }

    pub(super) fn get(&self, key: &Key, now: u64) -> Option<&T> {
        match self.map.get(key) {
            Some(entry) => {
                entry.used.fetch_max(now, Ordering::Relaxed);
                self.hits.fetch_add(1, Ordering::Relaxed);
                Some(&entry.value)
            }
            None => {
                self.misses.fetch_add(1, Ordering::Relaxed);
                None
            }
        }
    }

    fn remove(&mut self, key: &Key, dropped: &mut Vec<T>) -> bool {
        let Some(entry) = self.map.remove(key) else { return false };
        self.bytes -= entry.charge;
        dropped.push(entry.value);
        true
    }

    // Evict the least recently used entries in a batch rather than sorting
    // on every miss once the budget fills. Never invalidate a list's lease.
    pub(super) fn insert(&mut self, key: Key, value: T, charge: u64, now: u64) -> Vec<T> {
        let mut dropped = Vec::new();
        self.remove(&key, &mut dropped);
        if charge == 0 || charge > self.budget {
            self.oversized += 1;
            dropped.push(value);
            return dropped;
        }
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
        debug_assert!(self.bytes <= room);
        self.map.insert(key, Entry { value, charge, used: AtomicU64::new(now) });
        self.bytes += charge;
        self.peak = self.peak.max(self.bytes);
        dropped
    }

    pub(super) fn invalidate(&mut self, spans: &Spans) {
        let mut bytes = 0;
        let removed = self.map.invalidate(spans, |_, entry, _| bytes += entry.charge);
        self.bytes -= bytes;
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
            hits: self.hits.load(Ordering::Relaxed), misses: self.misses.load(Ordering::Relaxed),
            evicted: self.evicted, expired: self.expired, freed: self.freed, oversized: self.oversized,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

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
