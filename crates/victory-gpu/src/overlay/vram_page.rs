//! The F1 VRAM page's data: the card's budget against its use, the
//! categories that use is in, and a short per-frame history for its graph.
//!
//! The drawing lives in [`super::ui`] (`vram_tab`); the aggregation and the
//! ring here are pure (or only read figures the presenter already gathered)
//! so both can be unit-tested without a GPU, a title or egui.
//!
//! Where the numbers come from:
//! - `crate::vram`: the policy's lines (`target_percent`, `room_percent`,
//!   `warn_percent`) — the share of the budget the sweep drains to, the share
//!   new textures are made up to, and the share the HUD warns from;
//! - [`super::ui::Stats`], the per-sample figures the presenter already takes
//!   for the HUD (`host/panel.rs`): the system's count of our use and the
//!   budget it gives the process, the categories the HUD's bar is made of
//!   (`crate::shadow::vram_breakdown` and the texture and render-target
//!   counters), other programs on the adapter, and the PC's memory shared
//!   with the card;
//! - `crate::pipeline::kept`: the pipeline library's file and the shader
//!   containers and translations kept beside the card;
//! - [`process_ram`], from `crate::copystat` in diagnostics builds: the
//!   process's own RAM.
//!
//! Nothing here logs, and the ring is filled only from `overlay::ui::menu`:
//! while the F1 menu is closed the page costs nothing.

use std::collections::VecDeque;

/// How many samples the page's history keeps: one per frame the presenter
/// sampled (about four a second) while the F1 menu was open.
pub(crate) const HISTORY: usize = 120;

/// The categories of the card's use, in table and bar order: what the HUD's
/// bar is made of, then the rest of the system's count.
pub(crate) const SLICES: [&str; 5] = [
    "Render targets",
    "Textures",
    "Host buffers & windows",
    "RT/BVH arenas",
    "Other (driver, swap chain, upscaler)",
];

/// What is kept beside the card rather than in its budget, in table order.
pub(crate) const BESIDE: [&str; 4] = ["Pipeline library", "Shader containers", "Shader translations", "Shared with the card"];

/// One sample of the card's memory and what holds it. Bytes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Snapshot {
    /// The system's count of our use and the budget it gives the process.
    pub(crate) used: u64,
    pub(crate) budget: u64,
    /// Render targets, textures, host buffers and windows, RT/BVH arenas.
    pub(crate) parts: [u64; 4],
    /// The rest of `used` ([`Snapshot::new`]).
    pub(crate) other: u64,
    /// Other programs' use on the adapter and how many of them are listed.
    pub(crate) others: u64,
    pub(crate) others_listed: usize,
    /// What we may reserve and the card's own memory (`None`: not asked for).
    pub(crate) reserved: Option<u64>,
    pub(crate) dedicated: Option<u64>,
    /// The PC's memory shared with the card, in use.
    pub(crate) shared: u64,
    /// The pipeline library's file and the shader containers and translations.
    pub(crate) pipeline_file: u64,
    pub(crate) shader_containers: u64,
    pub(crate) shader_translations: u64,
    /// The overlay's clock when the sample was taken, in milliseconds: what
    /// makes the next sample a new one.
    pub(crate) at_ms: u64,
}

impl Snapshot {
    /// A sample from the system's `used` and `budget`, the categories the HUD
    /// knows (`parts`) and the presenter's own count of the rest
    /// (`reported_other`; `None`: the rest is `used` less `parts`).
    ///
    /// The rest is never negative: categories that add up to more than `used`
    /// (a counter updated between two looks) leave it at zero, and a reported
    /// rest is kept only up to the use it is part of.
    pub(crate) fn new(used: u64, budget: u64, parts: [u64; 4], reported_other: Option<u64>) -> Self {
        let mut sample = Self { used, budget, parts, ..Self::default() };
        sample.other = match reported_other {
            Some(bytes) => bytes.min(used),
            None => used.saturating_sub(sample.attributed()),
        };
        sample
    }

    /// What the categories name, in bytes.
    pub(crate) fn attributed(&self) -> u64 {
        self.parts.iter().fold(0u64, |sum, bytes| sum.saturating_add(*bytes))
    }

    /// The use as a share of the budget, in percent (0 without a budget).
    pub(crate) fn percent(&self) -> f64 {
        if self.budget == 0 { 0.0 } else { self.used as f64 * 100.0 / self.budget as f64 }
    }

    /// Bytes of the budget no memory is counted against.
    pub(crate) fn headroom(&self) -> u64 {
        self.budget.saturating_sub(self.used)
    }

    /// The system's count of our use is past the budget it gave us: the
    /// excess was moved to the PC's memory.
    pub(crate) fn over_budget(&self) -> bool {
        self.budget > 0 && self.used > self.budget
    }

    /// The categories of the card's use, named as [`SLICES`] names them.
    pub(crate) fn slices(&self) -> [(&'static str, u64); 5] {
        [
            (SLICES[0], self.parts[0]),
            (SLICES[1], self.parts[1]),
            (SLICES[2], self.parts[2]),
            (SLICES[3], self.parts[3]),
            (SLICES[4], self.other),
        ]
    }

    /// What is kept beside the card, named as [`BESIDE`] names it.
    pub(crate) fn beside(&self) -> [(&'static str, u64); 4] {
        [
            (BESIDE[0], self.pipeline_file),
            (BESIDE[1], self.shader_containers),
            (BESIDE[2], self.shader_translations),
            (BESIDE[3], self.shared),
        ]
    }
}

/// The sample from the figures the presenter keeps for the HUD
/// ([`super::ui::Stats`]).
pub(crate) fn snapshot(stats: &super::ui::Stats) -> Snapshot {
    let (used, budget) = stats.vram_local.unwrap_or((0, 0));
    let mut sample = Snapshot::new(used, budget, stats.vram_parts, stats.vram_other);
    sample.others = stats.vram_others.as_ref().map_or(0, |(total, _)| *total);
    sample.others_listed = stats.vram_others.as_ref().map_or(0, |(_, top)| top.len());
    sample.reserved = stats.vram_reserved;
    sample.dedicated = stats.vram_dedicated;
    sample.shared = stats.vram_shared.unwrap_or(0);
    let kept = crate::pipeline::kept();
    sample.pipeline_file = kept[4];
    sample.shader_containers = kept[1];
    sample.shader_translations = kept[3];
    sample.at_ms = (stats.now.max(0.0) * 1000.0) as u64;
    sample
}

/// The policy's lines in percent of the budget: the share the sweep drains
/// to, the share new textures are made up to, and the share the HUD warns
/// from.
pub(crate) fn policy() -> (u64, u64, u64) {
    (crate::vram::target_percent(), crate::vram::room_percent(), crate::vram::warn_percent())
}

/// The process's RAM in bytes (working set, private bytes) from
/// `crate::copystat`, in diagnostics builds where that module is built; the
/// page shows no RAM row without it.
pub(crate) fn process_ram() -> Option<(u64, u64)> {
    #[cfg(feature = "diagnostics")]
    {
        Some(crate::copystat::process_memory())
    }
    #[cfg(not(feature = "diagnostics"))]
    {
        None
    }
}

/// One point of the graph: the highest use of the frames in its slice of the
/// ring, so a spike is not averaged away by downsampling.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Bucket {
    pub(crate) used_peak: u64,
    pub(crate) samples: usize,
}

/// The last [`HISTORY`] samples, oldest first.
#[derive(Clone, Debug)]
pub(crate) struct History {
    slots: VecDeque<Snapshot>,
    capacity: usize,
}

impl History {
    pub(crate) fn new(capacity: usize) -> Self {
        Self { slots: VecDeque::new(), capacity }
    }

    pub(crate) fn capacity(&self) -> usize {
        self.capacity
    }

    pub(crate) fn len(&self) -> usize {
        self.slots.len()
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.slots.is_empty()
    }

    /// Adds a sample, dropping the oldest once the ring is full.
    pub(crate) fn push(&mut self, sample: Snapshot) {
        if self.capacity == 0 {
            return;
        }
        if self.slots.len() == self.capacity {
            self.slots.pop_front();
        }
        self.slots.push_back(sample);
    }

    /// The newest sample.
    pub(crate) fn latest(&self) -> Option<&Snapshot> {
        self.slots.back()
    }

    /// The samples, oldest first.
    pub(crate) fn iter(&self) -> impl Iterator<Item = &Snapshot> {
        self.slots.iter()
    }

    /// The highest use in the ring (0 when it is empty).
    pub(crate) fn peak(&self) -> u64 {
        self.slots.iter().map(|sample| sample.used).max().unwrap_or(0)
    }

    /// The mean use over the ring (0 when it is empty).
    pub(crate) fn mean(&self) -> u64 {
        let len = self.slots.len();
        if len == 0 {
            return 0;
        }
        let sum: u64 = self.slots.iter().map(|sample| sample.used).sum();
        sum / len as u64
    }

    /// The samples grouped into at most `bars` buckets, oldest first: each
    /// bucket the peak use of the samples it spans, so the graph keeps
    /// spikes. Fewer samples than `bars` leave one bucket per sample.
    pub(crate) fn buckets(&self, bars: usize) -> Vec<Bucket> {
        let len = self.slots.len();
        let bars = bars.min(len);
        if bars == 0 {
            return Vec::new();
        }
        let samples: Vec<Snapshot> = self.slots.iter().copied().collect();
        (0..bars)
            .map(|i| {
                let from = i * len / bars;
                let to = (i + 1) * len / bars;
                let slice = &samples[from..to];
                Bucket { used_peak: slice.iter().map(|sample| sample.used).max().unwrap_or(0), samples: slice.len() }
            })
            .collect()
    }
}

/// The ring the menu fills while it is open.
fn ring() -> &'static std::sync::Mutex<History> {
    static RING: std::sync::OnceLock<std::sync::Mutex<History>> = std::sync::OnceLock::new();
    RING.get_or_init(|| std::sync::Mutex::new(History::new(HISTORY)))
}

/// Records the frame's sample for the page's graph. Called from the F1 menu,
/// once a frame; a frame with no new figures from the presenter is skipped,
/// so the ring is the last frames sampled.
pub(crate) fn record(stats: &super::ui::Stats) {
    if stats.vram_local.is_none() {
        return;
    }
    let sample = snapshot(stats);
    let mut history = ring().lock().unwrap_or_else(|e| e.into_inner());
    if history.latest().is_some_and(|last| last.at_ms == sample.at_ms) {
        return;
    }
    history.push(sample);
}

/// A copy of the ring, for the page to draw without holding the lock.
pub(crate) fn recorded() -> History {
    ring().lock().unwrap_or_else(|e| e.into_inner()).clone()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::overlay::ui::Stats;

    fn sample(used: u64) -> Snapshot {
        Snapshot { used, at_ms: used, ..Snapshot::default() }
    }

    #[test]
    fn the_ring_keeps_the_last_samples_in_order() {
        let mut history = History::new(3);
        for used in [10u64, 20, 30, 40, 50] {
            history.push(sample(used));
        }
        assert_eq!(history.capacity(), 3);
        assert_eq!(history.len(), 3);
        assert_eq!(history.iter().map(|s| s.used).collect::<Vec<_>>(), [30, 40, 50]);
        assert_eq!(history.latest().map(|s| s.used), Some(50));
    }

    #[test]
    fn a_ring_of_no_capacity_keeps_nothing() {
        let mut history = History::new(0);
        history.push(sample(10));
        assert!(history.is_empty());
        assert_eq!(history.buckets(4), Vec::new());
    }

    #[test]
    fn buckets_keep_the_peak_of_every_slice() {
        let mut history = History::new(8);
        for used in [1u64, 2, 3, 4, 5, 6, 7, 8] {
            history.push(sample(used));
        }
        let buckets = history.buckets(4);
        assert_eq!(buckets.len(), 4);
        assert_eq!(buckets.iter().map(|b| b.used_peak).collect::<Vec<_>>(), [2, 4, 6, 8]);
        assert!(buckets.iter().all(|b| b.samples == 2));
    }

    #[test]
    fn a_spike_survives_downsampling() {
        let mut history = History::new(4);
        for used in [10u64, 100, 10, 10] {
            history.push(sample(used));
        }
        let buckets = history.buckets(2);
        assert_eq!(buckets.iter().map(|b| b.used_peak).collect::<Vec<_>>(), [100, 10]);
    }

    #[test]
    fn buckets_never_make_more_bars_than_samples() {
        let mut history = History::new(8);
        for used in [10u64, 5, 20] {
            history.push(sample(used));
        }
        let buckets = history.buckets(8);
        assert_eq!(buckets.len(), 3);
        assert_eq!(buckets.iter().map(|b| b.used_peak).collect::<Vec<_>>(), [10, 5, 20]);
        assert!(buckets.iter().all(|b| b.samples == 1));
    }

    #[test]
    fn an_empty_ring_has_no_buckets_peak_or_mean() {
        let history = History::new(4);
        assert!(history.buckets(4).is_empty());
        assert_eq!(history.peak(), 0);
        assert_eq!(history.mean(), 0);
        assert_eq!(history.latest(), None);
    }

    #[test]
    fn the_peak_and_mean_are_over_the_samples_recorded() {
        let mut history = History::new(4);
        for used in [10u64, 20, 30] {
            history.push(sample(used));
        }
        assert_eq!(history.peak(), 30);
        assert_eq!(history.mean(), 20);
    }

    #[test]
    fn the_rest_is_the_use_less_what_the_categories_name() {
        let sample = Snapshot::new(100, 200, [10, 20, 30, 40], None);
        assert_eq!(sample.attributed(), 100);
        assert_eq!(sample.other, 0);
        assert_eq!(sample.slices().map(|(_, bytes)| bytes), [10, 20, 30, 40, 0]);
    }

    #[test]
    fn the_rest_never_underflows_when_the_categories_hold_more() {
        // A category counter can be updated between the two looks.
        let sample = Snapshot::new(100, 200, [10, 20, 30, 100], None);
        assert_eq!(sample.attributed(), 160);
        assert_eq!(sample.other, 0);
    }

    #[test]
    fn a_reported_rest_is_kept_up_to_the_use_it_is_part_of() {
        let sample = Snapshot::new(100, 200, [10, 20, 30, 40], Some(7));
        assert_eq!(sample.other, 7);
        let sample = Snapshot::new(100, 200, [10, 20, 30, 40], Some(130));
        assert_eq!(sample.other, 100);
    }

    #[test]
    fn percent_and_headroom_read_the_budget() {
        let under = Snapshot::new(5, 10, [0; 4], None);
        assert_eq!(under.percent(), 50.0);
        assert_eq!(under.headroom(), 5);
        assert!(!under.over_budget());
        let over = Snapshot::new(11, 10, [0; 4], None);
        assert_eq!(over.percent(), 110.0);
        assert_eq!(over.headroom(), 0);
        assert!(over.over_budget());
        let unknown = Snapshot::new(5, 0, [0; 4], None);
        assert_eq!(unknown.percent(), 0.0);
        assert!(!unknown.over_budget());
    }

    #[test]
    fn the_categories_and_what_is_kept_beside_are_named() {
        let sample = Snapshot {
            parts: [1, 2, 3, 4],
            other: 5,
            pipeline_file: 6,
            shader_containers: 7,
            shader_translations: 8,
            shared: 9,
            ..Snapshot::default()
        };
        assert_eq!(sample.slices(), [(SLICES[0], 1), (SLICES[1], 2), (SLICES[2], 3), (SLICES[3], 4), (SLICES[4], 5)]);
        assert_eq!(sample.beside(), [(BESIDE[0], 6), (BESIDE[1], 7), (BESIDE[2], 8), (BESIDE[3], 9)]);
        assert!(SLICES.iter().all(|name| !name.is_empty()));
        assert!(BESIDE.iter().all(|name| !name.is_empty()));
    }

    #[test]
    fn a_snapshot_from_the_presenter_carries_its_figures() {
        let stats = Stats {
            vram_local: Some((9 << 30, 12 << 30)),
            vram_reserved: Some(7 << 30),
            vram_dedicated: Some(16 << 30),
            vram_shared: Some(1 << 30),
            vram_parts: [1 << 30, 2 << 30, 3 << 30, 4 << 30],
            vram_other: Some(9 << 20),
            vram_others: Some((2 << 30, vec![("browser".to_owned(), 1 << 30)])),
            now: 12.5,
            ..Stats::default()
        };
        let sample = snapshot(&stats);
        assert_eq!((sample.used, sample.budget), (9 << 30, 12 << 30));
        assert_eq!(sample.other, 9 << 20);
        assert_eq!(sample.others, 2 << 30);
        assert_eq!(sample.others_listed, 1);
        assert_eq!(sample.reserved, Some(7 << 30));
        assert_eq!(sample.dedicated, Some(16 << 30));
        assert_eq!(sample.shared, 1 << 30);
        assert_eq!(sample.at_ms, 12_500);
        // The pipeline figures are the process's own counters, not the
        // stats': only their wiring is checked, by them being read.
        let kept = crate::pipeline::kept();
        assert_eq!(sample.pipeline_file, kept[4]);
        assert_eq!(sample.shader_containers, kept[1]);
        assert_eq!(sample.shader_translations, kept[3]);
    }

    #[test]
    fn a_snapshot_without_a_video_memory_answer_is_all_zero() {
        let stats = Stats { vram_parts: [1, 2, 3, 4], ..Stats::default() };
        let sample = snapshot(&stats);
        assert_eq!((sample.used, sample.budget), (0, 0));
        assert!(!sample.over_budget());
        assert_eq!(sample.percent(), 0.0);
    }

    #[test]
    fn the_policy_lines_are_ordered() {
        let (target, room, warn) = policy();
        assert!(target >= 60 && room <= 98, "the policy clamps its own lines");
        assert!(room > target, "new textures stop above the line the sweep drains to");
        assert!(warn >= room, "the HUD warns from the top line");
    }

    #[cfg(not(feature = "diagnostics"))]
    #[test]
    fn the_process_ram_is_absent_without_the_diagnostics_build() {
        assert_eq!(process_ram(), None);
    }
}
