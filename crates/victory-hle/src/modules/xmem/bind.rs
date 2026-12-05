use super::*;

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Open,
    Replace,
    Close,
    Empty,
}

fn mode(physical: &Physical, op: &Op) -> Mode {
    match (physical.views.contains_key(&op.at), op.slice.is_some()) {
        (true, true) => Mode::Replace,
        (true, false) => Mode::Close,
        (false, true) => Mode::Open,
        (false, false) => Mode::Empty,
    }
}

fn compatible(first: &Op, next: &Op, n: usize) -> bool {
    first.at.checked_add(n * PAGE) == Some(next.at)
        && match (&first.slice, &next.slice) {
            (Some(a), Some(b)) => {
                Arc::ptr_eq(&a.section, &b.section) && a.index.checked_add(n) == Some(b.index)
            }
            (None, None) => true,
            _ => false,
        }
}

fn run(physical: &mut Physical, ops: &[Op], mode: Mode) -> bool {
    if mode == Mode::Empty {
        return true;
    }
    let base = ops[0].at;
    let len = ops.len() * PAGE;
    if mode != Mode::Open {
        victory_gpu::title_memory_unmapping(base, len);
    }
    let Some(first) = &ops[0].slice else {
        let Some(gone) = victory_gpu::um::lazy::unbind(base, len) else {
            return false;
        };
        for op in ops {
            physical.views.remove(&op.at);
        }
        return gone;
    };
    first.section.settle(base);
    match victory_gpu::um::lazy::bind(first.section.um, (first.index * PAGE) as u64, len, base) {
        Some(true) => {}
        _ => return false,
    }
    for op in ops {
        let s = op.slice.as_ref().unwrap();
        physical.views.insert(op.at, s.clone());
    }
    victory_gpu::title_memory_remapped(base, len);
    for op in ops {
        let s = op.slice.as_ref().unwrap();
        victory_gpu::title_memory_view(
            op.at,
            PAGE,
            s.section.handle as usize,
            (s.index * PAGE) as u64,
        );
    }
    static CALLS: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];
    let pages = CALLS[0].fetch_add(ops.len() as u64, Ordering::Relaxed) + ops.len() as u64;
    if mode == Mode::Replace {
        CALLS[2].fetch_add(ops.len() as u64, Ordering::Relaxed);
    }
    let runs = CALLS[1].fetch_add(1, Ordering::Relaxed) + 1;
    if runs.is_power_of_two() {
        tracing::info!(
            pages,
            runs,
            replacements = CALLS[2].load(Ordering::Relaxed),
            "lazy page binding runs"
        );
    }
    true
}

/// End of the next compatible run, evaluated against the current views.
/// Later runs are classified only after the previous run updates the map.
fn group_end(physical: &Physical, ops: &[Op], first: usize, kind: Mode) -> usize {
    let mut end = first + 1;
    while end < ops.len()
        && mode(physical, &ops[end]) == kind
        && compatible(&ops[first], &ops[end], end - first)
    {
        end += 1;
    }
    end
}

pub(super) fn apply(physical: &mut Physical, ops: Vec<Op>) -> bool {
    let mut ok = true;
    let mut first = 0;
    while first < ops.len() {
        let kind = mode(physical, &ops[first]);
        let end = group_end(physical, &ops, first, kind);
        // Borrow the existing allocation instead of allocating and copying
        // every run while the global mapping locks are held.
        let group = &ops[first..end];
        if !run(physical, group, kind) {
            tracing::warn!(
                at = format_args!("{:#x}", group[0].at),
                pages = group.len(),
                "the driver did not map pages in the table"
            );
            ok = false;
        }
        first = end;
    }
    ok
}

#[cfg(test)]
mod tests {
    use super::*;

    // Original grouping, retained solely as the A/B oracle.
    fn apply_original(physical: &mut Physical, ops: Vec<Op>) -> bool {
        let mut ops = ops.into_iter().peekable();
        let mut ok = true;
        while let Some(first) = ops.next() {
            let kind = mode(physical, &first);
            let mut group = vec![first];
            while ops
                .peek()
                .is_some_and(|p| mode(physical, p) == kind && compatible(&group[0], p, group.len()))
            {
                group.push(ops.next().unwrap());
            }
            if !run(physical, &group, kind) {
                tracing::warn!(
                    at = format_args!("{:#x}", group[0].at),
                    pages = group.len(),
                    "the driver did not map pages in the table"
                );
                ok = false;
            }
        }
        ok
    }

    #[test]
    fn bind_slice_groups_preserve_order_and_boundaries() {
        let physical = Physical::default();
        let ops: Vec<_> = [0, 1, 2, 4, 4, 5, 9]
            .into_iter().map(|p| Op::new(p * PAGE, None)).collect();
        let mut first = 0;
        let mut groups = Vec::new();
        while first < ops.len() {
            let end = group_end(&physical, &ops, first, mode(&physical, &ops[first]));
            groups.push((first, end));
            first = end;
        }
        assert_eq!(groups, [(0, 3), (3, 4), (4, 6), (6, 7)]);
        assert!(apply(&mut Physical::default(), ops));
    }

    #[test]
    #[ignore = "native CPU grouping cost; no driver mapping"]
    fn bind_slice_groups_benchmark() {
        const GROUPS: usize = 4096;
        let make = || (0..GROUPS).map(|p| Op::new(p * PAGE * 2, None)).collect::<Vec<_>>();
        let mut samples = [Vec::new(), Vec::new()];
        for block in 0..8 {
            let order = if block % 2 == 0 { [0, 1, 1, 0] } else { [1, 0, 0, 1] };
            for arm in order {
                let mut elapsed = 0u128;
                for _ in 0..32 {
                    let ops = make();
                    let mut physical = Physical::default();
                    let started = std::time::Instant::now();
                    let ok = if arm == 0 {
                        apply_original(&mut physical, std::hint::black_box(ops))
                    } else {
                        apply(&mut physical, std::hint::black_box(ops))
                    };
                    elapsed += started.elapsed().as_nanos();
                    assert!(ok && physical.views.is_empty());
                }
                samples[arm].push(elapsed);
            }
        }
        eprintln!("BIND_GROUP_BENCH group_allocations=4096 -> 0 base_ns={:?} candidate_ns={:?}", samples[0], samples[1]);
    }
}
