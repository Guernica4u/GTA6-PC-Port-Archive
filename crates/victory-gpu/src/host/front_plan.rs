//! Wide and narrow refresh-front planning for host command lists.
//!
//! Each recorded list summarises its title-memory refreshes into at most one
//! bounding interval per copy (in first-touch order) and deduplicates its
//! texture staging references. Merging a submission's lists computes one
//! combined span per copy in a single hash-table pass.

use std::hash::BuildHasherDefault;
use std::sync::Arc;

#[derive(Default)]
struct FrontHash(u64);

impl std::hash::Hasher for FrontHash {
    fn finish(&self) -> u64 {
        self.0
    }

    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.write_usize(usize::from(b));
        }
    }

    fn write_usize(&mut self, n: usize) {
        let h = (self.0.rotate_left(5) ^ n as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15);
        self.0 = h ^ (h >> 32);
    }

    fn write_u64(&mut self, n: u64) {
        self.write_usize(n as usize);
    }

    fn write_u32(&mut self, n: u32) {
        self.write_usize(n as usize);
    }
}

type ByKey<T> = std::collections::HashMap<usize, T, BuildHasherDefault<FrontHash>>;

/// One list's compacted refresh-front summary: bounding copy spans (matching
/// `front_spans` min/max merging) and deduplicated texture staging handles, both
/// in first-touch order. Zero-length point spans participate in per-copy min/max
/// accumulation. Wide submissions discard per-list point spans before joining.
pub(crate) struct ListFront<S, T> {
    pub(crate) copies: Vec<(usize, S, usize, usize)>,
    pub(crate) textures: Vec<(usize, T)>,
}

impl<S, T> Default for ListFront<S, T> {
    fn default() -> Self {
        Self {
            copies: Vec::new(),
            textures: Vec::new(),
        }
    }
}

impl<S, T> ListFront<S, T> {
    pub(crate) fn is_empty(&self) -> bool {
        self.copies.is_empty() && self.textures.is_empty()
    }
}

/// Deferred steps whose mutable access invalidates any summary of their contents.
pub(crate) struct DeferredSteps<T> {
    steps: Vec<T>,
    generation: usize,
}

impl<T> Default for DeferredSteps<T> {
    fn default() -> Self {
        Self {
            steps: Vec::new(),
            generation: 0,
        }
    }
}

impl<T> DeferredSteps<T> {
    pub(crate) fn generation(&self) -> usize {
        self.generation
    }
}

impl<T> std::ops::Deref for DeferredSteps<T> {
    type Target = Vec<T>;

    fn deref(&self) -> &Self::Target {
        &self.steps
    }
}

impl<T> std::ops::DerefMut for DeferredSteps<T> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.generation = self.generation.checked_add(1).expect("deferred generation overflow");
        &mut self.steps
    }
}

impl<'a, T> IntoIterator for &'a DeferredSteps<T> {
    type Item = &'a T;
    type IntoIter = std::slice::Iter<'a, T>;

    fn into_iter(self) -> Self::IntoIter {
        self.steps.iter()
    }
}

/// Cached per-list summary keyed by the generation of its deferred steps.
pub(crate) struct CachedFront<S, T>(Option<(usize, Arc<ListFront<S, T>>)>);

impl<S, T> Default for CachedFront<S, T> {
    fn default() -> Self {
        Self(None)
    }
}

impl<S, T> CachedFront<S, T> {
    pub(crate) fn prepare(
        &mut self,
        generation: usize,
        front: ListFront<S, T>,
        shared_empty: &Arc<ListFront<S, T>>,
    ) {
        let arc = if front.is_empty() {
            shared_empty.clone()
        } else {
            Arc::new(front)
        };
        self.0 = Some((generation, arc));
    }

    pub(crate) fn get(&self, generation: usize) -> Option<Arc<ListFront<S, T>>> {
        let (recorded_generation, front) = self.0.as_ref()?;
        (*recorded_generation == generation).then(|| front.clone())
    }
}

/// Step projection consumed by [`build_list_front`].
pub(crate) enum FrontStep<'a, S, T> {
    Refresh(usize, &'a S, usize, usize),
    Texture(usize, &'a T),
}

/// Compacts a single list's refresh and texture steps in one pass.
pub(crate) fn build_list_front<'a, S: Clone + 'a, T: Clone + 'a>(
    steps: impl Iterator<Item = FrontStep<'a, S, T>>,
) -> ListFront<S, T> {
    let mut copies: Vec<(usize, S, usize, usize)> = Vec::new();
    let mut copy_at: ByKey<usize> = ByKey::default();
    let mut last_copy = usize::MAX;

    let mut textures: Vec<(usize, T)> = Vec::new();
    let mut seen_textures: ByKey<()> = ByKey::default();
    let mut last_tex = usize::MAX;

    for step in steps {
        match step {
            FrontStep::Refresh(key, shadow, from, len) => {
                let to = from + len;
                if let Some(entry) = copies.get_mut(last_copy)
                    && entry.0 == key
                {
                    entry.2 = entry.2.min(from);
                    entry.3 = entry.3.max(to);
                    continue;
                }
                let idx = *copy_at.entry(key).or_insert_with(|| {
                    copies.push((key, shadow.clone(), from, to));
                    copies.len() - 1
                });
                let entry = &mut copies[idx];
                entry.2 = entry.2.min(from);
                entry.3 = entry.3.max(to);
                last_copy = idx;
            }
            FrontStep::Texture(key, staging) => {
                if key == last_tex {
                    continue;
                }
                last_tex = key;
                if seen_textures.insert(key, ()).is_none() {
                    textures.push((key, staging.clone()));
                }
            }
        }
    }

    ListFront { copies, textures }
}

/// Joins wide submissions, discarding empty spans before merging across lists.
pub(crate) fn join_list_fronts<'a, S: Clone + 'a, T: 'a>(
    fronts: impl Iterator<Item = &'a ListFront<S, T>>,
) -> Vec<(S, usize, usize)> {
    join_fronts(fronts, true)
}

/// Joins cached narrow submissions using the inline planner's global fold.
pub(crate) fn join_narrow_list_fronts<'a, S: Clone + 'a, T: 'a>(
    fronts: impl Iterator<Item = &'a ListFront<S, T>>,
) -> Vec<(S, usize, usize)> {
    join_fronts(fronts, false)
}

fn join_fronts<'a, S: Clone + 'a, T: 'a>(
    fronts: impl Iterator<Item = &'a ListFront<S, T>>,
    wide: bool,
) -> Vec<(S, usize, usize)> {
    let non_empty: Vec<&[(usize, S, usize, usize)]> = fronts
        .filter(|f| !f.copies.is_empty())
        .map(|f| f.copies.as_slice())
        .collect();

    if non_empty.is_empty() {
        return Vec::new();
    }
    if non_empty.len() == 1 {
        return non_empty[0]
            .iter()
            .filter(|(_, _, from, to)| from < to)
            .map(|(_, shadow, from, to)| (shadow.clone(), *from, *to))
            .collect();
    }

    let mut at: ByKey<usize> = ByKey::default();
    let mut out: Vec<(S, usize, usize)> = Vec::new();
    let mut last_key = usize::MAX;
    let mut last_idx = usize::MAX;

    for slice in non_empty {
        for &(key, ref shadow, from, to) in slice {
            if wide && from >= to {
                continue;
            }
            if last_idx < out.len() && last_key == key {
                let span = &mut out[last_idx];
                span.1 = span.1.min(from);
                span.2 = span.2.max(to);
                continue;
            }
            let idx = *at.entry(key).or_insert_with(|| {
                out.push((shadow.clone(), from, to));
                out.len() - 1
            });
            let span = &mut out[idx];
            span.1 = span.1.min(from);
            span.2 = span.2.max(to);
            last_key = key;
            last_idx = idx;
        }
    }

    out.retain(|span| span.1 < span.2);
    out
}

/// Resolves cached summaries for a submission, computing only missing entries
/// when `wide` is true, or returning `None` if an uncached narrow submission
/// should use its inline path.
pub(crate) fn resolve_fronts<S, T>(
    cached: Vec<Option<Arc<ListFront<S, T>>>>,
    wide: bool,
    mut build_missing: impl FnMut(&[usize]) -> Vec<ListFront<S, T>>,
) -> Option<Vec<Arc<ListFront<S, T>>>> {
    let missing: Vec<usize> = cached
        .iter()
        .enumerate()
        .filter_map(|(idx, entry)| entry.is_none().then_some(idx))
        .collect();
    if missing.is_empty() {
        return Some(cached.into_iter().map(Option::unwrap).collect());
    }
    if !wide {
        return None;
    }
    let built = build_missing(&missing);
    debug_assert_eq!(built.len(), missing.len());
    let mut out = cached;
    for (idx, front) in missing.into_iter().zip(built) {
        out[idx] = Some(Arc::new(front));
    }
    Some(out.into_iter().map(Option::unwrap).collect())
}

#[cfg(test)]
mod tests {
    use std::collections::{HashMap, HashSet};
    use std::sync::{Arc, OnceLock};

    use super::{
        CachedFront, DeferredSteps, FrontStep, ListFront, build_list_front, join_list_fronts,
        join_narrow_list_fronts, resolve_fronts,
    };

    #[derive(Clone, Debug, PartialEq, Eq)]
    struct CopyObj(usize);

    #[derive(Clone, Debug, PartialEq, Eq)]
    struct TexObj(usize);

    #[derive(Clone)]
    enum RefStep {
        Refresh(usize, usize, usize),
        Texture(usize),
        Other,
    }

    fn reference_plan(lists: &[Vec<RefStep>]) -> (Vec<(CopyObj, usize, usize)>, Vec<TexObj>) {
        let mut copy_at: HashMap<usize, usize> = HashMap::new();
        let mut spans: Vec<(CopyObj, usize, usize)> = Vec::new();
        let mut tex_seen: HashSet<usize> = HashSet::new();
        let mut textures: Vec<TexObj> = Vec::new();

        for list in lists {
            for step in list {
                match *step {
                    RefStep::Refresh(id, from, len) => {
                        let to = from + len;
                        let idx = *copy_at.entry(id).or_insert_with(|| {
                            spans.push((CopyObj(id), from, to));
                            spans.len() - 1
                        });
                        spans[idx].1 = spans[idx].1.min(from);
                        spans[idx].2 = spans[idx].2.max(to);
                    }
                    RefStep::Texture(id) => {
                        if tex_seen.insert(id) {
                            textures.push(TexObj(id));
                        }
                    }
                    RefStep::Other => {}
                }
            }
        }
        spans.retain(|s| s.1 < s.2);
        (spans, textures)
    }

    fn plan_from_lists(
        lists: &[Vec<RefStep>],
        wide: bool,
    ) -> (Vec<(CopyObj, usize, usize)>, Vec<TexObj>) {
        let fronts: Vec<_> = lists
            .iter()
            .map(|list| {
                let objs: Vec<(Option<CopyObj>, Option<TexObj>)> = list
                    .iter()
                    .map(|s| match *s {
                        RefStep::Refresh(id, _, _) => (Some(CopyObj(id)), None),
                        RefStep::Texture(id) => (None, Some(TexObj(id))),
                        RefStep::Other => (None, None),
                    })
                    .collect();
                build_list_front(list.iter().zip(objs.iter()).filter_map(|(s, o)| match s {
                    RefStep::Refresh(id, from, len) => Some(FrontStep::Refresh(
                        *id,
                        o.0.as_ref().unwrap(),
                        *from,
                        *len,
                    )),
                    RefStep::Texture(id) => Some(FrontStep::Texture(*id, o.1.as_ref().unwrap())),
                    RefStep::Other => None,
                }))
            })
            .collect();
        let spans = if wide {
            join_list_fronts(fronts.iter())
        } else {
            join_narrow_list_fronts(fronts.iter())
        };
        let mut seen = HashSet::new();
        let mut textures = Vec::new();
        for front in &fronts {
            for (k, tex) in &front.textures {
                if seen.insert(*k) {
                    textures.push(tex.clone());
                }
            }
        }
        (spans, textures)
    }

    #[test]
    fn single_pass_front_matches_reference_across_varied_streams() {
        let streams = vec![
            // Empty list, single-list, repeated copies, zero-len no-op, duplicate textures
            vec![],
            vec![
                RefStep::Refresh(10, 50, 0),
                RefStep::Refresh(1, 10, 20),
                RefStep::Refresh(1, 5, 10),
                RefStep::Texture(100),
                RefStep::Texture(100),
                RefStep::Other,
                RefStep::Refresh(2, 100, 16),
                RefStep::Refresh(1, 40, 8),
                RefStep::Texture(200),
                RefStep::Texture(100),
            ],
            vec![
                RefStep::Refresh(2, 80, 32),
                RefStep::Refresh(3, 0, 64),
                RefStep::Texture(200),
                RefStep::Texture(300),
            ],
            vec![RefStep::Other],
        ];
        assert_eq!(plan_from_lists(&streams, false), reference_plan(&streams));

        // Single non-empty front fast path
        let single = vec![streams[1].clone()];
        assert_eq!(plan_from_lists(&single, false), reference_plan(&single));

        // Deterministic PRNG differential matrix (256 multi-list streams including zero-length points)
        let mut seed = 0x9E37_79B9_7F4A_7C15u64;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        for _ in 0..256 {
            let list_count = (next() % 8) + 1;
            let lists: Vec<Vec<RefStep>> = (0..list_count)
                .map(|_| {
                    let step_count = next() % 48;
                    (0..step_count)
                        .map(|_| match next() % 6 {
                            0..=2 => RefStep::Refresh(
                                (next() % 12) as usize,
                                (next() % 4096) as usize,
                                if next().is_multiple_of(11) {
                                    0
                                } else {
                                    ((next() % 256) + 1) as usize
                                },
                            ),
                            3 | 4 => RefStep::Texture((next() % 8) as usize),
                            _ => RefStep::Other,
                        })
                        .collect()
                })
                .collect();
            let narrow = reference_plan(&lists);
            assert_eq!(plan_from_lists(&lists, false), narrow);
            let compacted: Vec<_> = lists
                .iter()
                .map(|list| {
                    reference_plan(std::slice::from_ref(list))
                        .0
                        .into_iter()
                        .map(|(copy, from, to)| RefStep::Refresh(copy.0, from, to - from))
                        .collect()
                })
                .collect();
            assert_eq!(
                plan_from_lists(&lists, true),
                (reference_plan(&compacted).0, narrow.1)
            );
        }
    }

    #[test]
    fn mutable_steps_invalidate_cached_refresh_and_texture_fronts() {
        let empty = Arc::new(ListFront::default());
        let mut steps = DeferredSteps::default();
        let mut cache = CachedFront::<CopyObj, TexObj>::default();
        let prepare = |cache: &mut CachedFront<CopyObj, TexObj>, steps: &DeferredSteps<RefStep>| {
            let front = build_list_front(steps.iter().filter_map(|step| match *step {
                RefStep::Refresh(id, from, len) => Some(FrontStep::Refresh(id, &CopyObj(0), from, len)),
                RefStep::Texture(id) => Some(FrontStep::Texture(id, &TexObj(0))),
                RefStep::Other => None,
            }));
            cache.prepare(steps.generation(), front, &empty);
        };
        steps.push(RefStep::Refresh(1, 0, 4));
        steps.push(RefStep::Texture(1));
        prepare(&mut cache, &steps);
        let front = cache.get(steps.generation()).unwrap();
        assert!(Arc::ptr_eq(&front, &cache.get(steps.generation()).unwrap()));
        steps[0] = RefStep::Refresh(2, 8, 4);
        assert!(cache.get(steps.generation()).is_none());
        prepare(&mut cache, &steps);
        *steps.last_mut().unwrap() = RefStep::Texture(2);
        assert!(cache.get(steps.generation()).is_none());
        prepare(&mut cache, &steps);
        steps.pop();
        assert!(cache.get(steps.generation()).is_none());
        prepare(&mut cache, &steps);
        steps.splice(0..0, [RefStep::Refresh(3, 0, 4)]);
        assert!(cache.get(steps.generation()).is_none());
        prepare(&mut cache, &steps);
        steps.clear();
        assert!(cache.get(steps.generation()).is_none());
    }

    #[test]
    fn cached_front_lifecycle_and_partial_wide_reuse() {
        static EMPTY: OnceLock<Arc<ListFront<CopyObj, TexObj>>> = OnceLock::new();
        let empty = EMPTY.get_or_init(|| Arc::new(ListFront::default()));

        // Empty lists share the sentinel Arc with zero per-list allocation.
        let mut empty_cache_a: CachedFront<CopyObj, TexObj> = CachedFront::default();
        let mut empty_cache_b: CachedFront<CopyObj, TexObj> = CachedFront::default();
        empty_cache_a.prepare(4, ListFront::default(), empty);
        empty_cache_b.prepare(7, ListFront::default(), empty);
        assert!(Arc::ptr_eq(
            &empty_cache_a.get(4).unwrap(),
            &empty_cache_b.get(7).unwrap()
        ));
        assert!(empty_cache_a.get(5).is_none());

        // Populate a cache, verify invalidation on step-count change (append/splice/reset)
        let make_front = |id: usize| {
            let obj = CopyObj(id);
            build_list_front([FrontStep::Refresh(id, &obj, 10, 20)].into_iter())
        };
        let mut cached_list = CachedFront::<CopyObj, TexObj>::default();
        cached_list.prepare(3, make_front(1), empty);
        let first = cached_list.get(3).unwrap();
        // Same step count (e.g. in-place Copy coalescing): pointer reused
        assert!(Arc::ptr_eq(&first, &cached_list.get(3).unwrap()));
        // Appended or spliced step count mismatch -> miss
        assert!(cached_list.get(4).is_none());
        // Reset
        cached_list = CachedFront::default();
        assert!(cached_list.get(3).is_none());

        // Narrow path: all-cached returns Some without calling build_missing
        let resolved_narrow = resolve_fronts(vec![Some(first.clone())], false, |_| {
            panic!("narrow all-cached must not rebuild")
        });
        assert!(Arc::ptr_eq(&resolved_narrow.unwrap()[0], &first));

        // Narrow path with a miss returns None (defers to fast inline loop)
        assert!(resolve_fronts(vec![Some(first.clone()), None], false, |_| vec![]).is_none());

        // Wide path with partial cache hit rebuilds ONLY missing indices
        let mut built_indices = Vec::new();
        let wide = resolve_fronts(
            vec![Some(first.clone()), None, Some(first.clone())],
            true,
            |missing| {
                built_indices.extend_from_slice(missing);
                missing.iter().map(|&idx| make_front(idx + 10)).collect()
            },
        )
        .unwrap();
        assert_eq!(built_indices, vec![1]);
        assert!(Arc::ptr_eq(&wide[0], &first));
        assert!(Arc::ptr_eq(&wide[2], &first));
        assert_eq!(wide[1].copies, vec![(11, CopyObj(11), 10, 30)]);
    }

    #[test]
    fn zero_length_refreshes_match_main_front_spans_semantics() {
        // Mirrors origin/main's `list_front` + `front_spans` behavior on zero-length points.
        let single = vec![vec![
            RefStep::Refresh(1, 50, 0),
            RefStep::Refresh(1, 10, 20),
            RefStep::Refresh(2, 7, 0),
        ]];
        assert_eq!(
            plan_from_lists(&single, false),
            (vec![(CopyObj(1), 10, 50)], vec![])
        );
        assert_eq!(plan_from_lists(&single, false), reference_plan(&single));

        let multi = vec![
            vec![RefStep::Refresh(1, 50, 0), RefStep::Refresh(3, 10, 0)],
            vec![
                RefStep::Refresh(1, 10, 20),
                RefStep::Refresh(2, 7, 0),
                RefStep::Refresh(3, 50, 0),
            ],
        ];
        assert_eq!(
            plan_from_lists(&multi, false),
            (
                vec![(CopyObj(1), 10, 50), (CopyObj(3), 10, 50)],
                vec![]
            )
        );
        assert_eq!(plan_from_lists(&multi, false), reference_plan(&multi));
        assert_eq!(
            plan_from_lists(&multi, true),
            (vec![(CopyObj(1), 10, 30)], vec![])
        );
    }

    #[test]
    fn non_empty_changed_list_allocates_distinct_front_arc() {
        static EMPTY: OnceLock<Arc<ListFront<CopyObj, TexObj>>> = OnceLock::new();
        let empty = EMPTY.get_or_init(|| Arc::new(ListFront::default()));

        let make_front = |steps: &[(usize, usize)]| {
            let obj = CopyObj(1);
            build_list_front(
                steps
                    .iter()
                    .map(|&(from, len)| FrontStep::Refresh(1, &obj, from, len)),
            )
        };
        let mut cache: CachedFront<CopyObj, TexObj> = CachedFront::default();
        cache.prepare(1, make_front(&[(10, 20)]), empty);
        let first = cache.get(1).unwrap();
        assert!(!first.is_empty());

        // Appending/splicing changes step count, invalidating the cache and allocating a fresh Arc.
        assert!(cache.get(2).is_none());
        cache.prepare(2, make_front(&[(10, 20), (30, 10)]), empty);
        let second = cache.get(2).unwrap();
        assert!(!Arc::ptr_eq(&first, &second));
    }
}
