//! Bounded ownership of decoded meshlet upload buffers. Recorded lists and
//! retained build inputs own independent resource references; eviction only
//! drops the cache's reference, using the existing fence retirement path.
use std::collections::HashMap;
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
    pub stale: u64,
}

pub(super) struct DecodedCache<T> {
    map: HashMap<Key, Entry<T>>,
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
    epoch: u64,
    stale: u64,
}

impl<T> DecodedCache<T> {
    pub(super) fn new(budget: u64) -> Self {
        Self {
            map: HashMap::new(), budget, bytes: 0, peak: 0,
            hits: AtomicU64::new(0), misses: AtomicU64::new(0),
            evicted: 0, expired: 0, freed: 0, oversized: 0, last_sweep: 0, epoch: 0, stale: 0,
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
    pub(super) fn epoch(&self) -> u64 { self.epoch }

    pub(super) fn insert(&mut self, epoch: u64, key: Key, value: T, charge: u64, now: u64) -> Vec<T> {
        let mut dropped = Vec::new();
        if epoch != self.epoch {
            self.stale += 1;
            dropped.push(value);
            return dropped;
        }
        // A concurrent successful admission already owns this key.
        if self.map.contains_key(&key) {
            dropped.push(value);
            return dropped;
        }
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

    pub(super) fn forget(&mut self, lo: u64, hi: u64) -> Vec<T> {
        self.epoch = self.epoch.wrapping_add(1);
        let keys: Vec<_> = self.map.keys().filter(|&&(va, _, _)| lo <= va && va < hi).copied().collect();
        let mut dropped = Vec::new();
        for key in keys {
            if self.remove(&key, &mut dropped) { self.freed += 1; }
        }
        dropped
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
            evicted: self.evicted, expired: self.expired, freed: self.freed, oversized: self.oversized, stale: self.stale,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    #[test]
    fn full_budget_repeated_streaming_laps() {
        let mut c = DecodedCache::new(BUDGET);
        for lap in 0..8u64 {
            for i in 0..16384u64 {
                let key = ((lap * 16384 + i) * 256, 12, false);
                c.insert(c.epoch(), key, i, 64 << 10, lap * 16384 + i);
                assert!(c.stats().bytes <= BUDGET);
                assert_eq!(c.get(&key, lap * 16384 + i), Some(&i));
            }
        }
        assert_eq!(c.stats().peak, BUDGET);
        assert!(c.stats().evicted > 0);
        c.trim_idle(200_000);
        assert_eq!(c.stats().bytes, 0);
    }
    #[test]
    fn hot_entry_survives_pressure_and_idle_cleanup() {
        let mut c = DecodedCache::new(256);
        for i in 1..=4 {
            c.insert(c.epoch(), (i, 3, false), i, 64, i);
        }
        assert_eq!(c.get(&(1, 3, false), 29999), Some(&1));
        c.insert(c.epoch(), (5, 3, false), 5, 64, 30000);
        c.trim_idle(35000);
        assert_eq!(c.stats().bytes, 128);
        assert_eq!(c.get(&(1, 3, false), 35001), Some(&1));
    }
    #[test]
    fn eviction_releases_cache_only() {
        let mut c = DecodedCache::new(64);
        let key = (1, 3, false);
        let value = Arc::new(vec![1u8, 2, 3]);
        c.insert(c.epoch(), key, value.clone(), 64, 1);
        let list = c.get(&key, 2).unwrap().clone();
        drop(c.insert(c.epoch(), (2, 3, false), Arc::new(vec![0]), 64, 3));
        assert!(c.get(&key, 4).is_none());
        assert_eq!(&*list, &[1,2,3]);
        assert_eq!(Arc::strong_count(&value), 2);
    }
    #[test]
    fn stale_free_duplicate_and_oversized_admission() {
        let mut c = DecodedCache::new(256);
        let old = c.epoch();
        c.insert(old, (10, 3, false), 10, 64, 1);
        c.insert(old, (10, 3, true), 11, 64, 1);
        assert_eq!(c.forget(10,11).len(), 2);
        assert_eq!(c.stats().freed, 2);
        assert_eq!(c.stats().bytes, 0);
        assert_eq!(c.insert(old, (10,3,false), 12, 64, 2), vec![12]);
        assert_eq!(c.stats().stale, 1);
        c.insert(c.epoch(), (10,3,false), 13, 64, 3);
        assert_eq!(c.insert(c.epoch(), (10,3,false), 14, 64, 3), vec![14]);
        assert_eq!(c.get(&(10,3,false),4), Some(&13));
        assert_eq!(c.insert(c.epoch(), (20,3,false), 15, 257, 4), vec![15]);
        assert_eq!(c.stats().oversized, 1);
        assert_eq!(c.stats().bytes,64);
    }
}
