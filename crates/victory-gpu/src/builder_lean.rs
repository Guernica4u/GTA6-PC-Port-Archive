//! `VICTORY_HW_RT_LEAN_BUILDER=1` (off by default; only with
//! `VICTORY_HW_RT=1`): the title's structure builder runs on the card only
//! for the requests whose result the title reads.
//!
//! With hardware ray tracing every traversal loop is lifted to a ray query
//! on the host's own structures ([`crate::hwrt`]), and those are built from
//! the title's inputs: nothing of ours reads what the title's builder
//! writes. The title reads one thing of it: the compacted size a build is
//! asked for (a postbuild description), which is the node count of the tree
//! that build made, read back a frame or two later to size the copy the
//! structure is compacted into. No other program can give that number.
//!
//! So each request of a tapped call (`victory-hle`'s `xboxbvh`) is one of:
//!
//! - **kept**: a bottom-level build that asks a postbuild size. The builder
//!   records and runs it as ever, and its destination holds a real console
//!   structure. A copy whose source is such a structure is kept too (the
//!   title's compacted copy is as real as on the console).
//! - **skipped**: every other build, update, top-level build, rehydrate and
//!   copy. The title's export is still called (its checks, its result and
//!   whatever it keeps on the CPU stay its own), between two marks in the
//!   list ([`skipping`]): the builder's dispatches recorded between them are
//!   dropped when the list is translated, before anything is bound.
//! - **lost**: a request that asks a size and cannot be kept (a top-level
//!   build, or an update of a structure no kept build made: its stages
//!   would read what was never written, and they compute where they store
//!   from what they read). Skipped, counted and said loudly: the title reads
//!   a size nothing wrote. None is expected; a run must show 0.
//!
//! The builder's stages run all or none (`crate::pipeline`): whole calls are
//! kept or skipped, never single stages, and a kept stage reads only what a
//! kept one wrote ([`Lean::real`]).

use std::collections::HashSet;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

use crate::hwrt::XboxBuildDesc;
use crate::object::This;

/// Whether the switch is on (and hardware ray tracing with it).
pub fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let asked = std::env::var_os("VICTORY_HW_RT_LEAN_BUILDER").is_some_and(|v| v == "1");
        if asked && !crate::hwrt::requested() {
            tracing::error!(
                "VICTORY_HW_RT_LEAN_BUILDER=1 without VICTORY_HW_RT=1: ignored (the software walks read every \
                 structure the title's builder makes)"
            );
            return false;
        }
        if asked {
            tracing::info!(
                "VICTORY_HW_RT_LEAN_BUILDER=1: the title's structure builder runs on the card only for builds that \
                 ask a postbuild size, and for copies of those"
            );
        }
        asked
    })
}

/// Console `PERFORM_UPDATE`.
const PERFORM_UPDATE: u32 = 0x20;

/// What the choice for one build request depends on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Request {
    pub dest: u64,
    /// The structure an update reads (its own destination when the title
    /// names none).
    pub source: u64,
    pub is_tlas: bool,
    pub is_update: bool,
    /// It carries postbuild descriptions: the title reads a size of it.
    pub asks: bool,
}

impl Request {
    /// The request of `d`, which `asks` a postbuild size or not.
    pub fn of(d: &XboxBuildDesc, asks: bool) -> Self {
        Request {
            dest: d.dest_va,
            source: if d.source_va != 0 { d.source_va } else { d.dest_va },
            is_tlas: d.inputs.kind == 0,
            is_update: d.inputs.flags & PERFORM_UPDATE != 0,
            asks,
        }
    }
}

/// Requests `start..start + len` of a call, all kept or all skipped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Run {
    pub start: usize,
    pub len: usize,
    pub keep: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Verdict {
    Keep,
    Skip,
    Lost,
}

/// The addresses that hold a structure the title's builder really wrote,
/// as the title's calls came.
#[derive(Default)]
struct Lean {
    real: HashSet<u64>,
}

impl Lean {
    fn verdict(&self, r: Request) -> Verdict {
        if !r.asks {
            Verdict::Skip
        } else if r.is_tlas || (r.is_update && !self.real.contains(&r.source)) {
            Verdict::Lost
        } else {
            Verdict::Keep
        }
    }

    /// One build request, in the title's order: its verdict, and what its
    /// destination holds after it.
    fn build(&mut self, r: Request) -> Verdict {
        let v = self.verdict(r);
        if v == Verdict::Keep {
            self.real.insert(r.dest);
        } else if !(r.is_update && r.source == r.dest) {
            // A skipped build gives the address to a structure nothing
            // wrote: whatever was there is the title's no more. (A skipped
            // update in place leaves the structure it would have refitted.)
            self.real.remove(&r.dest);
        }
        v
    }

    /// The requests of one call as runs to keep or skip, in their order,
    /// and how many were lost.
    fn plan(&mut self, requests: &[Request]) -> (Vec<Run>, u64) {
        let mut runs: Vec<Run> = Vec::new();
        let mut lost = 0;
        for (i, &r) in requests.iter().enumerate() {
            let v = self.build(r);
            lost += u64::from(v == Verdict::Lost);
            let keep = v == Verdict::Keep;
            match runs.last_mut() {
                Some(run) if run.keep == keep => run.len += 1,
                _ => runs.push(Run { start: i, len: 1, keep }),
            }
        }
        (runs, lost)
    }

    /// A copy of the structure at `src` to `dest`: kept if the source is
    /// real, and then the destination is.
    fn copy(&mut self, dest: u64, src: u64) -> bool {
        let keep = self.real.contains(&src);
        if keep {
            self.real.insert(dest);
        } else {
            self.real.remove(&dest);
        }
        keep
    }
}

static LEAN: Mutex<Option<Lean>> = Mutex::new(None);

fn with<R>(f: impl FnOnce(&mut Lean) -> R) -> R {
    f(LEAN.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_default())
}

/// 0 requests kept, 1 builds skipped, 2 updates skipped, 3 top-level builds
/// skipped, 4 rehydrates skipped, 5 copies kept, 6 copies skipped,
/// 7 requests lost, 8 builder dispatches dropped (since the last line),
/// 9 calls the title's export was given in more than one part,
/// 10 dispatches that read title memory by address with the switch on
/// ([`walked`]).
static COUNTS: [AtomicU64; 11] = [const { AtomicU64::new(0) }; 11];

fn count(i: usize, n: u64) {
    COUNTS[i].fetch_add(n, Ordering::Relaxed);
}

/// Count the disjoint runs once, without re-searching them for each request.
fn plan_counts(requests: &[Request], runs: &[Run]) -> [u64; 4] {
    let mut counts = [0; 4];
    for run in runs {
        if run.keep {
            counts[0] += run.len as u64;
        } else {
            for r in &requests[run.start..run.start + run.len] {
                counts[if r.is_tlas { 3 } else if r.is_update { 2 } else { 1 }] += 1;
            }
        }
    }
    counts
}

fn publish_plan_counts(requests: &[Request], runs: &[Run]) {
    if runs.is_empty() {
        return;
    }
    // The usual single kept run needs no request scan or temporary counters.
    if let [run] = runs {
        if run.keep {
            count(0, run.len as u64);
            return;
        }
        if let [r] = requests {
            count(if r.is_tlas { 3 } else if r.is_update { 2 } else { 1 }, 1);
            return;
        }
    }
    for (i, n) in plan_counts(requests, runs).into_iter().enumerate() {
        if n != 0 {
            count(i, n);
        }
    }
}

/// The build requests of one tapped call, in the title's order: the runs
/// to give the title's export, kept or between [`skipping`]'s marks.
pub fn plan(requests: &[Request]) -> Vec<Run> {
    let (runs, lost) = with(|l| l.plan(requests));
    publish_plan_counts(requests, &runs);
    if runs.len() > 1 {
        count(9, 1);
    }
    if lost != 0 {
        count(7, lost);
        static SAID: AtomicU64 = AtomicU64::new(0);
        if SAID.fetch_add(1, Ordering::Relaxed) < 8 {
            let r = requests.iter().find(|r| r.asks).copied();
            tracing::error!(
                lost,
                first = ?r,
                "lean builder: a request asks a postbuild size and cannot be kept (a top-level build, or an update \
                 of a structure no kept build made): skipped, the title reads a size nothing wrote (a bug)"
            );
        }
    }
    runs
}

/// A tapped copy of the structure at `src` to `dest`: whether the title's
/// builder runs it.
pub fn copy(dest: u64, src: u64) -> bool {
    let keep = with(|l| l.copy(dest, src));
    count(if keep { 5 } else { 6 }, 1);
    keep
}

/// Rehydrates of `dests`, skipped: none asks a size (the structures are
/// ready-made on the console).
pub fn rehydrated(dests: impl Iterator<Item = u64>) {
    let n = with(|l| dests.map(|d| l.real.remove(&d)).count());
    count(4, n as u64);
}

/// A structure the title's builder wrote on the CPU at `dest` (its
/// rehydrate with no list): real.
pub fn made_on_cpu(dest: u64) {
    with(|l| l.real.insert(dest));
}

/// Runs `title` (an export of the title's builder recording into `list`)
/// with the builder's dispatches it records dropped: a mark before and one
/// after it in the list's stream, read when the list is translated.
pub fn skipping<R>(list: This, title: impl FnOnce() -> R) -> R {
    crate::list::builder_skip(list, true);
    let result = title();
    crate::list::builder_skip(list, false);
    result
}

/// A builder dispatch dropped between [`skipping`]'s marks.
pub(crate) fn dropped() {
    count(8, 1);
}

/// The counters, with the hardware ray-tracing lines.
pub(crate) fn report(frames: f64) {
    if !on() {
        return;
    }
    let c = |i: usize| COUNTS[i].load(Ordering::Relaxed);
    let dropped = COUNTS[8].swap(0, Ordering::Relaxed) as f64 / frames.max(1.0);
    let real = with(|l| l.real.len());
    tracing::info!(
        "lean builder: requests kept {} (they ask a size), skipped builds {} / updates {} / top-level {} / \
         rehydrates {}, copies kept {} / skipped {}, lost {} (a bug if not 0), dispatches that read title memory \
         by address {} (a picture loss if not 0), calls given in parts {}, real structures {real}; per frame \
         {dropped:.0} builder dispatches dropped",
        c(0),
        c(1),
        c(2),
        c(3),
        c(4),
        c(5),
        c(6),
        c(7),
        c(10),
        c(9),
    );
}

/// `dispatches` read title memory by address over `frames` frames while the
/// switch is on: a program that walks structures the builder no longer
/// makes. Counted for the report line as well as said.
pub(crate) fn walked(dispatches: u64, frames: f64) {
    if on() && dispatches > 0 {
        count(10, dispatches);
        let per_frame = dispatches as f64 / frames.max(1.0);
        tracing::error!(
            per_frame,
            "lean builder: dispatches read title memory by address (a program not lifted walks structures the \
             title's builder is not making: a picture loss; run without VICTORY_HW_RT_LEAN_BUILDER)"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn blas(dest: u64, asks: bool) -> Request {
        Request { dest, source: dest, is_tlas: false, is_update: false, asks }
    }

    fn update(dest: u64, source: u64, asks: bool) -> Request {
        Request { dest, source, is_tlas: false, is_update: true, asks }
    }

    fn tlas(dest: u64, asks: bool) -> Request {
        Request { dest, source: dest, is_tlas: true, is_update: false, asks }
    }

    #[test]
    fn linear_plan_counts_match_the_original_scan() {
        fn check(requests: &[Request], runs: &[Run]) {
            let mut reference = [0u64; 4];
            reference[0] = runs.iter().filter(|r| r.keep).map(|r| r.len as u64).sum();
            for (i, r) in requests.iter().enumerate() {
                if !runs.iter().any(|run| run.keep && (run.start..run.start + run.len).contains(&i)) {
                    reference[if r.is_tlas { 3 } else if r.is_update { 2 } else { 1 }] += 1;
                }
            }
            assert_eq!(plan_counts(requests, runs), reference);
        }
        // Every combination of request category and kept/skipped verdict.
        for len in 0..=6usize {
            for mut mask in 0..6usize.pow(len as u32) {
                let mut requests = Vec::new();
                let mut runs: Vec<Run> = Vec::new();
                for i in 0..len {
                    let v = mask % 6;
                    mask /= 6;
                    let va = i as u64 * 256 + 256;
                    requests.push(match v % 3 {
                        0 => blas(va, true),
                        1 => update(va, va, true),
                        _ => tlas(va, true),
                    });
                    let keep = v >= 3;
                    match runs.last_mut() {
                        Some(run) if run.keep == keep => run.len += 1,
                        _ => runs.push(Run { start: i, len: 1, keep }),
                    }
                }
                check(&requests, &runs);
            }
        }
        let requests: Vec<_> = (0..1024).map(|i| blas((i + 1) * 256, i % 2 == 0)).collect();
        let (runs, _) = Lean::default().plan(&requests);
        check(&requests, &runs);
    }

    fn reference_publish_counts(requests: &[Request], runs: &[Run]) {
        let kept: usize = runs.iter().filter(|r| r.keep).map(|r| r.len).sum();
        count(0, kept as u64);
        for (i, r) in requests.iter().enumerate() {
            if runs.iter().any(|run| run.keep && (run.start..run.start + run.len).contains(&i)) {
                continue;
            }
            count(if r.is_tlas { 3 } else if r.is_update { 2 } else { 1 }, 1);
        }
    }

    #[test]
    #[ignore = "paired release benchmark; run alone"]
    fn lean_diagnostic_counts_paired_bench() {
        use std::{hint::black_box, time::Instant};

        let mut failures = 0;
        for n in [0usize, 1, 8, 64, 256, 1024] {
            for shape in 0..6 {
                if (n == 0 && shape != 0) || (n != 1 && shape >= 4) {
                    continue;
                }
                let requests: Vec<_> = (0..n).map(|i| {
                    let va = (i as u64 + 1) * 256;
                    let keep = match shape {
                        0 => true,
                        1 => false,
                        2 => i % 2 == 0,
                        3 => i / 8 % 2 == 0,
                        _ => false,
                    };
                    if keep {
                        blas(va, true)
                    } else {
                        match (i + if shape >= 4 { shape - 3 } else { 0 }) % 3 {
                            0 => blas(va, false),
                            1 => update(va, va, false),
                            _ => tlas(va, false),
                        }
                    }
                }).collect();
                let (runs, lost) = Lean::default().plan(&requests);
                assert_eq!(lost, 0);
                let mut expected = [0u64; 4];
                for r in &requests {
                    expected[if r.asks { 0 } else if r.is_tlas { 3 } else if r.is_update { 2 } else { 1 }] += 1;
                }
                let reps = (5_000_000 / (n * runs.len() + 1)).clamp(32, 65_536);
                let snapshot = || std::array::from_fn::<u64, 4, _>(|i| COUNTS[i].load(Ordering::Relaxed));
                let measure = |f: fn(&[Request], &[Run])| {
                    let f = black_box(f);
                    let before = snapshot();
                    let t = Instant::now();
                    for _ in 0..reps {
                        f(black_box(&requests), black_box(&runs));
                    }
                    let ns = t.elapsed().as_nanos() as f64 / reps as f64;
                    let after = snapshot();
                    for i in 0..4 {
                        assert_eq!(after[i].wrapping_sub(before[i]), expected[i] * reps as u64);
                    }
                    ns
                };
                let _ = measure(reference_publish_counts);
                let _ = measure(publish_plan_counts);
                let mut deltas = Vec::new();
                let mut old_times = Vec::new();
                let mut new_times = Vec::new();
                for block in 0..32 {
                    let (a, b, c, d) = if block % 2 == 0 {
                        (measure(reference_publish_counts), measure(publish_plan_counts),
                         measure(publish_plan_counts), measure(reference_publish_counts))
                    } else {
                        let b = measure(publish_plan_counts);
                        let a = measure(reference_publish_counts);
                        let d = measure(reference_publish_counts);
                        let c = measure(publish_plan_counts);
                        (a, b, c, d)
                    };
                    let old = (a + d) * 0.5;
                    let new = (b + c) * 0.5;
                    old_times.push(old);
                    new_times.push(new);
                    deltas.push((new / old - 1.0) * 100.0);
                }
                let median = |v: &mut Vec<f64>| {
                    v.sort_by(f64::total_cmp);
                    (v[15] + v[16]) * 0.5
                };
                let delta = median(&mut deltas);
                println!("lean_counts n={n} shape={shape} old={:.3}ns new={:.3}ns paired={delta:+.6}% wins={}/32",
                    median(&mut old_times), median(&mut new_times), deltas.iter().filter(|d| **d < 0.0).count());
                if delta > 0.0 {
                    failures += 1;
                }
            }
        }
        assert_eq!(failures, 0, "positive paired diagnostic medians");
    }

    #[test]
    fn a_request_is_read_from_the_titles_description() {
        // SAFETY: plain data.
        let mut d: XboxBuildDesc = unsafe { std::mem::zeroed() };
        d.dest_va = 0x1000;
        d.inputs.kind = 1;
        d.inputs.flags = 0x2;
        assert_eq!(Request::of(&d, true), blas(0x1000, true));
        // An update names its source, or is in place; a top level is kind 0.
        d.inputs.flags = 0x2 | PERFORM_UPDATE;
        assert_eq!(Request::of(&d, false), update(0x1000, 0x1000, false));
        d.source_va = 0x2000;
        assert_eq!(Request::of(&d, false), update(0x1000, 0x2000, false));
        d.inputs.kind = 0;
        d.inputs.flags = 0;
        d.source_va = 0;
        assert_eq!(Request::of(&d, false), tlas(0x1000, false));
    }

    #[test]
    fn only_builds_that_ask_a_size_are_kept_in_their_order() {
        let mut l = Lean::default();
        let batch = [
            blas(0x100, false),
            blas(0x200, true),
            blas(0x300, true),
            update(0x400, 0x400, false),
            tlas(0x500, false),
            blas(0x600, true),
        ];
        let (runs, lost) = l.plan(&batch);
        assert_eq!(lost, 0);
        assert_eq!(
            runs,
            [
                Run { start: 0, len: 1, keep: false },
                Run { start: 1, len: 2, keep: true },
                Run { start: 3, len: 2, keep: false },
                Run { start: 5, len: 1, keep: true },
            ]
        );
        // Every request is in one run, once.
        assert_eq!(runs.iter().map(|r| r.len).sum::<usize>(), batch.len());
        assert_eq!(l.real, HashSet::from([0x200, 0x300, 0x600]));
        // A call that asks nothing is one skipped run; an empty one, none.
        assert_eq!(l.plan(&[blas(0x700, false), tlas(0x800, false)]).0, [Run { start: 0, len: 2, keep: false }]);
        assert_eq!(l.plan(&[]).0, []);
    }

    #[test]
    fn a_copy_is_kept_only_from_a_structure_a_kept_build_made() {
        let mut l = Lean::default();
        l.plan(&[blas(0x100, true), blas(0x200, false)]);
        // The compacted copy of a kept build is real, and its copies.
        assert!(l.copy(0x900, 0x100));
        assert!(l.copy(0xa00, 0x900));
        // Nothing wrote 0x200: its copy would read garbage.
        assert!(!l.copy(0xb00, 0x200));
        assert!(!l.copy(0xc00, 0xb00));
        // A skipped copy over a real structure ends it.
        assert!(!l.copy(0x900, 0x200));
        assert!(!l.copy(0xd00, 0x900));
    }

    #[test]
    fn a_skipped_build_ends_the_real_structure_at_its_address() {
        let mut l = Lean::default();
        l.plan(&[blas(0x100, true)]);
        // An update in place that asks nothing: skipped, the structure stays.
        assert_eq!(l.plan(&[update(0x100, 0x100, false)]).0, [Run { start: 0, len: 1, keep: false }]);
        assert!(l.copy(0x900, 0x100));
        // A full build at the address that asks nothing: the title's
        // structure there is one nothing wrote.
        l.plan(&[blas(0x100, false)]);
        assert!(!l.copy(0xa00, 0x100));
        // And an update into another address leaves that one unwritten.
        l.plan(&[blas(0x200, true), blas(0x300, true)]);
        l.plan(&[update(0x300, 0x200, false)]);
        assert!(l.copy(0xb00, 0x200));
        assert!(!l.copy(0xc00, 0x300));
    }

    #[test]
    fn a_size_asked_of_what_cannot_be_kept_is_lost_and_skipped() {
        let mut l = Lean::default();
        // A top level; an update of a structure no kept build made.
        let (runs, lost) = l.plan(&[tlas(0x100, true), update(0x200, 0x200, true), update(0x300, 0x250, true)]);
        assert_eq!(lost, 3);
        assert_eq!(runs, [Run { start: 0, len: 3, keep: false }]);
        assert!(l.real.is_empty());
        // An update of a kept build that asks a size is kept.
        let (runs, lost) = l.plan(&[blas(0x400, true), update(0x400, 0x400, true), update(0x500, 0x400, true)]);
        assert_eq!(lost, 0);
        assert_eq!(runs, [Run { start: 0, len: 3, keep: true }]);
        assert_eq!(l.real, HashSet::from([0x400, 0x500]));
    }
}
