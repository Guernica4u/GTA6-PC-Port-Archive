//! Physical page promotion ranking and run selection for GPU/CPU residency.
//!
//! Keeps hot candidate ranking, budget selection, run coalescing, and shadow
//! set-diff measurement independent of Windows D3D12/UM primitives so they can
//! be tested and benchmarked directly.

/// Candidate page migration between host memory and GPU VRAM.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Move {
    pub(crate) id: usize,
    pub(crate) index: usize,
    pub(crate) weight: u8,
}

/// Apply negative-only CPU-access decay to a page's GPU heat weight.
///
/// Repeated CPU accesses keep extending the recency window, while pages
/// without recent CPU evidence retain their original GPU heat weight.
#[inline]
pub(crate) fn promotion_weight(hits: u8, now: u64, last_cpu: u64) -> u8 {
    if last_cpu == 0 {
        return hits;
    }
    let penalty = match now.saturating_sub(last_cpu) {
        0..=999 => 4,
        1000..=2499 => 2,
        2500..=4999 => 1,
        _ => 0,
    };
    hits.saturating_sub(penalty)
}

/// Update `moves` weights in place using each page's latest CPU access timestamp.
pub(crate) fn apply_promotion_weights(
    moves: &mut [Move],
    now: u64,
    mut last_cpu_of: impl FnMut(usize, usize) -> u64,
) {
    for m in moves {
        m.weight = promotion_weight(m.weight, now, last_cpu_of(m.id, m.index));
    }
}

/// Coalesce up to `most` highest-weight moves into `(id, first_page, page_count)` runs.
///
/// When `moves.len() > most`, selects top weights via a linear 256-bucket histogram
/// and preserves input `(id, index)` locality across tied boundary weights instead
/// of scattering contiguous pages with an unstable comparison sort.
pub(crate) fn select_runs(
    moves: &[Move],
    most: usize,
    max_run: usize,
) -> Vec<(usize, usize, usize)> {
    if most == 0 || max_run == 0 || moves.is_empty() {
        return Vec::new();
    }
    if moves.len() <= most {
        let mut selected: Vec<(usize, usize)> = moves.iter().map(|m| (m.id, m.index)).collect();
        return coalesce_pages(&mut selected, max_run);
    }

    let mut counts = [0usize; 256];
    for m in moves {
        counts[usize::from(m.weight)] += 1;
    }
    let (cutoff, at_cutoff) = cutoff_from_histogram(&counts, most);

    let mut selected = Vec::with_capacity(most);
    let mut take_cutoff = at_cutoff;
    for m in moves {
        if m.weight > cutoff {
            selected.push((m.id, m.index));
        } else if m.weight == cutoff && take_cutoff != 0 {
            selected.push((m.id, m.index));
            take_cutoff -= 1;
        }
    }
    coalesce_pages(&mut selected, max_run)
}

/// Select top `most` runs after applying CPU-access decay without cloning `moves`.
///
/// When all candidates fit (`moves.len() <= most`) or `most == 0`, skips
/// `last_cpu_of` queries altogether.
pub(crate) fn select_ranked_runs(
    moves: &[Move],
    most: usize,
    max_run: usize,
    now: u64,
    mut last_cpu_of: impl FnMut(usize, usize) -> u64,
) -> Vec<(usize, usize, usize)> {
    if most == 0 || max_run == 0 || moves.is_empty() {
        return Vec::new();
    }
    if moves.len() <= most {
        return select_runs(moves, most, max_run);
    }

    let mut weights = Vec::with_capacity(moves.len());
    let mut counts = [0usize; 256];
    for m in moves {
        let w = promotion_weight(m.weight, now, last_cpu_of(m.id, m.index));
        counts[usize::from(w)] += 1;
        weights.push(w);
    }
    let (cutoff, at_cutoff) = cutoff_from_histogram(&counts, most);

    let mut selected = Vec::with_capacity(most);
    let mut take_cutoff = at_cutoff;
    for (m, &w) in moves.iter().zip(weights.iter()) {
        if w > cutoff {
            selected.push((m.id, m.index));
        } else if w == cutoff && take_cutoff != 0 {
            selected.push((m.id, m.index));
            take_cutoff -= 1;
        }
    }
    coalesce_pages(&mut selected, max_run)
}

/// Compute `(would_promote, would_defer)` page counts between two sorted,
/// disjoint run slices (`original` vs `ranked`) without allocating sets.
pub(crate) fn diff_run_counts(
    original: &[(usize, usize, usize)],
    ranked: &[(usize, usize, usize)],
) -> (usize, usize) {
    let (only_original, only_ranked) = interval_symmetric_diff(original, ranked);
    (only_ranked, only_original)
}

/// Whether sorted, disjoint `runs` contain `(page_id, page_index)` in `O(log R)`.
#[inline]
pub(crate) fn runs_contain_page(runs: &[(usize, usize, usize)], page: (usize, usize)) -> bool {
    let idx = runs.partition_point(|&(id, first, _)| (id, first) <= page);
    idx.checked_sub(1).is_some_and(|i| {
        let (id, first, n) = runs[i];
        id == page.0 && page.1 < first + n
    })
}

#[inline]
fn cutoff_from_histogram(counts: &[usize; 256], most: usize) -> (u8, usize) {
    let mut remaining = most;
    for w in (0..=255).rev() {
        let count = counts[w];
        if count >= remaining {
            return (w as u8, remaining);
        }
        remaining -= count;
    }
    (0, 0)
}

fn coalesce_pages(selected: &mut Vec<(usize, usize)>, max_run: usize) -> Vec<(usize, usize, usize)> {
    if !selected.is_sorted() {
        selected.sort_unstable();
    }
    let mut runs: Vec<(usize, usize, usize)> = Vec::new();
    for &(id, index) in selected.iter() {
        match runs.last_mut() {
            Some((run_id, first, n))
                if *run_id == id && *first + *n == index && *n < max_run =>
            {
                *n += 1;
            }
            _ => runs.push((id, index, 1)),
        }
    }
    runs
}

fn interval_symmetric_diff(
    a: &[(usize, usize, usize)],
    b: &[(usize, usize, usize)],
) -> (usize, usize) {
    let mut i = 0;
    let mut j = 0;
    let mut a_off = 0usize;
    let mut b_off = 0usize;
    let mut only_a = 0usize;
    let mut only_b = 0usize;

    while i < a.len() && j < b.len() {
        let (a_id, a_start, a_len) = a[i];
        let (b_id, b_start, b_len) = b[j];
        let a_cur = a_start + a_off;
        let a_end = a_start + a_len;
        let b_cur = b_start + b_off;
        let b_end = b_start + b_len;

        if a_id < b_id {
            only_a += a_end - a_cur;
            i += 1;
            a_off = 0;
        } else if b_id < a_id {
            only_b += b_end - b_cur;
            j += 1;
            b_off = 0;
        } else if a_end <= b_cur {
            only_a += a_end - a_cur;
            i += 1;
            a_off = 0;
        } else if b_end <= a_cur {
            only_b += b_end - b_cur;
            j += 1;
            b_off = 0;
        } else if a_cur < b_cur {
            let take = b_cur - a_cur;
            only_a += take;
            a_off += take;
        } else if b_cur < a_cur {
            let take = a_cur - b_cur;
            only_b += take;
            b_off += take;
        } else {
            let overlap = (a_end - a_cur).min(b_end - b_cur);
            if a_cur + overlap == a_end {
                i += 1;
                a_off = 0;
            } else {
                a_off += overlap;
            }
            if b_cur + overlap == b_end {
                j += 1;
                b_off = 0;
            } else {
                b_off += overlap;
            }
        }
    }

    while i < a.len() {
        only_a += a[i].2 - a_off;
        i += 1;
        a_off = 0;
    }
    while j < b.len() {
        only_b += b[j].2 - b_off;
        j += 1;
        b_off = 0;
    }

    (only_a, only_b)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    fn expand_runs(runs: &[(usize, usize, usize)]) -> BTreeSet<(usize, usize)> {
        runs.iter()
            .flat_map(|&(id, first, n)| (first..first + n).map(move |index| (id, index)))
            .collect()
    }

    #[test]
    fn cpu_evidence_lowers_priority_then_expires() {
        for hits in 0..=u8::MAX {
            assert_eq!(promotion_weight(hits, 50, 0), hits);
            assert_eq!(promotion_weight(hits, 1500, 1000), hits.saturating_sub(4));
            assert_eq!(promotion_weight(hits, 2000, 1000), hits.saturating_sub(2));
            assert_eq!(promotion_weight(hits, 3500, 1000), hits.saturating_sub(1));
            assert_eq!(promotion_weight(hits, 6000, 1000), hits);
        }
        assert_eq!(promotion_weight(7, 6000, 5900), 3);
        assert!(promotion_weight(7, 1100, 1000) < promotion_weight(6, 1100, 0));
    }

    #[test]
    fn movement_budget_keeps_priority_before_joining_adjacent_pages() {
        let moves = vec![
            Move {
                id: 2,
                index: 4,
                weight: 5,
            },
            Move {
                id: 0,
                index: 1,
                weight: 3,
            },
            Move {
                id: 0,
                index: 2,
                weight: 4,
            },
            Move {
                id: 0,
                index: 0,
                weight: 1,
            },
        ];
        assert!(select_runs(&moves, 0, 16).is_empty());
        assert_eq!(select_runs(&moves, 3, 16), [(0, 1, 2), (2, 4, 1)]);
        assert_eq!(select_runs(&moves, 4, 16), [(0, 0, 3), (2, 4, 1)]);
    }

    #[test]
    fn tied_weights_preserve_contiguous_runs_without_splitting() {
        let mut moves = Vec::new();
        for index in 0..64 {
            moves.push(Move {
                id: 0,
                index,
                weight: 4,
            });
        }
        let runs = select_runs(&moves, 32, 16);
        assert_eq!(runs, vec![(0, 0, 16), (0, 16, 16)]);
    }

    #[test]
    fn all_fit_and_zero_capacity_skip_last_cpu_lookup() {
        let moves: Vec<Move> = (0..16)
            .map(|index| Move {
                id: 1,
                index,
                weight: (index as u8) + 2,
            })
            .collect();
        let mut lookups = 0usize;
        assert!(
            select_ranked_runs(&moves, 0, 16, 10_000, |_, _| {
                lookups += 1;
                9_900
            })
            .is_empty()
        );
        assert_eq!(lookups, 0);

        let all_fit = select_ranked_runs(&moves, 16, 16, 10_000, |_, _| {
            lookups += 1;
            9_900
        });
        assert_eq!(lookups, 0);
        assert_eq!(all_fit, vec![(1, 0, 16)]);
    }

    #[test]
    fn migration_budget_pressure_selects_gpu_only_over_recent_cpu_pages() {
        let now = 10_000u64;
        // Pages 0..16 have GPU hits=8 but recent CPU accesses (penalty 4 -> 4).
        // Pages 16..32 have GPU hits=6 and no CPU accesses (weight remains 6).
        let moves: Vec<Move> = (0..32)
            .map(|index| Move {
                id: 0,
                index,
                weight: if index < 16 { 8 } else { 6 },
            })
            .collect();
        let last_cpu = |_: usize, index: usize| if index < 16 { 9_750 } else { 0 };

        let baseline = select_runs(&moves, 16, 16);
        let ranked = select_ranked_runs(&moves, 16, 16, now, last_cpu);
        assert_eq!(baseline, vec![(0, 0, 16)]);
        assert_eq!(ranked, vec![(0, 16, 16)]);
        assert_eq!(diff_run_counts(&baseline, &ranked), (16, 16));

        let mut in_place = moves.clone();
        apply_promotion_weights(&mut in_place, now, last_cpu);
        assert_eq!(select_runs(&in_place, 16, 16), ranked);
    }

    #[test]
    fn out_of_order_moves_still_produce_sorted_coalesced_runs() {
        let moves = vec![
            Move {
                id: 3,
                index: 10,
                weight: 5,
            },
            Move {
                id: 1,
                index: 3,
                weight: 2,
            },
            Move {
                id: 1,
                index: 2,
                weight: 9,
            },
            Move {
                id: 1,
                index: 1,
                weight: 9,
            },
        ];
        assert_eq!(select_runs(&moves, 3, 16), vec![(1, 1, 2), (3, 10, 1)]);
        assert_eq!(select_runs(&moves, 4, 16), vec![(1, 1, 3), (3, 10, 1)]);
    }

    #[test]
    fn diff_run_counts_matches_btreeset_across_randomized_run_sets() {
        let mut seed = 0x9E37_79B9_7F4A_7C15u64;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };

        for _ in 0..256 {
            let mut gen_moves = || -> Vec<Move> {
                let len = (next() % 96) as usize;
                let mut used = BTreeSet::new();
                let mut out = Vec::with_capacity(len);
                for _ in 0..len {
                    let id = (next() % 5) as usize;
                    let index = (next() % 64) as usize;
                    if used.insert((id, index)) {
                        out.push(Move {
                            id,
                            index,
                            weight: (next() % 12) as u8,
                        });
                    }
                }
                out
            };

            let moves_a = gen_moves();
            let moves_b = gen_moves();
            let limit = (next() % 64) as usize;
            let runs_a = select_runs(&moves_a, limit, 16);
            let runs_b = select_runs(&moves_b, limit, 16);

            let set_a = expand_runs(&runs_a);
            let set_b = expand_runs(&runs_b);
            let expected = (
                set_b.difference(&set_a).count(),
                set_a.difference(&set_b).count(),
            );
            assert_eq!(diff_run_counts(&runs_a, &runs_b), expected);
            for id in 0..5usize {
                for idx in 0..64usize {
                    assert_eq!(
                        runs_contain_page(&runs_b, (id, idx)),
                        set_b.contains(&(id, idx))
                    );
                }
            }
        }
    }
}
