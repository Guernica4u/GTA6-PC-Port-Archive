//! Sorted, mutually disjoint interval set and ahead-run coalescing for write-watch queries.
//!
//! Keeps overlap checks `O(log H)` for single ranges and `O(H + U)` for scoped
//! ahead batches, while fast-pathing already-sorted disjoint run lists without
//! sorting or reallocating.

use std::ops::Range;

/// Collection of non-empty `[first, last)` page ranges kept strictly sorted and
/// pairwise disjoint (`r[i].1 <= r[i + 1].0`).
pub(crate) struct AskingRanges(Vec<(usize, usize)>);

impl AskingRanges {
    pub(crate) const fn new() -> Self {
        Self(Vec::new())
    }

    /// Whether `[first, last)` overlaps any held interval (`O(log H)`).
    #[inline]
    pub(crate) fn overlaps_range(&self, first: usize, last: usize) -> bool {
        first < last && overlaps_sorted(&self.0, first, last)
    }

    /// Insert a non-overlapping non-empty `[first, last)` interval in sorted order.
    #[inline]
    pub(crate) fn insert_range(&mut self, first: usize, last: usize) {
        if first >= last {
            return;
        }
        if self.0.last().is_none_or(|&(_, end)| end <= first) {
            self.0.push((first, last));
            return;
        }
        let idx = self.0.partition_point(|&(start, _)| start < first);
        self.0.insert(idx, (first, last));
    }

    /// Remove an exact previously inserted `[first, last)` interval.
    #[inline]
    pub(crate) fn remove_range(&mut self, first: usize, last: usize) {
        if first >= last {
            return;
        }
        if self.0.last().copied() == Some((first, last)) {
            self.0.pop();
            return;
        }
        if let Ok(idx) = self.0.binary_search(&(first, last)) {
            self.0.remove(idx);
        }
    }

    /// Sort and coalesce non-empty ranges only if not already sorted and disjoint.
    pub(crate) fn normalize_batch(mut ranges: Vec<(usize, usize)>) -> Vec<(usize, usize)> {
        let already_clean = ranges.iter().all(|&(a, b)| a < b)
            && ranges.windows(2).all(|w| w[0].1 < w[1].0);
        if already_clean {
            return ranges;
        }
        ranges.retain(|&(a, b)| a < b);
        ranges.sort_unstable();
        let mut union: Vec<(usize, usize)> = Vec::with_capacity(ranges.len());
        for (first, last) in ranges {
            if let Some((_, end)) = union.last_mut()
                && first <= *end
            {
                *end = (*end).max(last);
            } else {
                union.push((first, last));
            }
        }
        union
    }

    /// Whether any interval in `self` overlaps any interval in a sorted, disjoint `batch`.
    pub(crate) fn overlaps_batch(&self, batch: &[(usize, usize)]) -> bool {
        if self.0.is_empty() || batch.is_empty() {
            return false;
        }
        if batch.len() == 1 {
            return self.overlaps_range(batch[0].0, batch[0].1);
        }
        if self.0.len() == 1 {
            let (first, last) = self.0[0];
            return overlaps_sorted(batch, first, last);
        }
        let (mut i, mut j) = (0usize, 0usize);
        while i < self.0.len() && j < batch.len() {
            let (a0, a1) = self.0[i];
            let (b0, b1) = batch[j];
            if a1 <= b0 {
                i += 1;
            } else if b1 <= a0 {
                j += 1;
            } else {
                return true;
            }
        }
        false
    }

    /// Merge a sorted, disjoint `batch` (non-overlapping with `self`) into `self`.
    pub(crate) fn insert_batch(&mut self, batch: &[(usize, usize)]) {
        if batch.is_empty() {
            return;
        }
        if self.0.is_empty() {
            self.0.extend_from_slice(batch);
            return;
        }
        if self.0.last().is_some_and(|&(_, end)| end <= batch[0].0) {
            self.0.extend_from_slice(batch);
            return;
        }
        let mut merged = Vec::with_capacity(self.0.len() + batch.len());
        let (mut i, mut j) = (0usize, 0usize);
        while i < self.0.len() && j < batch.len() {
            if self.0[i] <= batch[j] {
                merged.push(self.0[i]);
                i += 1;
            } else {
                merged.push(batch[j]);
                j += 1;
            }
        }
        merged.extend_from_slice(&self.0[i..]);
        merged.extend_from_slice(&batch[j..]);
        self.0 = merged;
    }

    /// Remove every interval present in sorted `batch` from `self` in a single in-place sweep.
    pub(crate) fn remove_batch(&mut self, batch: &[(usize, usize)]) {
        if batch.is_empty() || self.0.is_empty() {
            return;
        }
        let mut b = 0usize;
        let mut write = 0usize;
        for read in 0..self.0.len() {
            let item = self.0[read];
            while b < batch.len() && batch[b] < item {
                b += 1;
            }
            if b < batch.len() && batch[b] == item {
                b += 1;
                continue;
            }
            self.0[write] = item;
            write += 1;
        }
        self.0.truncate(write);
    }
}

/// Whether `[first, last)` overlaps any interval in sorted, disjoint `ranges`.
#[inline]
pub(crate) fn overlaps_sorted(ranges: &[(usize, usize)], first: usize, last: usize) -> bool {
    ranges
        .get(ranges.partition_point(|&(_, end)| end <= first))
        .is_some_and(|&(start, _)| start < last)
}

/// Group sorted `pieces` into runs of at least two pieces within `gap` and `max_span`.
pub(crate) fn build_ahead_runs(
    pieces: &[(usize, usize)],
    gap: usize,
    max_span: usize,
) -> Vec<(Range<usize>, (usize, usize))> {
    let mut runs = Vec::new();
    let mut i = 0usize;
    while i < pieces.len() {
        let first = pieces[i].0;
        let mut last = pieces[i].1;
        let mut k = i + 1;
        while k < pieces.len()
            && pieces[k].0 <= last.saturating_add(gap)
            && last.max(pieces[k].1) - first <= max_span
        {
            last = last.max(pieces[k].1);
            k += 1;
        }
        if k - i >= 2 {
            runs.push((i..k, (first, last)));
        }
        i = k;
    }
    runs
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scoped_asking_excludes_adjacent_pages_but_covers_the_query_gap() {
        let runs = [(2, 14), (20, 40)];
        for (first, last, expected) in [
            (0, 2, false),
            (4, 8, true),
            (14, 20, false),
            (13, 21, true),
            (40, 41, false),
        ] {
            assert_eq!(overlaps_sorted(&runs, first, last), expected);
        }
    }

    #[test]
    fn normalize_batch_fast_paths_disjoint_sorted_and_coalesces_overlaps() {
        let clean = vec![(2, 14), (20, 40), (100, 120)];
        let ptr = clean.as_ptr();
        let out = AskingRanges::normalize_batch(clean);
        assert_eq!(out, [(2, 14), (20, 40), (100, 120)]);
        assert_eq!(out.as_ptr(), ptr);

        let messy = vec![(20, 40), (5, 5), (2, 14), (14, 21), (100, 110), (105, 120)];
        assert_eq!(AskingRanges::normalize_batch(messy), [(2, 40), (100, 120)]);
    }

    #[test]
    fn build_ahead_runs_drops_singletons_and_respects_gap_and_max_span() {
        let pieces = [(1, 2), (4, 6), (50, 52), (90, 95), (96, 125)];
        let runs = build_ahead_runs(&pieces, 8, 30);
        assert_eq!(runs, vec![(0..2, (1, 6))]);
    }

    #[test]
    fn asking_ranges_matches_bruteforce_over_randomized_operations() {
        let mut seed = 0xD1B5_4A32_D192_ED03u64;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };

        let mut fast = AskingRanges::new();
        let mut oracle: Vec<(usize, usize)> = Vec::new();
        let mut active_singles: Vec<(usize, usize)> = Vec::new();
        let mut active_batches: Vec<Vec<(usize, usize)>> = Vec::new();

        for _ in 0..512 {
            match next() % 4 {
                0 => {
                    let a = (next() % 500) as usize;
                    let b = a + 1 + (next() % 20) as usize;
                    let exp = oracle.iter().any(|&(x, y)| x < b && a < y);
                    assert_eq!(fast.overlaps_range(a, b), exp);
                    if !exp {
                        fast.insert_range(a, b);
                        oracle.push((a, b));
                        active_singles.push((a, b));
                    }
                }
                1 => {
                    if !active_singles.is_empty() {
                        let idx = (next() as usize) % active_singles.len();
                        let (a, b) = active_singles.swap_remove(idx);
                        fast.remove_range(a, b);
                        let pos = oracle.iter().position(|&r| r == (a, b)).unwrap();
                        oracle.swap_remove(pos);
                    }
                }
                2 => {
                    let len = 1 + (next() % 8) as usize;
                    let raw: Vec<_> = (0..len)
                        .map(|_| {
                            let a = (next() % 500) as usize;
                            let b = a + (next() % 15) as usize;
                            (a, b)
                        })
                        .collect();
                    let batch = AskingRanges::normalize_batch(raw);
                    let exp = oracle
                        .iter()
                        .any(|&(x, y)| batch.iter().any(|&(a, b)| x < b && a < y));
                    assert_eq!(fast.overlaps_batch(&batch), exp);
                    if !exp && !batch.is_empty() {
                        fast.insert_batch(&batch);
                        oracle.extend_from_slice(&batch);
                        active_batches.push(batch);
                    }
                }
                _ => {
                    if !active_batches.is_empty() {
                        let idx = (next() as usize) % active_batches.len();
                        let batch = active_batches.swap_remove(idx);
                        fast.remove_batch(&batch);
                        oracle.retain(|r| batch.binary_search(r).is_err());
                    }
                }
            }

            let mut sorted_oracle = oracle.clone();
            sorted_oracle.sort_unstable();
            assert_eq!(fast.0, sorted_oracle);
            assert!(fast.0.windows(2).all(|w| w[0].1 <= w[1].0));
        }
    }
}
