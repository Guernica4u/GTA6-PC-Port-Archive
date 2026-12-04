//! Frame-budgeted texture stream policy and `by_due` indexed cursor selection.
//!
//! Keeps due-queue cursor traversal, backlog detection, per-frame microsecond
//! budgets, and present-clock activation independent of Win32/D3D12 types so
//! they can be unit-tested and benchmarked directly.

use std::collections::BTreeSet;
use std::ops::Bound::{Excluded, Included, Unbounded};

/// Due-count threshold at which frame upload and time budgets scale up 3x.
pub(crate) const BACKLOG_THRESHOLD: usize = 1024;

/// Maximum `by_due` entries inspected per short lock acquisition.
pub(crate) const STREAM_STEP_MAX: usize = 32;
const RECENT_WRITE_FRAMES: u64 = 4;
const RECENT_MAX_AGE_FRAMES: u64 = 16;
const RECENT_PROBE_MAX: usize = 8;

/// Summary of `TextureQueue` state sampled under the queue lock without
/// allocating a full list of due slots.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct StreamQueueStats {
    pub(crate) total_slots: usize,
    /// Number of due entries up to `BACKLOG_THRESHOLD`.
    pub(crate) due_sample: usize,
    pub(crate) backlog: bool,
    pub(crate) scan_cap: usize,
    pub(crate) kinds: [u64; 4],
    pub(crate) sampled_oldest_write: u64,
    pub(crate) oldest_overdue: u64,
}

/// Queue age is measured from the later of a slot's due frame and latest write.
/// A separate index keeps rewrites from hiding the true maximum overdue age.
#[derive(Default)]
pub(crate) struct ReadyIndex(BTreeSet<(u64, u64, u32)>);

impl ReadyIndex {
    pub(crate) fn update(&mut self, slot: u32, due: u64, written: u64, add: bool) {
        let key = (due.max(written), written, slot);
        if add {
            self.0.insert(key);
        } else {
            self.0.remove(&key);
        }
    }

    pub(crate) fn ages(&self, frame: u64) -> (u64, u64) {
        let mut ready = self.0.range(..=(frame, u64::MAX, u32::MAX));
        let Some(&(first, written, _)) = ready.next() else {
            return (0, 0);
        };
        let oldest_seen = ready
            .take(STREAM_STEP_MAX - 1)
            .fold(written, |oldest, &(_, written, _)| oldest.min(written));
        (frame - oldest_seen, frame - first)
    }

    pub(crate) fn next_recent<T>(
        &self,
        frame: u64,
        floor: u64,
        cursor: &mut DueCursor,
        max_probe: usize,
        mut accept: impl FnMut(u64, u32) -> Option<T>,
    ) -> (Option<T>, usize) {
        // Leave at least one per-lock visit for the ordinary due cursor.
        let limit = max_probe.min(RECENT_PROBE_MAX).min(STREAM_STEP_MAX - 1);
        if limit == 0 {
            return (None, 0);
        }
        let lower = (floor, 0u64, 0u32);
        let upper_cap = (frame, u64::MAX, u32::MAX);
        if lower > upper_cap {
            cursor.recent_exhausted = true;
            return (None, 0);
        }
        let upper = match cursor.recent_last.filter(|&k| k <= upper_cap) {
            Some(prev) if prev <= lower => {
                cursor.recent_exhausted = true;
                return (None, 0);
            }
            Some(prev) => Excluded(prev),
            None => Included(upper_cap),
        };
        let mut visited = 0;
        for &(ready, written, slot) in self.0.range((Included(lower), upper)).rev().take(limit) {
            visited += 1;
            cursor.recent_last = Some((ready, written, slot));
            if written >= floor
                && let Some(item) = accept(written, slot)
            {
                cursor.note_recent_pick();
                return (Some(item), visited);
            }
        }
        if visited < limit {
            cursor.recent_exhausted = true;
        }
        (None, visited)
    }
}

/// Incremental cursor over `TextureQueue::by_due` (`(due_frame, slot)`).
///
/// Resets at the start of a new frame to prefer the earliest due slots while
/// interleaving ready recent writes 1:1 with oldest-overdue picks and keeping
/// an active-frame watermark across skipped background passes.
/// Within a frame the cursor advances past slots currently
/// `active` on another worker or already served via `wanted`.
#[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct DueCursor {
    last_frame: Option<u64>,
    prev_active_frame: Option<u64>,
    last: Option<(u64, u32)>,
    recent_last: Option<(u64, u64, u32)>,
    recent_exhausted: bool,
    old_turn: bool,
}

impl DueCursor {
    fn begin_frame(&mut self, frame: u64) {
        if self.last_frame == Some(frame) {
            return;
        }
        self.prev_active_frame = match self.last_frame {
            Some(prev) if prev < frame => Some(prev),
            _ => None,
        };
        self.last_frame = Some(frame);
        self.last = None;
        self.recent_last = None;
        self.recent_exhausted = false;
    }

    fn recent_floor(&self, frame: u64) -> u64 {
        let base = frame.saturating_sub(RECENT_WRITE_FRAMES);
        let max_age_floor = frame.saturating_sub(RECENT_MAX_AGE_FRAMES);
        match self.prev_active_frame {
            Some(prev) => base
                .min(prev.saturating_sub(RECENT_WRITE_FRAMES))
                .max(max_age_floor),
            None => base,
        }
    }

    pub(crate) fn want_recent(&mut self, frame: u64) -> Option<u64> {
        self.begin_frame(frame);
        (!self.old_turn && !self.recent_exhausted).then(|| self.recent_floor(frame))
    }

    pub(crate) fn note_recent_pick(&mut self) {
        self.old_turn = true;
    }

    pub(crate) fn note_due_pick(&mut self) {
        self.old_turn = false;
    }

    pub(crate) fn next_due<T>(
        &mut self,
        by_due: &BTreeSet<(u64, u32)>,
        frame: u64,
        remaining: usize,
        max_visit: usize,
        mut accept: impl FnMut(u64, u32) -> Option<T>,
    ) -> (Option<T>, usize) {
        self.begin_frame(frame);
        let limit = remaining.min(max_visit);
        if limit == 0 {
            return (None, 0);
        }

        let end = (frame, u32::MAX);
        let cursor = self.last.filter(|&k| k <= end);
        let mut visited = 0usize;
        let mut found = None;
        let start = cursor.map_or(Unbounded, Excluded);
        let wrap = cursor
            .into_iter()
            .flat_map(|last| by_due.range((Unbounded, Included(last))));

        for &(due, slot) in by_due.range((start, Included(end))).chain(wrap).take(limit) {
            visited += 1;
            self.last = Some((due, slot));
            if let Some(item) = accept(due, slot) {
                found = Some(item);
                break;
            }
        }
        if found.is_some() {
            self.note_due_pick();
        }
        if visited == 0 {
            self.last = None;
        }
        (found, visited)
    }
}

/// Sample whether at least `BACKLOG_THRESHOLD` entries are currently due
/// (`due <= frame`), ignoring future (`later`) and `held` (`u64::MAX`) entries.
pub(crate) fn sample_due(
    by_due: &BTreeSet<(u64, u32)>,
    total_slots: usize,
    frame: u64,
) -> (usize, bool, usize) {
    let due_sample = by_due
        .range(..=(frame, u32::MAX))
        .take(BACKLOG_THRESHOLD)
        .count();
    let backlog = due_sample >= BACKLOG_THRESHOLD;
    let scan_cap = if backlog { total_slots } else { due_sample };
    (due_sample, backlog, scan_cap)
}

pub(crate) fn texture_stream_micros(interval_us: u64, due_pending: usize, room: bool) -> u64 {
    if !room {
        1_000
    } else if (1..=18_000).contains(&interval_us) && due_pending >= BACKLOG_THRESHOLD {
        4_000
    } else if due_pending >= BACKLOG_THRESHOLD || interval_us < 25_000 {
        3_000
    } else {
        2_000
    }
}

pub(crate) fn texture_stream_spent(frame: u64, previous: (u64, u64), limit: u64) -> Option<u64> {
    let spent = if frame == previous.0 { previous.1 } else { 0 };
    (frame >= previous.0 && spent < limit).then_some(spent)
}

pub(crate) fn background_texture_pass(explicit_budget: bool, baking: bool, adaptive: bool) -> bool {
    !explicit_budget && !baking && adaptive
}

pub(crate) fn present_clock_needed(timing: bool, adaptive: bool, streaming: bool) -> bool {
    timing || adaptive || streaming
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::{BTreeMap, BTreeSet, HashSet};

    #[test]
    fn rewritten_earliest_due_slot_does_not_hide_the_overdue_peak() {
        let mut ready = ReadyIndex::default();
        ready.update(1, 10, 10, true);
        ready.update(2, 20, 20, true);
        ready.update(1, 10, 10, false);
        ready.update(1, 10, 40, true);
        ready.update(3, u64::MAX, 1, true);
        assert_eq!(ready.ages(50), (30, 30));
        ready.update(2, 20, 20, false);
        assert_eq!(ready.ages(50), (10, 10));
        assert_eq!(ready.ages(30), (0, 0));
    }

    #[test]
    fn recent_writes_get_a_bounded_turn_without_displacing_the_oldest_lane() {
        let mut ready = ReadyIndex::default();
        let mut by_due = BTreeSet::new();
        for slot in 0..2000 {
            ready.update(slot, 1, 1, true);
            by_due.insert((1, slot));
        }
        ready.update(2000, 49, 49, true);
        ready.update(2001, 100, 50, true);
        let mut cursor = DueCursor::default();
        let floor = cursor.want_recent(50).expect("first pick tries recent");
        assert_eq!(
            ready.next_recent(50, floor, &mut cursor, STREAM_STEP_MAX - 1, |_, slot| Some(
                slot
            )),
            (Some(2000), 1)
        );
        assert!(cursor.want_recent(50).is_none());
        assert_eq!(
            cursor.next_due(&by_due, 50, 2000, STREAM_STEP_MAX, |_, slot| Some(slot)),
            (Some(0), 1)
        );
        // After a due pick, recent turn flips back on even within the same frame or next frame.
        assert!(cursor.want_recent(50).is_some());
        assert!(cursor.want_recent(51).is_some());
        assert_eq!(
            ready.next_recent(50, floor, &mut cursor, 0, |_, slot| Some(slot)),
            (None, 0)
        );
    }

    #[test]
    fn burst_of_recent_writes_interleaves_one_to_one_with_backlog() {
        let mut ready = ReadyIndex::default();
        let mut by_due = BTreeSet::new();
        for slot in 0..2000u32 {
            ready.update(slot, 1, 1, true);
            by_due.insert((1, slot));
        }
        for slot in 2000..2010u32 {
            ready.update(slot, 49, 49, true);
            by_due.insert((49, slot));
        }

        let mut cursor = DueCursor::default();
        let mut picks = Vec::new();
        let mut served = std::collections::HashSet::new();
        for _ in 0..22 {
            let mut recent_visits = 0;
            let picked = if let Some(floor) = cursor.want_recent(50) {
                let (item, visits) =
                    ready.next_recent(50, floor, &mut cursor, STREAM_STEP_MAX - 1, |_, slot| {
                        (!served.contains(&slot)).then_some(slot)
                    });
                recent_visits = visits;
                item
            } else {
                None
            };
            let slot = picked.unwrap_or_else(|| {
                cursor
                    .next_due(
                        &by_due,
                        50,
                        2010,
                        STREAM_STEP_MAX - recent_visits,
                        |_, s| (!served.contains(&s)).then_some(s),
                    )
                    .0
                    .unwrap()
            });
            served.insert(slot);
            picks.push(slot);
        }

        // First 20 picks strictly interleave all 10 fresh slots with 10 oldest-overdue slots.
        let fresh_picks: Vec<_> = picks
            .iter()
            .enumerate()
            .filter_map(|(i, &s)| (s >= 2000).then_some(i))
            .collect();
        assert_eq!(fresh_picks, vec![0, 2, 4, 6, 8, 10, 12, 14, 16, 18]);
        let old_picks: Vec<_> = picks[..20]
            .iter()
            .enumerate()
            .filter_map(|(i, &s)| (s < 2000).then_some((i, s)))
            .collect();
        assert_eq!(
            old_picks,
            (0..10u32)
                .map(|k| (2 * k as usize + 1, k))
                .collect::<Vec<_>>()
        );
        // Pick 20 detected the recent lane was exhausted; pick 21 and further calls do O(1) skips.
        assert!(cursor.want_recent(50).is_none());
        assert_eq!(picks[20..22], [10, 11]);
    }

    #[test]
    fn skipped_background_passes_preserve_recent_write_priority_across_frames() {
        let mut ready = ReadyIndex::default();
        let mut by_due = BTreeSet::new();
        for slot in 0..2000u32 {
            ready.update(slot, 1, 1, true);
            by_due.insert((1, slot));
        }

        let mut cursor = DueCursor::default();
        // Seed old_turn=true by performing one old pick on frame 48, then frame 50 only does an old pick.
        cursor.note_recent_pick();
        assert_eq!(
            cursor.next_due(&by_due, 50, 2000, STREAM_STEP_MAX, |_, s| Some(s)),
            (Some(0), 1)
        );
        // Write arrives at frame 49; frame 50 ended; frame 51..54 are skipped due to budget exhaustion.
        ready.update(5000, 49, 49, true);
        by_due.insert((49, 5000));

        let floor = cursor
            .want_recent(55)
            .expect("frame 55 keeps fresh turn after skipped frames");
        assert!(floor <= 49);
        let res = ready.next_recent(55, floor, &mut cursor, STREAM_STEP_MAX - 1, |_, s| Some(s));
        assert_eq!(res, (Some(5000), 1));
    }

    #[test]
    fn multi_frame_burst_under_tiny_budget_and_continuous_stream_avoid_starvation() {
        let mut ready = ReadyIndex::default();
        let mut by_due = BTreeSet::new();
        for slot in 0..200u32 {
            ready.update(slot, 1, 1, true);
            by_due.insert((1, slot));
        }
        // Burst of 10 writes at frame 49, with only 4 picks/frame admitted.
        for slot in 1000..1010u32 {
            ready.update(slot, 49, 49, true);
            by_due.insert((49, slot));
        }
        let mut cursor = DueCursor::default();
        let mut served = std::collections::HashSet::new();
        let mut fresh_order = Vec::new();
        let mut old_order = Vec::new();
        for frame in 50..55u64 {
            for _ in 0..4 {
                let mut recent_visits = 0;
                let pick = cursor.want_recent(frame).and_then(|floor| {
                    let (item, visits) = ready.next_recent(
                        frame,
                        floor,
                        &mut cursor,
                        STREAM_STEP_MAX - 1,
                        |_, s| (!served.contains(&s)).then_some(s),
                    );
                    recent_visits = visits;
                    item
                });
                let slot = pick.unwrap_or_else(|| {
                    cursor
                        .next_due(
                            &by_due,
                            frame,
                            200,
                            STREAM_STEP_MAX - recent_visits,
                            |_, s| (!served.contains(&s)).then_some(s),
                        )
                        .0
                        .unwrap()
                });
                served.insert(slot);
                if slot >= 1000 {
                    fresh_order.push(slot);
                } else {
                    old_order.push(slot);
                }
            }
        }
        assert_eq!(fresh_order.len(), 10);
        assert_eq!(old_order, (0..10u32).collect::<Vec<_>>());
    }

    #[test]
    fn randomized_multi_seed_queue_mutations_match_exact_oracle() {
        struct Rng(u64);
        impl Rng {
            fn next(&mut self) -> u64 {
                self.0 ^= self.0 << 13;
                self.0 ^= self.0 >> 7;
                self.0 ^= self.0 << 17;
                self.0
            }
        }
        for seed in 1..=200u64 {
            let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15).max(1));
            let mut ready = ReadyIndex::default();
            let mut by_due = BTreeSet::new();
            let mut slots: BTreeMap<u32, (u64, u64)> = BTreeMap::new();
            let mut cursor = DueCursor::default();

            for frame in 1..=200u64 {
                let edits = (rng.next() % 5) as usize;
                for _ in 0..edits {
                    let slot = (rng.next() % 64) as u32;
                    if rng.next().is_multiple_of(5) {
                        if let Some((due, written)) = slots.remove(&slot) {
                            by_due.remove(&(due, slot));
                            ready.update(slot, due, written, false);
                        }
                    } else {
                        if let Some((due, written)) = slots.remove(&slot) {
                            by_due.remove(&(due, slot));
                            ready.update(slot, due, written, false);
                        }
                        let due = if rng.next().is_multiple_of(8) {
                            u64::MAX
                        } else {
                            frame.saturating_add(rng.next() % 5).saturating_sub(2)
                        };
                        let written = frame;
                        slots.insert(slot, (due, written));
                        by_due.insert((due, slot));
                        ready.update(slot, due, written, true);
                    }
                }
                assert_eq!(ready.0.len(), slots.len());
                let expected_overdue = slots
                    .values()
                    .filter(|&&(d, w)| d.max(w) <= frame)
                    .map(|&(d, w)| frame - d.max(w))
                    .max()
                    .unwrap_or(0);
                assert_eq!(ready.ages(frame).1, expected_overdue);

                let budget = if rng.next().is_multiple_of(4) {
                    0
                } else {
                    1 + (rng.next() % 4) as usize
                };
                let mut picked_this_frame = HashSet::new();
                for _ in 0..budget {
                    let rem = slots.len().saturating_sub(picked_this_frame.len()).max(1);
                    let mut recent_visits = 0;
                    let recent_item = cursor.want_recent(frame).and_then(|floor| {
                        let (item, visits) = ready.next_recent(
                            frame,
                            floor,
                            &mut cursor,
                            STREAM_STEP_MAX - 1,
                            |_, s| {
                                slots
                                    .get(&s)
                                    .filter(|&&(d, _)| {
                                        d <= frame && !picked_this_frame.contains(&s)
                                    })
                                    .map(|_| s)
                            },
                        );
                        recent_visits = visits;
                        item
                    });
                    let (chosen, due_visits) = if let Some(s) = recent_item {
                        (Some(s), 0)
                    } else {
                        cursor.next_due(
                            &by_due,
                            frame,
                            rem,
                            STREAM_STEP_MAX - recent_visits,
                            |_, s| {
                                slots
                                    .get(&s)
                                    .filter(|&&(d, _)| {
                                        d <= frame && !picked_this_frame.contains(&s)
                                    })
                                    .map(|_| s)
                            },
                        )
                    };
                    assert!(recent_visits + due_visits <= STREAM_STEP_MAX);
                    if let Some(s) = chosen {
                        assert!(slots[&s].0 <= frame);
                        assert!(picked_this_frame.insert(s));
                    }
                }
            }
        }
    }

    #[test]
    fn rejected_recent_probes_do_not_exhaust_due_selection_budget() {
        #[derive(Clone, Copy)]
        struct Entry {
            due: u64,
            written: u64,
            looks: u8,
        }

        fn run_single_pass(
            frame: u64,
            slots: &mut BTreeMap<u32, Entry>,
            by_due: &mut BTreeSet<(u64, u32)>,
            ready: &mut ReadyIndex,
            cursor: &mut DueCursor,
        ) -> Vec<u32> {
            let (_, _, mut remaining) = sample_due(by_due, slots.len(), frame);
            let mut picks = Vec::new();
            while remaining != 0 {
                let mut recent_visits = 0;
                let recent_pick = cursor.want_recent(frame).and_then(|floor| {
                    let (item, visits) =
                        ready.next_recent(frame, floor, cursor, STREAM_STEP_MAX - 1, |_, slot| {
                            slots
                                .get(&slot)
                                .filter(|e| e.due <= frame && e.looks == 0)
                                .map(|_| slot)
                        });
                    recent_visits = visits;
                    item
                });
                let (picked, budget_cost, due_visits) = if let Some(slot) = recent_pick {
                    (Some(slot), 1, 0)
                } else {
                    let (item, visits) = cursor.next_due(
                        by_due,
                        frame,
                        remaining,
                        STREAM_STEP_MAX - recent_visits,
                        |_, slot| slots.get(&slot).filter(|e| e.due <= frame).map(|_| slot),
                    );
                    (item, visits, visits)
                };
                assert!(recent_visits + due_visits <= STREAM_STEP_MAX);
                if budget_cost == 0 {
                    break;
                }
                remaining = remaining.saturating_sub(budget_cost);
                if let Some(slot) = picked {
                    let old = slots.remove(&slot).unwrap();
                    by_due.remove(&(old.due, slot));
                    ready.update(slot, old.due, old.written, false);
                    picks.push(slot);
                }
            }
            picks
        }

        // Case A: 10 slots written at frame 1, deferred with `later` to due=50, nothing else due.
        {
            let mut slots = BTreeMap::new();
            let mut by_due = BTreeSet::new();
            let mut ready = ReadyIndex::default();
            let mut cursor = DueCursor::default();
            for slot in 0..10u32 {
                let e = Entry {
                    due: 50,
                    written: 1,
                    looks: 0,
                };
                slots.insert(slot, e);
                by_due.insert((e.due, slot));
                ready.update(slot, e.due, e.written, true);
            }
            let picks = run_single_pass(50, &mut slots, &mut by_due, &mut ready, &mut cursor);
            assert_eq!(picks.len(), 10);
            assert!(slots.is_empty());
        }

        // Case B: 5 recent writes with looks == 1 + 13 older due slots, all due at frame 50.
        {
            let mut slots = BTreeMap::new();
            let mut by_due = BTreeSet::new();
            let mut ready = ReadyIndex::default();
            let mut cursor = DueCursor::default();
            for slot in 0..5u32 {
                let e = Entry {
                    due: 50,
                    written: 49,
                    looks: 1,
                };
                slots.insert(slot, e);
                by_due.insert((e.due, slot));
                ready.update(slot, e.due, e.written, true);
            }
            for slot in 5..18u32 {
                let e = Entry {
                    due: 50,
                    written: 1,
                    looks: 0,
                };
                slots.insert(slot, e);
                by_due.insert((e.due, slot));
                ready.update(slot, e.due, e.written, true);
            }
            let picks = run_single_pass(50, &mut slots, &mut by_due, &mut ready, &mut cursor);
            assert_eq!(picks.len(), 18);
            assert!(slots.is_empty());
        }

        // Case C: mixed rejected recent (looks == 1), fresh recent (looks == 0), and old due slots.
        {
            let mut slots = BTreeMap::new();
            let mut by_due = BTreeSet::new();
            let mut ready = ReadyIndex::default();
            let mut cursor = DueCursor::default();
            for slot in 0..5u32 {
                let e = Entry {
                    due: 50,
                    written: 49,
                    looks: 1,
                };
                slots.insert(slot, e);
                by_due.insert((e.due, slot));
                ready.update(slot, e.due, e.written, true);
            }
            for slot in 100..103u32 {
                let e = Entry {
                    due: 49,
                    written: 49,
                    looks: 0,
                };
                slots.insert(slot, e);
                by_due.insert((e.due, slot));
                ready.update(slot, e.due, e.written, true);
            }
            for slot in 200..206u32 {
                let e = Entry {
                    due: 1,
                    written: 1,
                    looks: 0,
                };
                slots.insert(slot, e);
                by_due.insert((e.due, slot));
                ready.update(slot, e.due, e.written, true);
            }
            let picks = run_single_pass(50, &mut slots, &mut by_due, &mut ready, &mut cursor);
            assert_eq!(picks.len(), 14);
            assert!(slots.is_empty());
            let first_six: Vec<bool> = picks[..6]
                .iter()
                .map(|&s| (100..103).contains(&s))
                .collect();
            assert_eq!(first_six, vec![true, false, true, false, true, false]);
        }
    }

    #[test]
    fn light_workload_leaves_no_eligible_due_slots_behind_across_frames() {
        struct Rng(u64);
        impl Rng {
            fn next(&mut self) -> u64 {
                self.0 ^= self.0 << 13;
                self.0 ^= self.0 >> 7;
                self.0 ^= self.0 << 17;
                self.0
            }
        }

        for seed in 1..=100u64 {
            let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15).max(1));
            let mut slots: BTreeMap<u32, (u64, u64, u8)> = BTreeMap::new();
            let mut by_due = BTreeSet::new();
            let mut ready = ReadyIndex::default();
            let mut cursor = DueCursor::default();

            for frame in 1..=200u64 {
                let edits = (rng.next() % 5) as usize;
                for _ in 0..edits {
                    let slot = (rng.next() % 24) as u32;
                    if let Some((due, written, _)) = slots.remove(&slot) {
                        by_due.remove(&(due, slot));
                        ready.update(slot, due, written, false);
                    }
                    if !rng.next().is_multiple_of(5) {
                        let due = if rng.next().is_multiple_of(10) {
                            u64::MAX
                        } else if rng.next().is_multiple_of(3) {
                            frame.saturating_add(rng.next() % 6)
                        } else {
                            frame.saturating_sub(rng.next() % 20)
                        };
                        let written = if rng.next().is_multiple_of(4) {
                            1
                        } else {
                            frame.saturating_sub(rng.next() % 3)
                        };
                        let looks = u8::from(!rng.next().is_multiple_of(3));
                        slots.insert(slot, (due, written, looks));
                        by_due.insert((due, slot));
                        ready.update(slot, due, written, true);
                    }
                }

                let (_, _, mut remaining) = sample_due(&by_due, slots.len(), frame);
                let mut picked_this_frame = HashSet::new();
                while remaining != 0 {
                    let mut recent_visits = 0;
                    let recent_pick = cursor.want_recent(frame).and_then(|floor| {
                        let (item, visits) = ready.next_recent(
                            frame,
                            floor,
                            &mut cursor,
                            STREAM_STEP_MAX - 1,
                            |_, s| {
                                slots
                                    .get(&s)
                                    .filter(|&&(d, _, looks)| {
                                        d <= frame && looks == 0 && !picked_this_frame.contains(&s)
                                    })
                                    .map(|_| s)
                            },
                        );
                        recent_visits = visits;
                        item
                    });
                    let (picked, budget_cost, due_visits) = if let Some(slot) = recent_pick {
                        (Some(slot), 1, 0)
                    } else {
                        let (item, visits) = cursor.next_due(
                            &by_due,
                            frame,
                            remaining,
                            STREAM_STEP_MAX - recent_visits,
                            |_, s| {
                                slots
                                    .get(&s)
                                    .filter(|&&(d, _, _)| {
                                        d <= frame && !picked_this_frame.contains(&s)
                                    })
                                    .map(|_| s)
                            },
                        );
                        (item, visits, visits)
                    };
                    assert!(recent_visits + due_visits <= STREAM_STEP_MAX);
                    if budget_cost == 0 {
                        break;
                    }
                    remaining = remaining.saturating_sub(budget_cost);
                    if let Some(slot) = picked {
                        picked_this_frame.insert(slot);
                        let (due, written, _) = slots.remove(&slot).unwrap();
                        by_due.remove(&(due, slot));
                        ready.update(slot, due, written, false);
                    }
                }

                let left_behind = slots.values().filter(|&&(d, _, _)| d <= frame).count();
                assert_eq!(
                    left_behind, 0,
                    "seed {seed} frame {frame} left eligible slots"
                );
            }
        }
    }

    #[test]
    fn due_cursor_skips_future_and_held_slots_completely() {
        let mut by_due = BTreeSet::new();
        let mut due_map = BTreeMap::new();
        for slot in 1..=27_000u32 {
            let due = if slot == 4 || slot == 89 {
                1
            } else if slot > 20_000 {
                u64::MAX
            } else {
                100 + (slot as u64 % 256)
            };
            by_due.insert((due, slot));
            due_map.insert(slot, due);
        }
        let mut active = HashSet::from([4u32]);
        let mut cursor = DueCursor::default();

        // Slot 4 is active, so it visits (1, 4) then immediately lands on (1, 89)
        // in 2 visits without touching any of the 26,998 future/held slots.
        let res1 = cursor.next_due(&by_due, 50, 2, STREAM_STEP_MAX, |due, slot| {
            assert!(due <= 50);
            (!active.contains(&slot)).then_some((due, slot))
        });
        assert_eq!(res1, (Some((1, 89)), 2));

        // Releasing slot 4 allows the within-frame cursor to wrap cleanly.
        active.remove(&4);
        let res2 = cursor.next_due(&by_due, 50, 2, STREAM_STEP_MAX, |due, slot| {
            (!active.contains(&slot)).then_some((due, slot))
        });
        assert_eq!(res2, (Some((1, 4)), 1));
    }

    #[test]
    fn due_cursor_orders_oldest_overdue_first_across_frames() {
        let by_due = BTreeSet::from([(10, 500), (45, 1), (45, 2), (60, 3)]);
        let mut cursor = DueCursor::default();

        // Frame 45: serves (10, 500) first despite higher slot index.
        let r1 = cursor.next_due(&by_due, 45, 10, STREAM_STEP_MAX, |d, s| Some((d, s)));
        assert_eq!(r1, (Some((10, 500)), 1));
        // Advances to (45, 1) within frame 45.
        let r2 = cursor.next_due(&by_due, 45, 10, STREAM_STEP_MAX, |d, s| Some((d, s)));
        assert_eq!(r2, (Some((45, 1)), 1));
        // New frame resets cursor back to the oldest due entry (excluding completed ones).
        let by_due2 = BTreeSet::from([(45, 2), (60, 3)]);
        let r3 = cursor.next_due(&by_due2, 60, 10, STREAM_STEP_MAX, |d, s| Some((d, s)));
        assert_eq!(r3, (Some((45, 2)), 1));
    }

    #[test]
    fn due_cursor_empty_when_no_slots_due_returns_zero_visits() {
        let mut by_due = BTreeSet::new();
        for slot in 1..=5_000u32 {
            by_due.insert((100, slot));
        }
        let mut cursor = DueCursor::default();
        let res = cursor.next_due(&by_due, 50, 5_000, STREAM_STEP_MAX, |d, s| Some((d, s)));
        assert_eq!(res, (None, 0));
    }

    #[test]
    fn due_cursor_respects_max_visit_and_remaining_bounds() {
        let mut by_due = BTreeSet::new();
        for slot in 1..=100u32 {
            by_due.insert((1, slot));
        }
        let mut cursor = DueCursor::default();
        assert_eq!(
            cursor.next_due::<u32>(&by_due, 10, 0, STREAM_STEP_MAX, |_, _| None),
            (None, 0)
        );
        assert_eq!(
            cursor.next_due::<u32>(&by_due, 10, 50, STREAM_STEP_MAX, |_, _| None),
            (None, STREAM_STEP_MAX)
        );
        assert_eq!(
            cursor.next_due::<u32>(&by_due, 10, 5, STREAM_STEP_MAX, |_, _| None),
            (None, 5)
        );
    }

    #[test]
    fn sample_due_distinguishes_future_queue_from_due_backlog() {
        let mut by_due = BTreeSet::new();
        for slot in 0..27_000u32 {
            let due = if slot < 150 { 10 } else { 500 };
            by_due.insert((due, slot));
        }
        assert_eq!(sample_due(&by_due, 27_000, 50), (150, false, 150));
        let (due_sample, backlog, scan_cap) = sample_due(&by_due, 27_000, 600);
        let stats = StreamQueueStats {
            total_slots: 27_000,
            due_sample,
            backlog,
            scan_cap,
            kinds: [27_000, 0, 0, 0],
            sampled_oldest_write: 590,
            oldest_overdue: 590,
        };
        assert_eq!(
            (stats.due_sample, stats.backlog, stats.scan_cap),
            (1024, true, 27_000)
        );
    }

    #[test]
    fn background_texture_budget_stays_bounded_as_demand_and_pressure_change() {
        assert_eq!(texture_stream_micros(0, 4096, true), 3_000);
        assert_eq!(texture_stream_micros(16_667, 2048, true), 4_000);
        assert_eq!(texture_stream_micros(16_667, 12, true), 3_000);
        assert_eq!(texture_stream_micros(36_000, 2048, true), 3_000);
        assert_eq!(texture_stream_micros(36_000, 12, true), 2_000);
        assert_eq!(texture_stream_micros(16_667, 2048, false), 1_000);
        assert_eq!(texture_stream_spent(50, (50, 3999), 4000), Some(3999));
        assert_eq!(texture_stream_spent(50, (50, 4000), 4000), None);
        assert_eq!(texture_stream_spent(51, (50, 9000), 4000), Some(0));
        assert_eq!(texture_stream_spent(49, (50, 9000), 4000), None);
        assert!(background_texture_pass(false, false, true));
        assert!(!background_texture_pass(true, false, true));
        assert!(!background_texture_pass(false, true, true));
        assert!(!background_texture_pass(false, false, false));
    }

    #[test]
    fn texture_streaming_activates_the_present_clock_independently() {
        assert!(present_clock_needed(false, false, true));
        assert!(present_clock_needed(false, true, false));
        assert!(present_clock_needed(true, false, false));
        assert!(!present_clock_needed(false, false, false));
    }
}
