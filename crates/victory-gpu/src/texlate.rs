//! How long textures take to be shown as the title asks (always counted; a
//! line every few seconds with the memory lines): from the moment a title
//! slot of a texture picked by index is written (or its memory is mapped or
//! written) to the moment the pass brought it up to date, apart for slots
//! whose memory was there at the first look and those that waited for it
//! (the title's streaming, or ours of its files); and from an upload's
//! recording to the slot that shows it being made from it, for a slot that
//! showed another level of the texture meanwhile (a sharper level arriving)
//! and for one that showed nothing of it (a texture new to the slot).

use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::{Acquire, Relaxed, Release}};

/// What is timed.
#[derive(Clone, Copy)]
pub(crate) enum Kind {
    /// Slot written to brought up to date, its memory there at once.
    Ready = 0,
    /// The same, after waiting for its memory.
    Waited = 1,
    /// Upload recorded to the slot showing its sharper level.
    Sharper = 2,
    /// Upload recorded to the slot showing a texture new to it.
    New = 3,
    /// A texture first viewed from a smaller level to its first view of its
    /// whole level 0 (the title's streaming, ours of its files, and ours),
    /// or to a list that copied its larger levels from the store being sent.
    Full = 4,
    /// The last look that found a slot's memory away to its upload: how
    /// late its memory's arrival was noticed, at most.
    Noticed = 5,
    /// The same, for the slots found there by a timed look (their memory
    /// came with no news of it: no write of the slot, nothing mapped under
    /// it that the runtime told of), not woken by such news: what the
    /// looks' cadence (`VICTORY_TEXTURE_LOOK_MS`, `VICTORY_TEXTURE_LOOK_CAP`)
    /// costs. Their count, set against the waited ones', is the share of
    /// arrivals only a look finds.
    Looked = 6,
}

const KINDS: usize = 7;
/// Upper bounds of the buckets, in ms (the last is open).
const BOUNDS: [u64; 14] = [16, 33, 66, 100, 166, 250, 500, 1000, 2000, 4000, 8000, 16000, 32000, u64::MAX];

static COUNTS: [[AtomicU64; BOUNDS.len()]; KINDS] =
    [const { [const { AtomicU64::new(0) }; BOUNDS.len()] }; KINDS];
static SUMS: [AtomicU64; KINDS] = [const { AtomicU64::new(0) }; KINDS];

/// One of `kind` that took from `since` (`crate::host::now_ms`) to now.
pub(crate) fn note(kind: Kind, since: u64) {
    if since == 0 {
        return;
    }
    let ms = crate::host::now_ms().saturating_sub(since);
    let bucket = BOUNDS.iter().position(|&b| ms < b).unwrap_or(BOUNDS.len() - 1);
    COUNTS[kind as usize][bucket].fetch_add(1, Relaxed);
    SUMS[kind as usize].fetch_add(ms, Relaxed);
}

/// Maximum tracked partial-mip views before stale (`> PARTLY_STALE_MS`) entries
/// are pruned so long sessions cannot accumulate unbounded entries.
const PARTLY_CAP: usize = 16_384;
const PARTLY_SHARDS: usize = 64;
const PARTLY_SHARD_CAP: usize = PARTLY_CAP / PARTLY_SHARDS;
const PARTLY_STALE_MS: u64 = 60_000;
/// Minimum interval between stale-entry scans on a full shard so repeated
/// misses on a saturated shard never degrade into an O(N) mutex convoy.
const PARTLY_PRUNE_COOLDOWN_MS: u64 = 5_000;
static PARTLY_DROPPED: AtomicU64 = AtomicU64::new(0);

#[derive(Default)]
struct ShardState {
    map: Option<std::collections::HashMap<usize, u64>>,
    last_pruned: u64,
}

#[repr(align(64))]
struct PartlyShard {
    count: AtomicUsize,
    inner: std::sync::Mutex<ShardState>,
}

impl PartlyShard {
    const fn new() -> Self {
        Self {
            count: AtomicUsize::new(0),
            inner: std::sync::Mutex::new(ShardState {
                map: None,
                last_pruned: 0,
            }),
        }
    }
}

/// Textures viewed from a level other than 0 so far: since when, sharded across
/// cache lines to avoid cross-thread mutex contention across recording, texture,
/// upload-ahead, and view-pass threads.
static PARTLY: [PartlyShard; PARTLY_SHARDS] = [const { PartlyShard::new() }; PARTLY_SHARDS];

#[inline]
fn partly_shard(texture: usize) -> &'static PartlyShard {
    let h = (texture as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    &PARTLY[(h >> 58) as usize]
}

#[cfg(test)]
fn record_partly(
    partly: &mut std::collections::HashMap<usize, u64>,
    texture: usize,
    first: u32,
    now: u64,
) -> (Option<u64>, u64) {
    let mut last_pruned = 0;
    record_partly_in(partly, &mut last_pruned, PARTLY_CAP, texture, first, now)
}

fn record_partly_in(
    partly: &mut std::collections::HashMap<usize, u64>,
    last_pruned: &mut u64,
    cap: usize,
    texture: usize,
    first: u32,
    now: u64,
) -> (Option<u64>, u64) {
    if first == 0 {
        return (partly.remove(&texture), 0);
    }
    let mut dropped = 0u64;
    if partly.len() >= cap
        && !partly.contains_key(&texture)
        && (*last_pruned == 0 || now.saturating_sub(*last_pruned) >= PARTLY_PRUNE_COOLDOWN_MS)
    {
        let before = partly.len();
        partly.retain(|_, &mut since| now.saturating_sub(since) < PARTLY_STALE_MS);
        dropped = (before - partly.len()) as u64;
        *last_pruned = now.max(1);
    }
    if partly.len() < cap {
        partly.entry(texture).or_insert(now);
    }
    (None, dropped)
}

/// A view of placed texture `texture` from level `first` is made.
pub(crate) fn viewed(texture: usize, first: u32) {
    // Said by this thread in this frame already, from level 0 or from
    // another: nothing new (`VICTORY_VIEWED_QUICK`, on; `0`: every view
    // through the lock). Every placed texture a draw reads came here, from
    // every translating thread, through the one lock of the table (with the
    // map of placed textures, 2 % of their time in a profile while driving).
    type Said = (u64, [(usize, bool); 256]);
    thread_local! {
        static SAID: std::cell::Cell<Option<Box<Said>>> = const { std::cell::Cell::new(None) };
    }
    if crate::toggled!("VICTORY_VIEWED_QUICK") {
        let frame = crate::frame::current();
        let whole = first == 0;
        let at = (texture.wrapping_mul(0x9E37_79B9) >> 8) % 256;
        let mut said = SAID.take().unwrap_or_else(|| Box::new((frame, [(0, false); 256])));
        if said.0 != frame {
            *said = (frame, [(0, false); 256]);
        }
        let new = said.1[at] != (texture, whole);
        said.1[at] = (texture, whole);
        SAID.set(Some(said));
        if !new {
            return;
        }
    }
    let shard = partly_shard(texture);
    if first == 0 && shard.count.load(Acquire) == 0 {
        return;
    }
    let now = crate::host::now_ms();
    let (since, dropped) = {
        let mut guard = shard.inner.lock().unwrap_or_else(|e| e.into_inner());
        let state = &mut *guard;
        let partly = state.map.get_or_insert_with(std::collections::HashMap::new);
        let res = record_partly_in(partly, &mut state.last_pruned, PARTLY_SHARD_CAP, texture, first, now);
        shard.count.store(partly.len(), Release);
        res
    };
    if dropped > 0 {
        PARTLY_DROPPED.fetch_add(dropped, Relaxed);
    }
    if let Some(since) = since {
        note(Kind::Full, since);
    }
}

/// Texture `texture`'s larger levels were copied from the store (the list
/// that did it has been sent): shown whole from now on.
pub(crate) fn whole(texture: usize) {
    let shard = partly_shard(texture);
    if shard.count.load(Acquire) == 0 {
        return;
    }
    let since = {
        let mut guard = shard.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.map.as_mut().and_then(|p| {
            let out = p.remove(&texture);
            shard.count.store(p.len(), Release);
            out
        })
    };
    if let Some(since) = since {
        note(Kind::Full, since);
    }
}

/// A texture is let go: no longer waited for.
pub(crate) fn gone(texture: usize) {
    let shard = partly_shard(texture);
    if shard.count.load(Acquire) == 0 {
        return;
    }
    let mut guard = shard.inner.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(partly) = guard.map.as_mut() {
        partly.remove(&texture);
        shard.count.store(partly.len(), Release);
    }
}

/// The bucket bound under which `share` of `counts` lie.
fn under(counts: &[u64], share: f64) -> String {
    let all: u64 = counts.iter().sum();
    if all == 0 {
        return "-".into();
    }
    let want = (all as f64 * share).ceil() as u64;
    let mut seen = 0;
    for (i, &c) in counts.iter().enumerate() {
        seen += c;
        if seen >= want {
            return match BOUNDS[i] {
                u64::MAX => ">32 s".into(),
                b => format!("<{b} ms"),
            };
        }
    }
    "-".into()
}

/// The line: per kind, how many since the start, their mean, and under
/// which bound half, nine tenths and 99 in 100 of them were.
pub(crate) fn line() -> String {
    const NAMES: [&str; KINDS] = [
        "written to shown up to date, memory there",
        "the same after waiting for memory",
        "upload to a sharper level shown",
        "upload to a new texture shown",
        "first viewed in part to shown whole",
        "last look that found the memory away to the upload",
        "the same, found by a timed look (no news of the memory)",
    ];
    let mut parts = Vec::new();
    for (k, name) in NAMES.iter().enumerate() {
        let counts: Vec<u64> = COUNTS[k].iter().map(|c| c.load(Relaxed)).collect();
        let n: u64 = counts.iter().sum();
        let mean = SUMS[k].load(Relaxed) as f64 / n.max(1) as f64;
        parts.push(format!(
            "{name}: {n}, mean {mean:.0} ms, half {}, 90% {}, 99% {}",
            under(&counts, 0.5),
            under(&counts, 0.9),
            under(&counts, 0.99)
        ));
    }
    let dropped = PARTLY_DROPPED.load(Relaxed);
    if dropped > 0 {
        parts.push(format!("whole-view waits dropped after 60 s: {dropped}"));
    }
    parts.join("; ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shares_by_bucket() {
        let counts = [0, 5, 0, 4, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1];
        assert_eq!(under(&counts, 0.5), "<33 ms");
        assert_eq!(under(&counts, 0.9), "<100 ms");
        assert_eq!(under(&counts, 0.99), ">32 s");
        assert_eq!(under(&[0; 14], 0.5), "-");
    }

    #[test]
    fn partly_is_bounded_and_prunes_only_stale() {
        let mut map = std::collections::HashMap::new();
        for i in 0..(PARTLY_CAP / 2) {
            let (since, dropped) = record_partly(&mut map, i + 1, 2, 1_000);
            assert_eq!((since, dropped), (None, 0));
        }
        for i in (PARTLY_CAP / 2)..PARTLY_CAP {
            let (since, dropped) = record_partly(&mut map, i + 1, 2, 50_000);
            assert_eq!((since, dropped), (None, 0));
        }
        assert_eq!(map.len(), PARTLY_CAP);

        // At t=70_000, the first half is 69s old (>=60s, stale) and the second half is 20s old (fresh).
        let (since, dropped) = record_partly(&mut map, PARTLY_CAP + 99, 2, 70_000);
        assert_eq!(since, None);
        assert_eq!(dropped, (PARTLY_CAP / 2) as u64);
        assert_eq!(map.len(), PARTLY_CAP / 2 + 1);
        assert!(!map.contains_key(&1));
        assert!(map.contains_key(&(PARTLY_CAP / 2 + 1)));
        assert!(map.contains_key(&(PARTLY_CAP + 99)));

        // When all entries are fresh and cap is full, new inserts are safely refused without growing past cap.
        for i in 0..(PARTLY_CAP / 2 - 1) {
            let (_, dropped) = record_partly(&mut map, PARTLY_CAP * 2 + i, 2, 70_000);
            assert_eq!(dropped, 0);
        }
        assert_eq!(map.len(), PARTLY_CAP);
        let (_, dropped) = record_partly(&mut map, PARTLY_CAP * 4, 2, 75_000);
        assert_eq!(dropped, 0);
        assert_eq!(map.len(), PARTLY_CAP);
        assert!(!map.contains_key(&(PARTLY_CAP * 4)));
    }

    #[test]
    fn saturated_shard_throttles_prune_scans_until_cooldown_expires() {
        let mut map = std::collections::HashMap::new();
        let mut last_pruned = 0u64;
        const CAP: usize = 8;
        for i in 0..CAP {
            let (_, dropped) = record_partly_in(&mut map, &mut last_pruned, CAP, i + 1, 2, 10_000);
            assert_eq!(dropped, 0);
        }
        assert_eq!(last_pruned, 0);

        // First miss on full shard runs a prune at t=69_000 (entries still < 60s old -> 0 dropped),
        // arming the cooldown at 69_000.
        let (_, dropped) = record_partly_in(&mut map, &mut last_pruned, CAP, 999, 2, 69_000);
        assert_eq!(dropped, 0);
        assert_eq!(last_pruned, 69_000);

        // At t=71_000 the entries are now stale (61s >= 60s), but cooldown (5s since 69_000)
        // skips the O(N) retain scan so saturated shards do not thrash on every call.
        let (_, dropped) = record_partly_in(&mut map, &mut last_pruned, CAP, 1000, 2, 71_000);
        assert_eq!(dropped, 0);
        assert_eq!(map.len(), CAP);

        // Once the cooldown expires at t=74_000, stale entries are pruned and the new entry is inserted.
        let (_, dropped) = record_partly_in(&mut map, &mut last_pruned, CAP, 1001, 2, 74_000);
        assert_eq!(dropped, CAP as u64);
        assert_eq!(map.len(), 1);
        assert!(map.contains_key(&1001));
    }

    #[test]
    fn sharded_viewed_whole_and_gone_stay_consistent_across_threads() {
        const THREADS: usize = 8;
        const PER_THREAD: usize = 64;
        // Pick synthetic addresses far from any other test.
        let base = 0x5500_0000_0000usize;
        let handles: Vec<_> = (0..THREADS)
            .map(|t| {
                std::thread::spawn(move || {
                    for i in 0..PER_THREAD {
                        let tex = base + ((t * 1024 + i) << 16);
                        viewed(tex, 2);
                        if i % 3 == 0 {
                            viewed(tex, 0);
                        } else if i % 3 == 1 {
                            whole(tex);
                        } else {
                            gone(tex);
                        }
                    }
                })
            })
            .collect();
        for h in handles {
            h.join().unwrap();
        }
        // Every synthetic texture was removed, so none remains in its shard.
        for t in 0..THREADS {
            for i in 0..PER_THREAD {
                let tex = base + ((t * 1024 + i) << 16);
                let shard = partly_shard(tex);
                let guard = shard.inner.lock().unwrap_or_else(|e| e.into_inner());
                assert!(!guard.map.as_ref().is_some_and(|m| m.contains_key(&tex)));
            }
        }
    }
}
