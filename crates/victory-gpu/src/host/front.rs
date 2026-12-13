//! Per-list incremental front-refresh folding ([`FrontAcc`], [`ListFront`])
//! and submission-wide join / parallel planning ([`Plan`], [`front_spans`],
//! [`join_whole`], [`join_fronts`]).

use super::*;

const BIG_SPAN_SHADOW_MIN: u64 = 16 << 20;
const BIG_SPAN_NEAR_GAP: usize = 512 << 10;
const BIG_SPAN_MAX: usize = 8;

fn merge_big_span(spans: &mut Vec<(usize, usize)>, from: usize, to: usize) {
    if from >= to {
        return;
    }
    let pos = spans.partition_point(|s| s.0 < from);
    spans.insert(pos, (from, to));
    let mut write = 0usize;
    for read in 1..spans.len() {
        let (a, b) = spans[read];
        if a <= spans[write].1.saturating_add(BIG_SPAN_NEAR_GAP) {
            spans[write].1 = spans[write].1.max(b);
        } else {
            write += 1;
            spans[write] = (a, b);
        }
    }
    spans.truncate(write + 1);
    if spans.len() > BIG_SPAN_MAX {
        let lo = spans[0].0;
        let hi = spans.last().map_or(lo, |s| s.1);
        spans[0] = (lo, hi);
        spans.truncate(1);
    }
}

fn add_big_span(
    big_spans: &mut Vec<(std::sync::Arc<crate::shadow::Shadow>, Vec<(usize, usize)>)>,
    shadow: &std::sync::Arc<crate::shadow::Shadow>,
    from: usize,
    to: usize,
) {
    if shadow.span().1 < BIG_SPAN_SHADOW_MIN || from >= to {
        return;
    }
    let key = std::sync::Arc::as_ptr(shadow) as usize;
    if let Some((_, spans)) = big_spans
        .iter_mut()
        .find(|(s, _)| std::sync::Arc::as_ptr(s) as usize == key)
    {
        merge_big_span(spans, from, to);
    } else {
        big_spans.push((shadow.clone(), vec![(from, to)]));
    }
}

/// Incremental [`ListFront`] accumulator maintained on [`Deferred`] during
/// parallel command-list recording (`defer_refresh`, `defer_gpu_write`,
/// `defer_texture`), avoiding O(steps) rescanning on `victory-submit`.
pub(super) struct FrontAcc {
    copies: Vec<(usize, usize, usize, bool)>,
    copies_last: usize,
    whole: Vec<(std::sync::Arc<crate::shadow::Shadow>, usize, usize)>,
    whole_last: usize,
    index: ByCopy<(u32, u32)>,
    write_shadows: Vec<std::sync::Arc<crate::shadow::Shadow>>,
    write_shadows_at: ByCopy<()>,
    textures: Vec<std::sync::Arc<crate::texture::Staging>>,
    big_spans: Vec<(std::sync::Arc<crate::shadow::Shadow>, Vec<(usize, usize)>)>,
    #[cfg(feature = "diagnostics")]
    exact: Vec<(usize, usize)>,
    /// Set if `put_refreshes` spliced steps out of order; falls back to
    /// [`list_front`].
    pub(super) dirty: bool,
}

impl Default for FrontAcc {
    fn default() -> Self {
        Self {
            copies: Vec::new(),
            copies_last: usize::MAX,
            whole: Vec::new(),
            whole_last: usize::MAX,
            index: ByCopy::default(),
            write_shadows: Vec::new(),
            write_shadows_at: ByCopy::default(),
            textures: Vec::new(),
            big_spans: Vec::new(),
            #[cfg(feature = "diagnostics")]
            exact: Vec::new(),
            dirty: false,
        }
    }
}

impl FrontAcc {
    #[inline]
    pub(super) fn on_refresh(&mut self, shadow: &std::sync::Arc<crate::shadow::Shadow>, from: usize, len: usize) {
        self.on_refresh_inner(shadow, from, len, false);
    }

    /// Folds a refresh spliced before any `GpuWrite` in the list, updating the
    /// pre-write span in `copies` even if a later `GpuWrite` already set `c.3`.
    #[inline]
    pub(super) fn on_refresh_before_write(&mut self, shadow: &std::sync::Arc<crate::shadow::Shadow>, from: usize, len: usize) {
        self.on_refresh_inner(shadow, from, len, true);
    }

    #[inline]
    fn on_refresh_inner(&mut self, shadow: &std::sync::Arc<crate::shadow::Shadow>, from: usize, len: usize, before_write: bool) {
        if self.dirty {
            return;
        }
        let to = from + len;
        #[cfg(feature = "diagnostics")]
        if shadow.asked_ahead() {
            match self.exact.last_mut() {
                Some(r) if from <= r.1 && r.0 <= to => (r.0, r.1) = (r.0.min(from), r.1.max(to)),
                _ => self.exact.push((from, to)),
            }
        }
        let key = std::sync::Arc::as_ptr(shadow) as usize;
        let whole_hit = self
            .whole
            .get(self.whole_last)
            .is_some_and(|w| std::sync::Arc::as_ptr(&w.0) as usize == key)
            .then_some(self.whole_last);
        let copies_hit = self
            .copies
            .get(self.copies_last)
            .is_some_and(|c| c.0 == key)
            .then_some(self.copies_last);
        let (wi, ci) = match (whole_hit, copies_hit) {
            (Some(wi), Some(ci)) => (wi, ci),
            _ => {
                let entry = self.index.entry(key).or_insert((u32::MAX, u32::MAX));
                let wi = if let Some(wi) = whole_hit {
                    wi
                } else {
                    if entry.0 == u32::MAX {
                        self.whole.push((shadow.clone(), usize::MAX, 0));
                        entry.0 = (self.whole.len() - 1) as u32;
                    }
                    entry.0 as usize
                };
                let ci = if let Some(ci) = copies_hit {
                    ci
                } else {
                    if entry.1 == u32::MAX {
                        self.copies.push((key, usize::MAX, 0, false));
                        entry.1 = (self.copies.len() - 1) as u32;
                    }
                    entry.1 as usize
                };
                (wi, ci)
            }
        };
        self.whole_last = wi;
        let w = &mut self.whole[wi];
        (w.1, w.2) = (w.1.min(from), w.2.max(to));
        add_big_span(&mut self.big_spans, shadow, from, to);

        self.copies_last = ci;
        let c = &mut self.copies[ci];
        if before_write || !c.3 {
            (c.1, c.2) = (c.1.min(from), c.2.max(to));
        }
    }

    #[inline]
    pub(super) fn is_written(&self, key: usize) -> bool {
        self.index
            .get(&key)
            .is_some_and(|&(_, ci)| ci != u32::MAX && self.copies[ci as usize].3)
    }

    #[inline]
    pub(super) fn on_gpu_write(&mut self, shadow: &std::sync::Arc<crate::shadow::Shadow>) {
        if self.dirty {
            return;
        }
        let key = std::sync::Arc::as_ptr(shadow) as usize;
        if self.write_shadows_at.insert(key, ()).is_none() {
            self.write_shadows.push(shadow.clone());
        }
        let ci = if self.copies.get(self.copies_last).is_some_and(|c| c.0 == key) {
            self.copies_last
        } else {
            let entry = self.index.entry(key).or_insert((u32::MAX, u32::MAX));
            if entry.1 == u32::MAX {
                self.copies.push((key, usize::MAX, 0, false));
                entry.1 = (self.copies.len() - 1) as u32;
            }
            entry.1 as usize
        };
        self.copies_last = ci;
        self.copies[ci].3 = true;
    }

    #[inline]
    pub(super) fn on_placed(&mut self, shadow: &std::sync::Arc<crate::shadow::Shadow>) {
        if self.dirty {
            return;
        }
        let key = std::sync::Arc::as_ptr(shadow) as usize;
        if self.write_shadows_at.insert(key, ()).is_none() {
            self.write_shadows.push(shadow.clone());
        }
    }

    #[inline]
    pub(super) fn on_texture(&mut self, staging: &std::sync::Arc<crate::texture::Staging>) {
        if !self.dirty {
            self.textures.push(staging.clone());
        }
    }

    pub(super) fn clear(&mut self, cap_most: usize) {
        self.copies.clear();
        if self.copies.capacity() > cap_most {
            self.copies.shrink_to(cap_most);
        }
        self.copies_last = usize::MAX;
        self.whole.clear();
        if self.whole.capacity() > cap_most {
            self.whole.shrink_to(cap_most);
        }
        self.whole_last = usize::MAX;
        self.index.clear();
        if self.index.capacity() > cap_most {
            self.index.shrink_to(cap_most);
        }
        self.write_shadows.clear();
        if self.write_shadows.capacity() > cap_most {
            self.write_shadows.shrink_to(cap_most);
        }
        self.write_shadows_at.clear();
        if self.write_shadows_at.capacity() > cap_most {
            self.write_shadows_at.shrink_to(cap_most);
        }
        self.textures.clear();
        if self.textures.capacity() > cap_most {
            self.textures.shrink_to(cap_most);
        }
        self.big_spans.clear();
        #[cfg(feature = "diagnostics")]
        {
            self.exact.clear();
            if self.exact.capacity() > cap_most {
                self.exact.shrink_to(cap_most);
            }
        }
        self.dirty = false;
    }

    pub(super) fn to_front(
        &self,
        steps: &[Step],
        given: &[std::sync::Arc<Vec<aside::Refresh>>],
        textures: bool,
    ) -> ListFront {
        if self.dirty {
            let mut front = list_front(steps, textures);
            if !given.is_empty() {
                front.given = given.to_vec();
            }
            return front;
        }
        ListFront {
            copies: self.copies.clone(),
            whole: self.whole.clone(),
            write_shadows: self.write_shadows.clone(),
            given: given.to_vec(),
            textures: if textures { self.textures.clone() } else { Vec::new() },
            big_spans: self.big_spans.clone(),
            #[cfg(feature = "diagnostics")]
            exact: self.exact.clone(),
        }
    }
}

/// Per copy what is refreshed in front of a submission's steps, as
/// [`written_spans`]'s but of all copies, up to the copy's first write by
/// shaders in each part of the submission (`Touch::Part`: another begins).
/// What a part refreshes of a copy it has given to its shaders stays where it
/// stands: around what they write. What a later part refreshes is the
/// title's bytes of before either.
pub(super) fn front_spans(steps: impl Iterator<Item = Touch>) -> Vec<(usize, usize, usize)> {
    let mut at: ByCopy<usize> = ByCopy::default();
    // (Copy, from, to), in the order they come, and the part that gave it to
    // shaders last.
    let mut spans: Vec<(usize, usize, usize)> = Vec::new();
    let mut given: Vec<u32> = Vec::new();
    let (mut part, mut last) = (1, usize::MAX);
    for step in steps {
        match step {
            Touch::Refresh(copy, from, to) => {
                // (Most come several times on end.)
                let i = if spans.get(last).is_some_and(|s| s.0 == copy) {
                    last
                } else {
                    *at.entry(copy).or_insert_with(|| {
                        spans.push((copy, usize::MAX, 0));
                        given.push(0);
                        spans.len() - 1
                    })
                };
                last = i;
                if given[i] != part {
                    let span = &mut spans[i];
                    (span.1, span.2) = (span.1.min(from), span.2.max(to));
                }
            }
            Touch::Write(copy) => {
                let i = *at.entry(copy).or_insert_with(|| {
                    spans.push((copy, usize::MAX, 0));
                    given.push(0);
                    spans.len() - 1
                });
                given[i] = part;
            }
            Touch::Part => part += 1,
            #[cfg(test)]
            Touch::Title => {}
            Touch::Nothing => {}
        }
    }
    spans.retain(|s| s.1 < s.2);
    spans
}

/// Steps of a submission's lists from which [`Batch::refresh_front`] makes
/// each list's part beside the submitting thread (renderer port #6).
pub(super) const WIDE_PLAN_STEPS: usize = 4096;

/// One list's part of [`front_spans`] (renderer port #6, [`list_front`]).
#[derive(Default)]
pub(super) struct ListFront {
    /// The copies it touches, in the order of their first touch, each with
    /// the span its refreshes cover before the list's first write of it by
    /// shaders (`usize::MAX, 0`: none) and whether it writes it: what
    /// [`join_fronts`] takes.
    pub(super) copies: Vec<(usize, usize, usize, bool)>,
    /// Each copy the list refreshes, in the order of its first refresh, with
    /// the span of all its refreshes (written by shaders or not): what the
    /// submission's asking and the look under flights' writes take
    /// ([`join_whole`]).
    pub(super) whole: Vec<(std::sync::Arc<crate::shadow::Shadow>, usize, usize)>,
    /// Distinct copies touched by `Step::GpuWrite` or `Step::Placed` in this
    /// list, so `acquire_flight_guards` never locks `deferred_read` or scans
    /// `def.copies` on `victory-submit`.
    pub(super) write_shadows: Vec<std::sync::Arc<crate::shadow::Shadow>>,
    /// Detached heap-sweep refreshes ([`aside::given`]) preceding all writes
    /// and copies of this list, kept as shared `Arc`s so `victory-submit` does
    /// not splice, clone, or hash ~4,500 unchanged entries per frame.
    pub(super) given: Vec<std::sync::Arc<Vec<aside::Refresh>>>,
    /// The textures to bring up to date, in order.
    pub(super) textures: Vec<std::sync::Arc<crate::texture::Staging>>,
    /// Up to 8 disjoint sub-spans (`512 KiB` merge gap) for shadows `>= 16 MiB`.
    pub(super) big_spans: Vec<(std::sync::Arc<crate::shadow::Shadow>, Vec<(usize, usize)>)>,
    /// Diagnostics ([`ASK_COVER`]): the title ranges of its refreshes of
    /// copies asked about ahead, those that touch the one before joined.
    #[cfg(feature = "diagnostics")]
    pub(super) exact: Vec<(usize, usize)>,
}

/// Diagnostics, since the last frame-rate line, of one submission in eight
/// (the submitting thread does it): the title memory the submission's asking
/// covers, per copy from its first refreshed byte to its last ([`join_whole`]),
/// all copies joined; the bytes of that the lists really refresh; samples.
/// An asking walks every page of its range (some 6 ns a page: 2.1 GB a
/// frame, 3.2-3.6 ms, in the runs of 2026-11-27), whatever was written.
#[cfg(feature = "diagnostics")]
pub(super) static ASK_COVER: [std::sync::atomic::AtomicU64; 3] = [const { std::sync::atomic::AtomicU64::new(0) }; 3];

/// The bytes `ranges` (from, to) cover, overlaps once.
#[cfg(feature = "diagnostics")]
fn covered(mut ranges: Vec<(usize, usize)>) -> u64 {
    ranges.sort_unstable();
    let (mut bytes, mut end) = (0u64, 0usize);
    for (from, to) in ranges {
        let from = from.max(end);
        if to > from {
            bytes += (to - from) as u64;
            end = to;
        }
    }
    bytes
}

#[cfg(all(test, feature = "diagnostics"))]
mod cover_tests {
    use super::covered;

    #[test]
    fn overlapping_and_touching_ranges_count_once() {
        assert_eq!(covered(Vec::new()), 0);
        assert_eq!(covered(vec![(10, 20)]), 10);
        assert_eq!(covered(vec![(30, 40), (10, 20), (15, 35)]), 30);
        assert_eq!(covered(vec![(0, 10), (10, 20), (5, 6), (100, 101)]), 21);
        assert_eq!(covered(vec![(5, 5), (0, 100), (20, 30)]), 100);
    }
}

/// Notes a sampled submission in [`ASK_COVER`].
#[cfg(feature = "diagnostics")]
pub(super) fn note_ask_cover(fronts: &[ListFront], whole: &[(&std::sync::Arc<crate::shadow::Shadow>, usize, usize)]) {
    static SEEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    if !SEEN.fetch_add(1, Ordering::Relaxed).is_multiple_of(8) {
        return;
    }
    let spans = covered(whole.iter().filter(|w| w.0.asked_ahead()).map(|w| (w.1, w.2)).collect());
    let exact = covered(
        fronts
            .iter()
            .flat_map(|f| {
                f.exact.iter().copied().chain(
                    f.given
                        .iter()
                        .flat_map(|g| g.iter())
                        .filter(|(s, ..)| s.asked_ahead())
                        .map(|(_, from, to)| (*from as usize, *to as usize)),
                )
            })
            .collect(),
    );
    ASK_COVER[0].fetch_add(spans, Ordering::Relaxed);
    ASK_COVER[1].fetch_add(exact, Ordering::Relaxed);
    ASK_COVER[2].fetch_add(1, Ordering::Relaxed);
}

/// A list's steps as [`front_spans`] takes them, folded per copy
/// ([`ListFront`]) in a single pass.
pub(super) fn list_front(steps: &[Step], textures: bool) -> ListFront {
    let mut copies: Vec<(usize, usize, usize, bool)> = Vec::new();
    let mut copies_at: ByCopy<usize> = ByCopy::default();
    let mut copies_last = usize::MAX;
    let mut whole: Vec<(std::sync::Arc<crate::shadow::Shadow>, usize, usize)> = Vec::new();
    let mut whole_at: ByCopy<usize> = ByCopy::default();
    let mut whole_last = usize::MAX;
    let mut write_shadows: Vec<std::sync::Arc<crate::shadow::Shadow>> = Vec::new();
    let mut write_shadows_at: ByCopy<()> = ByCopy::default();
    let mut staged: Vec<std::sync::Arc<crate::texture::Staging>> = Vec::new();
    let mut big_spans: Vec<(std::sync::Arc<crate::shadow::Shadow>, Vec<(usize, usize)>)> = Vec::new();
    #[cfg(feature = "diagnostics")]
    let mut exact: Vec<(usize, usize)> = Vec::new();
    for step in steps {
        match step {
            Step::Refresh(shadow, from, len) => {
                let to = *from + *len;
                #[cfg(feature = "diagnostics")]
                if shadow.asked_ahead() {
                    match exact.last_mut() {
                        Some(r) if *from <= r.1 && r.0 <= to => (r.0, r.1) = (r.0.min(*from), r.1.max(to)),
                        _ => exact.push((*from, to)),
                    }
                }
                let key = std::sync::Arc::as_ptr(shadow) as usize;
                let wi = if whole.get(whole_last).is_some_and(|w| std::sync::Arc::as_ptr(&w.0) as usize == key) {
                    whole_last
                } else {
                    *whole_at.entry(key).or_insert_with(|| {
                        whole.push((shadow.clone(), usize::MAX, 0));
                        whole.len() - 1
                    })
                };
                whole_last = wi;
                let w = &mut whole[wi];
                (w.1, w.2) = (w.1.min(*from), w.2.max(to));
                add_big_span(&mut big_spans, shadow, *from, to);

                let ci = if copies.get(copies_last).is_some_and(|c| c.0 == key) {
                    copies_last
                } else {
                    *copies_at.entry(key).or_insert_with(|| {
                        copies.push((key, usize::MAX, 0, false));
                        copies.len() - 1
                    })
                };
                copies_last = ci;
                let c = &mut copies[ci];
                if !c.3 {
                    (c.1, c.2) = (c.1.min(*from), c.2.max(to));
                }
            }
            Step::GpuWrite(shadow, ..) => {
                let key = std::sync::Arc::as_ptr(shadow) as usize;
                if write_shadows_at.insert(key, ()).is_none() {
                    write_shadows.push(shadow.clone());
                }
                let ci = if copies.get(copies_last).is_some_and(|c| c.0 == key) {
                    copies_last
                } else {
                    *copies_at.entry(key).or_insert_with(|| {
                        copies.push((key, usize::MAX, 0, false));
                        copies.len() - 1
                    })
                };
                copies_last = ci;
                copies[ci].3 = true;
            }
            Step::Placed(p) => {
                let key = std::sync::Arc::as_ptr(&p.shadow) as usize;
                if write_shadows_at.insert(key, ()).is_none() {
                    write_shadows.push(p.shadow.clone());
                }
            }
            Step::Texture(upload) if textures => {
                staged.push(upload.staging.clone());
            }
            _ => {}
        }
    }
    ListFront {
        copies,
        whole,
        write_shadows,
        given: Vec::new(),
        textures: staged,
        big_spans,
        #[cfg(feature = "diagnostics")]
        exact,
    }
}

/// Per copy the span of everything `fronts` refresh, in the order of the
/// copies' first refreshes: what going over all the lists' steps found
/// before (the asking's ranges, the copies under flights' writes).
pub(super) fn join_whole(fronts: &[ListFront]) -> Vec<(&std::sync::Arc<crate::shadow::Shadow>, usize, usize)> {
    let whole_most: usize = fronts.iter().map(|f| f.whole.len()).sum();
    let given_arcs: usize = fronts.iter().map(|f| f.given.len()).sum();
    let given_most: usize = fronts.iter().flat_map(|f| f.given.iter()).map(|g| g.len()).sum();
    let map_cap = if given_arcs > 1 { whole_most + given_most } else { whole_most };
    let mut at: ByCopy<usize> = ByCopy::with_capacity_and_hasher(map_cap, Default::default());
    let mut out: Vec<(&std::sync::Arc<crate::shadow::Shadow>, usize, usize)> = Vec::with_capacity(whole_most + given_most);
    for front in fronts {
        for (shadow, from, to) in &front.whole {
            match at.entry(std::sync::Arc::as_ptr(shadow) as usize) {
                std::collections::hash_map::Entry::Occupied(i) => {
                    let s = &mut out[*i.get()];
                    (s.1, s.2) = (s.1.min(*from), s.2.max(*to));
                }
                std::collections::hash_map::Entry::Vacant(v) => {
                    v.insert(out.len());
                    out.push((shadow, *from, *to));
                }
            }
        }
    }
    if given_arcs == 1 {
        // Single detached heap sweep (`aside::given` guarantees unique `Shadow`
        // pointers per sweep): probe the small L1-resident `at` map read-only
        // without inserting ~4,500 keys.
        if let Some(g) = fronts.iter().flat_map(|f| f.given.iter()).next() {
            for (shadow, from, to) in g.iter() {
                let (from, to) = (*from as usize, *to as usize);
                if let Some(&idx) = at.get(&(std::sync::Arc::as_ptr(shadow) as usize)) {
                    let s = &mut out[idx];
                    (s.1, s.2) = (s.1.min(from), s.2.max(to));
                } else {
                    out.push((shadow, from, to));
                }
            }
        }
    } else if given_arcs > 1 {
        for front in fronts {
            for g in &front.given {
                for (shadow, from, to) in g.iter() {
                    let (from, to) = (*from as usize, *to as usize);
                    match at.entry(std::sync::Arc::as_ptr(shadow) as usize) {
                        std::collections::hash_map::Entry::Occupied(i) => {
                            let s = &mut out[*i.get()];
                            (s.1, s.2) = (s.1.min(from), s.2.max(to));
                        }
                        std::collections::hash_map::Entry::Vacant(v) => {
                            v.insert(out.len());
                            out.push((shadow, from, to));
                        }
                    }
                }
            }
        }
    }
    out
}

/// Builds the write-watch ask ranges across `fronts`, keeping up to `8` disjoint
/// sub-spans (merging gaps `<= 512 KiB`) for `>= 16 MiB` shadows and filtering out
/// GPU-only synced sub-ranges so `ZwGetWriteWatch` avoids giant 174-256 MiB hulls.
pub(super) fn join_ask_ranges(fronts: &[ListFront]) -> Vec<(usize, usize)> {
    let whole = join_whole(fronts);
    join_ask_ranges_with_whole(fronts, &whole)
}

/// [`join_ask_ranges`] reusing a precomputed [`join_whole`] slice.
pub(super) fn join_ask_ranges_with_whole(
    fronts: &[ListFront],
    whole: &[(&std::sync::Arc<crate::shadow::Shadow>, usize, usize)],
) -> Vec<(usize, usize)> {
    let mut big: Vec<(usize, Vec<(usize, usize)>)> = Vec::new();
    for front in fronts {
        for (shadow, spans) in &front.big_spans {
            if !shadow.asked_ahead() {
                continue;
            }
            let key = std::sync::Arc::as_ptr(shadow) as usize;
            let dst = if let Some((_, d)) = big.iter_mut().find(|(k, _)| *k == key) {
                d
            } else {
                big.push((key, Vec::new()));
                &mut big.last_mut().unwrap().1
            };
            for &(from, to) in spans {
                merge_big_span(dst, from, to);
            }
        }
        for g in &front.given {
            for (shadow, from, to) in g.iter() {
                if shadow.span().1 < BIG_SPAN_SHADOW_MIN || !shadow.asked_ahead() {
                    continue;
                }
                let key = std::sync::Arc::as_ptr(shadow) as usize;
                let dst = if let Some((_, d)) = big.iter_mut().find(|(k, _)| *k == key) {
                    d
                } else {
                    big.push((key, Vec::new()));
                    &mut big.last_mut().unwrap().1
                };
                merge_big_span(dst, *from as usize, *to as usize);
            }
        }
    }
    let mut ranges = Vec::with_capacity(whole.len() + big.len() * 4);
    for &(shadow, from, to) in whole {
        if !shadow.asked_ahead() {
            continue;
        }
        if shadow.span().1 >= BIG_SPAN_SHADOW_MIN
            && let Some((_, spans)) = big
                .iter()
                .find(|(k, _)| *k == std::sync::Arc::as_ptr(shadow) as usize)
            && !spans.is_empty()
        {
            for &(sf, st) in spans {
                if !crate::recomp_mem::is_gpu_only_range_synced(sf as u64, (st - sf) as u64) {
                    ranges.push((sf, st));
                }
            }
            continue;
        }
        if !crate::recomp_mem::is_gpu_only_range_synced(from as u64, (to - from) as u64) {
            ranges.push((from, to));
        }
    }
    ranges
}

/// Fold submission lists per copy on helper threads while waiting for flights
/// and asking write watch whenever `refresh_front()` is active.
pub(super) fn plan_ahead() -> bool {
    refresh_front()
}

/// Since the last frame-rate line ([`plan_ahead`]): submissions planned
/// ahead, lists folded beside, folds made where taken (the list's lock was
/// held, its steps changed, or it was our own list), nanoseconds waited for
/// the folds beside.
pub(super) static PLANNED: [std::sync::atomic::AtomicU64; 4] = [const { std::sync::atomic::AtomicU64::new(0) }; 4];

/// A list's steps as they were folded: how many, and where they lay.
pub(super) fn steps_mark(steps: &[Step]) -> (usize, usize) {
    (steps.len(), steps.as_ptr() as usize)
}

/// The folds of a submission's lists made beside ([`plan_ahead`]).
pub(super) struct Plan {
    /// The lists, by address.
    lists: Vec<usize>,
    folds: std::sync::Arc<Vec<std::sync::Mutex<Option<(ListFront, (usize, usize))>>>>,
    /// The jobs: waited for before the lists may go (on drop at the latest).
    spawned: Option<crate::shadow::Spawned>,
}

impl Plan {
    /// Begins folding dirty `runs` beside, the longest first. Lists whose
    /// incremental [`FrontAcc`] is clean are taken directly in [`Plan::take`]
    /// without waking worker threads.
    pub(super) fn start(runs: &[&HostList]) -> Plan {
        let lists: Vec<usize> = runs.iter().map(|&l| std::ptr::from_ref(l) as usize).collect();
        let folds: std::sync::Arc<Vec<std::sync::Mutex<Option<(ListFront, (usize, usize))>>>> =
            std::sync::Arc::new((0..runs.len()).map(|_| std::sync::Mutex::new(None)).collect());
        let dirty_lens: Vec<usize> = runs
            .iter()
            .map(|l| {
                let d = l.deferred_read();
                if d.front.dirty { d.copies.len() } else { 0 }
            })
            .collect();
        if dirty_lens.iter().sum::<usize>() < WIDE_PLAN_STEPS {
            return Plan { lists, folds, spawned: None };
        }
        PLANNED[0].fetch_add(1, Ordering::Relaxed);
        let mut order: Vec<usize> = (0..runs.len()).filter(|&n| dirty_lens[n] > 0).collect();
        order.sort_by_key(|&n| std::cmp::Reverse(dirty_lens[n]));
        let textures = wide_textures();
        let jobs: Vec<crate::shadow::Job> = order
            .into_iter()
            .map(|n| {
                let (list, folds) = (lists[n], folds.clone());
                Box::new(move || {
                    // SAFETY: the list outlives the plan, which waits for its
                    // jobs before it is dropped ([`crate::shadow::Spawned`]).
                    let list = unsafe { &*(list as *const HostList) };
                    // Never waits for a list's lock: the submitting thread
                    // may hold a write lock while it does jobs of the queue,
                    // while readers (`blocked_by`, `card_steps`) share `try_read`.
                    let Ok(deferred) = list.deferred.try_read() else {
                        return;
                    };
                    let fold = (
                        deferred.front.to_front(&deferred.copies, &deferred.given, textures),
                        steps_mark(&deferred.copies),
                    );
                    drop(deferred);
                    *folds[n].lock().unwrap_or_else(|e| e.into_inner()) = Some(fold);
                }) as crate::shadow::Job
            })
            .collect();
        Plan { lists, folds, spawned: Some(crate::shadow::wide_spawn(jobs)) }
    }

    /// The folds of `runs` (those planned, after one more of ours at most),
    /// in order: waited for, and made here where there is none or the list's
    /// steps changed since.
    pub(super) fn take(&mut self, runs: &[&HostList]) -> Vec<ListFront> {
        if let Some(spawned) = self.spawned.take() {
            let waiting = std::time::Instant::now();
            spawned.wait();
            PLANNED[3].fetch_add(waiting.elapsed().as_nanos() as u64, Ordering::Relaxed);
        }
        let textures = wide_textures();
        let ours = runs.len().saturating_sub(self.lists.len());
        let mut out = Vec::with_capacity(runs.len());
        for (n, list) in runs.iter().enumerate() {
            let deferred = list.deferred_read();
            let planned = n
                .checked_sub(ours)
                .filter(|&k| self.lists.get(k) == Some(&(std::ptr::from_ref(*list) as usize)))
                .and_then(|k| self.folds[k].lock().unwrap_or_else(|e| e.into_inner()).take())
                .filter(|(_, mark)| *mark == steps_mark(&deferred.copies));
            match planned {
                Some((fold, _)) => {
                    PLANNED[1].fetch_add(1, Ordering::Relaxed);
                    out.push(fold);
                }
                None => {
                    if self.lists.len() >= 2 && deferred.front.dirty {
                        PLANNED[2].fetch_add(1, Ordering::Relaxed);
                    }
                    out.push(deferred.front.to_front(&deferred.copies, &deferred.given, textures));
                }
            }
        }
        out
    }
}

/// Touches of one list, per copy in the order of their first touch: the span
/// of its refreshes before its first write, and whether it is written.
#[cfg(test)]
fn fold_touches(touches: impl Iterator<Item = Touch>) -> Vec<(usize, usize, usize, bool)> {
    let mut at: ByCopy<usize> = ByCopy::default();
    let mut copies: Vec<(usize, usize, usize, bool)> = Vec::new();
    let mut last = usize::MAX;
    for touch in touches {
        let (key, range) = match touch {
            Touch::Refresh(key, from, to) => (key, Some((from, to))),
            Touch::Write(key) => (key, None),
            _ => continue,
        };
        // (Most come several times on end.)
        let i = if copies.get(last).is_some_and(|c| c.0 == key) {
            last
        } else {
            *at.entry(key).or_insert_with(|| {
                copies.push((key, usize::MAX, 0, false));
                copies.len() - 1
            })
        };
        last = i;
        let c = &mut copies[i];
        match range {
            Some((from, to)) if !c.3 => (c.1, c.2) = (c.1.min(from), c.2.max(to)),
            Some(_) => {}
            None => c.3 = true,
        }
    }
    copies
}

/// [`front_spans`] of the lists whose parts are `lists` ([`fold_touches`]), a
/// new part of the submission beginning at each of `parts`: the same spans,
/// in the same order (`front_tests`).
fn join_keys<'a>(lists: impl Iterator<Item = &'a [(usize, usize, usize, bool)]>, parts: &[usize]) -> Vec<(usize, usize, usize)> {
    let lists: Vec<&[(usize, usize, usize, bool)]> = lists.collect();
    // (As many copies as the longest list has, at least.)
    let room = lists.iter().map(|l| l.len()).max().unwrap_or(0);
    let mut at: ByCopy<usize> = ByCopy::with_capacity_and_hasher(room, Default::default());
    let mut spans: Vec<(usize, usize, usize)> = Vec::with_capacity(room);
    let mut given: Vec<u32> = Vec::with_capacity(room);
    let mut part = 1;
    for (n, copies) in lists.into_iter().enumerate() {
        if parts.contains(&n) {
            part += 1;
        }
        for &(key, from, to, written) in copies {
            let i = *at.entry(key).or_insert_with(|| {
                spans.push((key, usize::MAX, 0));
                given.push(0);
                spans.len() - 1
            });
            // What the list refreshes before it writes the copy counts unless
            // an earlier list of this part gave the copy to shaders.
            if given[i] != part && from < to {
                (spans[i].1, spans[i].2) = (spans[i].1.min(from), spans[i].2.max(to));
            }
            if written {
                given[i] = part;
            }
        }
    }
    spans.retain(|s| s.1 < s.2);
    spans
}

/// Joined front-refresh spans across `fronts` (with part boundaries `parts`),
/// keeping a single detached [`aside::given`] sweep borrowed as
/// `Some((given, skipped))` instead of cloning and hashing all ~4,500 entries.
/// Every index in `skipped` (strictly ascending) was either already merged
/// into the returned `Vec`, blocked by an earlier write in the same part, or
/// empty (`from >= to`).
pub(super) fn join_fronts_split(
    fronts: &[ListFront],
    parts: &[usize],
) -> (
    Vec<(std::sync::Arc<crate::shadow::Shadow>, usize, usize)>,
    Option<(std::sync::Arc<Vec<aside::Refresh>>, Vec<usize>)>,
) {
    let given_arcs: usize = fronts.iter().map(|f| f.given.len()).sum();
    let whole_most: usize = fronts.iter().map(|f| f.whole.len()).sum();
    let copies_room = fronts.iter().map(|f| f.copies.len()).max().unwrap_or(0);

    if given_arcs == 0 {
        let mut shadows: ByCopy<std::sync::Arc<crate::shadow::Shadow>> =
            ByCopy::with_capacity_and_hasher(whole_most, Default::default());
        for front in fronts {
            for (shadow, ..) in &front.whole {
                shadows.entry(std::sync::Arc::as_ptr(shadow) as usize).or_insert_with(|| shadow.clone());
            }
        }
        let spans = join_keys(fronts.iter().map(|f| f.copies.as_slice()), parts);
        let mut out = Vec::with_capacity(spans.len());
        out.extend(spans.into_iter().filter_map(|(key, from, to)| Some((shadows.remove(&key)?, from, to))));
        return (out, None);
    }

    if given_arcs == 1 {
        let mut shadows: ByCopy<std::sync::Arc<crate::shadow::Shadow>> =
            ByCopy::with_capacity_and_hasher(whole_most, Default::default());
        for front in fronts {
            for (shadow, ..) in &front.whole {
                shadows.entry(std::sync::Arc::as_ptr(shadow) as usize).or_insert_with(|| shadow.clone());
            }
        }
        let mut at: ByCopy<usize> = ByCopy::with_capacity_and_hasher(copies_room, Default::default());
        let mut spans: Vec<(usize, usize, usize)> = Vec::with_capacity(copies_room);
        let mut written_part: Vec<u32> = Vec::with_capacity(copies_room);
        let mut part = 1u32;
        let mut given_arc: Option<&std::sync::Arc<Vec<aside::Refresh>>> = None;
        let mut written_before_gi: Vec<bool> = Vec::new();
        for (n, front) in fronts.iter().enumerate() {
            if parts.contains(&n) {
                part += 1;
            }
            if let Some(g) = front.given.first() {
                given_arc = Some(g);
                written_before_gi = written_part.iter().map(|&wp| wp == part).collect();
            }
            for &(key, from, to, written) in &front.copies {
                let i = *at.entry(key).or_insert_with(|| {
                    spans.push((key, usize::MAX, 0));
                    written_part.push(0);
                    spans.len() - 1
                });
                if written_part[i] != part && from < to {
                    (spans[i].1, spans[i].2) = (spans[i].1.min(from), spans[i].2.max(to));
                }
                if written {
                    written_part[i] = part;
                }
            }
        }
        let mut skipped = Vec::new();
        let pure_given = given_arc.map(|g| {
            for (g_idx, (shadow, from, to)) in g.iter().enumerate() {
                let (from, to) = (*from as usize, *to as usize);
                if from >= to {
                    skipped.push(g_idx);
                    continue;
                }
                let key = std::sync::Arc::as_ptr(shadow) as usize;
                if let Some(&si) = at.get(&key) {
                    skipped.push(g_idx);
                    let blocked = si < written_before_gi.len() && written_before_gi[si];
                    if !blocked {
                        (spans[si].1, spans[si].2) = (spans[si].1.min(from), spans[si].2.max(to));
                        shadows.entry(key).or_insert_with(|| shadow.clone());
                    }
                }
            }
            (g.clone(), skipped)
        });
        spans.retain(|s| s.1 < s.2);
        let mut out = Vec::with_capacity(spans.len());
        out.extend(spans.into_iter().filter_map(|(key, from, to)| Some((shadows.remove(&key)?, from, to))));
        return (out, pure_given);
    }

    // Multiple detached `given` sweeps across joined lists: merge everything
    // in list/part order.
    let given_most: usize = fronts.iter().flat_map(|f| f.given.iter()).map(|g| g.len()).sum();
    let room = copies_room + given_most;
    let mut shadows: ByCopy<std::sync::Arc<crate::shadow::Shadow>> =
        ByCopy::with_capacity_and_hasher(whole_most + given_most, Default::default());
    for front in fronts {
        for (shadow, ..) in &front.whole {
            shadows.entry(std::sync::Arc::as_ptr(shadow) as usize).or_insert_with(|| shadow.clone());
        }
    }
    let mut at: ByCopy<usize> = ByCopy::with_capacity_and_hasher(room, Default::default());
    let mut spans: Vec<(usize, usize, usize)> = Vec::with_capacity(room);
    let mut written_part: Vec<u32> = Vec::with_capacity(room);
    let mut part = 1u32;
    for (n, front) in fronts.iter().enumerate() {
        if parts.contains(&n) {
            part += 1;
        }
        for g in &front.given {
            for (shadow, from, to) in g.iter() {
                let (from, to) = (*from as usize, *to as usize);
                if from >= to {
                    continue;
                }
                let key = std::sync::Arc::as_ptr(shadow) as usize;
                let i = *at.entry(key).or_insert_with(|| {
                    spans.push((key, usize::MAX, 0));
                    written_part.push(0);
                    spans.len() - 1
                });
                if written_part[i] != part {
                    (spans[i].1, spans[i].2) = (spans[i].1.min(from), spans[i].2.max(to));
                    shadows.entry(key).or_insert_with(|| shadow.clone());
                }
            }
        }
        for &(key, from, to, written) in &front.copies {
            let i = *at.entry(key).or_insert_with(|| {
                spans.push((key, usize::MAX, 0));
                written_part.push(0);
                spans.len() - 1
            });
            if written_part[i] != part && from < to {
                (spans[i].1, spans[i].2) = (spans[i].1.min(from), spans[i].2.max(to));
            }
            if written {
                written_part[i] = part;
            }
        }
    }
    spans.retain(|s| s.1 < s.2);
    let mut out = Vec::with_capacity(spans.len());
    out.extend(spans.into_iter().filter_map(|(key, from, to)| Some((shadows.remove(&key)?, from, to))));
    (out, None)
}

/// [`join_keys`] of the lists' parts, with their copies.
pub(super) fn join_fronts(fronts: &[ListFront], parts: &[usize]) -> Vec<(std::sync::Arc<crate::shadow::Shadow>, usize, usize)> {
    let (mut out, pure_given) = join_fronts_split(fronts, parts);
    if let Some((given, skipped)) = pure_given {
        out.reserve(given.len().saturating_sub(skipped.len()));
        let mut sk = 0usize;
        for (i, (shadow, from, to)) in given.iter().enumerate() {
            if skipped.get(sk) == Some(&i) {
                sk += 1;
                continue;
            }
            out.push((shadow.clone(), *from as usize, *to as usize));
        }
    }
    out
}

#[cfg(test)]
mod front_tests {
    use super::{Touch, fold_touches, front_spans, join_keys};

    /// Random submissions of lists (refreshes and shaders' writes of a few
    /// copies, new parts now and then): each list folded on its own and the
    /// folds joined in order give what the whole submission's touches give,
    /// span for span, in the same order (renderer port #6's planning).
    #[test]
    fn lists_folded_apart_and_joined_give_the_submissions_spans() {
        let mut seed = 0x9e37_79b9_u64;
        let mut next = |n: usize| {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (seed >> 33) as usize % n
        };
        for _ in 0..3000 {
            let lists = 1 + next(8);
            let copies = 1 + next(6);
            let mut parts = Vec::new();
            let mut whole: Vec<Touch> = Vec::new();
            let mut folds = Vec::new();
            for n in 0..lists {
                if n > 0 && next(4) == 0 {
                    parts.push(n);
                    whole.push(Touch::Part);
                }
                let mut mine: Vec<Touch> = Vec::new();
                for _ in 0..next(12) {
                    let key = 0x1000 * (1 + next(copies));
                    if next(5) == 0 {
                        mine.push(Touch::Write(key));
                        whole.push(Touch::Write(key));
                    } else {
                        let from = next(100);
                        let to = from + 1 + next(50);
                        mine.push(Touch::Refresh(key, from, to));
                        whole.push(Touch::Refresh(key, from, to));
                    }
                }
                folds.push(fold_touches(mine.into_iter()));
            }
            let want = front_spans(whole.into_iter());
            let got = join_keys(folds.iter().map(|f| f.as_slice()), &parts);
            assert_eq!(got, want, "parts {parts:?}");
        }
    }

    /// Random submissions with 0, 1, or 2+ detached `given` sweeps: `join_whole`
    /// and `join_fronts_split` match splicing `given` in front of each list's
    /// steps, including writes in earlier lists of the same part, later parts,
    /// write-only copies, and collisions.
    #[test]
    fn detached_given_matches_spliced_front_and_whole() {
        use std::collections::BTreeMap;
        use std::sync::Arc;

        let mut backing = vec![0u8; 64 * 16];
        let shadows: Vec<Arc<crate::shadow::Shadow>> = (0..16)
            .map(|i| {
                // SAFETY: disjoint 64-byte slices inside `backing`.
                let ptr = unsafe { backing.as_mut_ptr().add(i * 64) };
                crate::shadow::Shadow::unbacked((0x1000 * (i + 1)) as u64, ptr, 64, false)
            })
            .collect();

        let mut seed = 0x517c_c1b7_2722_0a95_u64;
        let mut next = |n: usize| {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (seed >> 33) as usize % n
        };

        for _ in 0..1000 {
            let lists = 1 + next(6);
            let mut parts = Vec::new();
            let mut fronts = Vec::new();
            let mut spliced_touches: Vec<Touch> = Vec::new();
            let mut spliced_whole: BTreeMap<usize, (usize, usize)> = BTreeMap::new();
            let given_mode = next(3); // 0, 1, or 2 detached sweeps
            let g_list_a = next(lists);
            let g_list_b = next(lists);

            for n in 0..lists {
                if n > 0 && next(3) == 0 {
                    parts.push(n);
                    spliced_touches.push(Touch::Part);
                }
                let mut given = Vec::new();
                let make_given = (given_mode == 1 && n == g_list_a)
                    || (given_mode == 2 && (n == g_list_a || n == g_list_b));
                if make_given {
                    // Unique shadows per `given` sweep, matching `aside::given`.
                    let mut sweep: Vec<super::aside::Refresh> = Vec::new();
                    for s in &shadows {
                        if next(3) == 0 {
                            let from = next(40);
                            let len = next(20); // allow 0-len edge case
                            let to = from + len;
                            let base = s.span().0 as usize;
                            let key = Arc::as_ptr(s) as usize;
                            sweep.push((s.clone(), (base + from) as u64, (base + to) as u64));
                            if from < to {
                                spliced_touches.push(Touch::Refresh(key, base + from, base + to));
                            }
                            spliced_whole
                                .entry(key)
                                .and_modify(|e| (e.0, e.1) = (e.0.min(base + from), e.1.max(base + to)))
                                .or_insert((base + from, base + to));
                        }
                    }
                    if !sweep.is_empty() {
                        given.push(Arc::new(sweep));
                    }
                }
                let mut acc = super::FrontAcc::default();
                for _ in 0..next(10) {
                    let s = &shadows[next(shadows.len())];
                    let base = s.span().0 as usize;
                    let key = Arc::as_ptr(s) as usize;
                    if next(4) == 0 {
                        acc.on_gpu_write(s);
                        spliced_touches.push(Touch::Write(key));
                    } else {
                        let from = next(40);
                        let len = 1 + next(20);
                        acc.on_refresh(s, base + from, len);
                        spliced_touches.push(Touch::Refresh(key, base + from, base + from + len));
                        spliced_whole
                            .entry(key)
                            .and_modify(|e| (e.0, e.1) = (e.0.min(base + from), e.1.max(base + from + len)))
                            .or_insert((base + from, base + from + len));
                    }
                }
                fronts.push(acc.to_front(&[], &given, false));
            }

            // 1. Check `join_whole`
            let got_whole: BTreeMap<usize, (usize, usize)> = super::join_whole(&fronts)
                .into_iter()
                .map(|(s, from, to)| (Arc::as_ptr(s) as usize, (from, to)))
                .collect();
            assert_eq!(got_whole, spliced_whole, "join_whole mismatch (mode={given_mode}, parts={parts:?})");

            // 2. Check `join_fronts_split` (reconstructed) & `join_fronts`
            let want_front: BTreeMap<usize, (usize, usize)> = front_spans(spliced_touches.into_iter())
                .into_iter()
                .map(|(k, f, t)| (k, (f, t)))
                .collect();
            let (small, pure) = super::join_fronts_split(&fronts, &parts);
            let mut got_front: BTreeMap<usize, (usize, usize)> = BTreeMap::new();
            for (s, f, t) in &small {
                assert!(got_front.insert(Arc::as_ptr(s) as usize, (*f, *t)).is_none(), "dup in small");
            }
            if let Some((g, skipped)) = &pure {
                assert!(skipped.windows(2).all(|w| w[0] < w[1]), "skipped must be strictly ascending");
                let mut sk = 0usize;
                for (i, (s, f, t)) in g.iter().enumerate() {
                    if skipped.get(sk) == Some(&i) {
                        sk += 1;
                        continue;
                    }
                    assert!(
                        got_front
                            .insert(Arc::as_ptr(s) as usize, (*f as usize, *t as usize))
                            .is_none(),
                        "dup between small and pure_given"
                    );
                }
            }
            assert_eq!(got_front, want_front, "join_fronts_split mismatch (mode={given_mode}, parts={parts:?})");
            let joined: BTreeMap<usize, (usize, usize)> = super::join_fronts(&fronts, &parts)
                .into_iter()
                .map(|(s, f, t)| (Arc::as_ptr(&s) as usize, (f, t)))
                .collect();
            assert_eq!(joined, want_front);
        }
    }

    #[test]
    fn merge_big_span_preserves_up_to_8_disjoint_and_collapses_at_9() {
        let mut spans = Vec::new();
        let mib = 1 << 20;
        // Two spans within 512 KiB merge into one.
        super::merge_big_span(&mut spans, 0x1000, 0x2000);
        super::merge_big_span(&mut spans, 0x2000 + (256 << 10), 0x3000 + (256 << 10));
        assert_eq!(spans.len(), 1);
        assert_eq!(spans[0], (0x1000, 0x3000 + (256 << 10)));

        // Eight islands spaced > 512 KiB apart stay separate.
        spans.clear();
        for i in 0..8usize {
            let base = i * 4 * mib;
            super::merge_big_span(&mut spans, base, base + 4096);
        }
        assert_eq!(spans.len(), 8);

        // A 9th disjoint island collapses to `[min, max]`.
        super::merge_big_span(&mut spans, 8 * 4 * mib, 8 * 4 * mib + 4096);
        assert_eq!(spans, vec![(0, 8 * 4 * mib + 4096)]);
    }
}
