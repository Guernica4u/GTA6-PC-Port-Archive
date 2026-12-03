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
const RECENT_WRITE_FRAMES: u64 = 2;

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
        remaining: usize,
        mut accept: impl FnMut(u64, u32) -> Option<T>,
    ) -> (Option<T>, usize) {
        let recent = frame.saturating_sub(RECENT_WRITE_FRAMES);
        let mut visited = 0;
        // Leave at least one visit for the ordinary due cursor.
        let limit = remaining.saturating_sub(1).min(STREAM_STEP_MAX - 1);
        for &(_, written, slot) in self
            .0
            .range((recent, 0, 0)..=(frame, u64::MAX, u32::MAX))
            .rev()
            .take(limit)
        {
            visited += 1;
            if written >= recent
                && let Some(item) = accept(written, slot)
            {
                return (Some(item), visited);
            }
        }
        (None, visited)
    }
}

/// Incremental cursor over `TextureQueue::by_due` (`(due_frame, slot)`).
///
/// Resets at the start of a new frame to prefer the earliest due slots.
/// The first pick on alternating admitted frames may check recent writes.
/// Within a frame the cursor advances past slots currently
/// `active` on another worker or already served via `wanted`.
#[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct DueCursor {
    last_frame: Option<u64>,
    last: Option<(u64, u32)>,
    recent_frame: Option<u64>,
    recent_turn: bool,
}

impl DueCursor {
    pub(crate) fn scout_recent(&mut self, frame: u64) -> bool {
        if self.recent_frame == Some(frame) {
            return false;
        }
        self.recent_frame = Some(frame);
        self.recent_turn = !self.recent_turn;
        self.recent_turn
    }

    pub(crate) fn next_due<T>(
        &mut self,
        by_due: &BTreeSet<(u64, u32)>,
        frame: u64,
        remaining: usize,
        max_visit: usize,
        mut accept: impl FnMut(u64, u32) -> Option<T>,
    ) -> (Option<T>, usize) {
        if self.last_frame != Some(frame) {
            self.last_frame = Some(frame);
            self.last = None;
        }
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
        assert!(cursor.scout_recent(50));
        assert_eq!(
            ready.next_recent(50, 2001, |_, slot| Some(slot)),
            (Some(2000), 1)
        );
        assert!(!cursor.scout_recent(50));
        assert_eq!(
            cursor.next_due(&by_due, 50, 2000, STREAM_STEP_MAX, |_, slot| Some(slot)),
            (Some(0), 1)
        );
        assert!(!cursor.scout_recent(51));
        assert!(cursor.scout_recent(52));
        assert_eq!(ready.next_recent(50, 1, |_, slot| Some(slot)), (None, 0));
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
