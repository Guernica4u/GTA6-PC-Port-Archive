//! In-game problem marking and the scrubbed problem report.
//!
//! A numpad key (`1`-`9`) tags the current moment with a category the player
//! can point at ("the reflections break here", "the audio cuts out there"),
//! and every hitch or FPS drop is recorded by kind as it happens. Both go
//! into one bounded ring buffer ([`Entries`], the newest [`CAPACITY`] keep,
//! the oldest go), which is flushed to `problem-report.txt` in
//! `%LOCALAPPDATA%\revictory` (`VICTORY_PROBLEM_REPORT_DIR` moves it,
//! `VICTORY_PROBLEM_REPORT=0` turns the feature off). The report names the
//! session's seconds, frame numbers, categories and hitch kinds only: no
//! user names, paths or settings, so it can be attached to an issue as it is.
//!
//! The cold paths (a numpad press, a hitch) take the ring's lock; the
//! per-present check of a slow frame is one atomic load and swap, so the
//! feature costs nothing while the frames are even.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::time::Instant;

/// The most moments kept: the oldest go first when it is full.
pub(crate) const CAPACITY: usize = 128;
/// A frame this long (20 fps) is a hitch.
pub(crate) const HITCH_MS: f64 = 50.0;
/// A frame this long is a severe hitch.
pub(crate) const SEVERE_MS: f64 = 150.0;
/// A second under this frame rate is an FPS drop.
pub(crate) const DROP_FPS: f64 = 30.0;

/// What a numpad key marks the current moment as, from `1` to `9`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Category {
    /// A model, a surface or geometry that is wrong or missing.
    Graphics,
    /// Light, shadow or exposure that is wrong.
    Lighting,
    /// Reflections, refraction or glass that is wrong.
    Reflections,
    /// A texture that is missing, stretched or in the wrong place.
    Textures,
    /// Particles, effects, weather or decals that are wrong.
    Effects,
    /// Sound that is missing, wrong or out of sync.
    Audio,
    /// Stutter, low frame rate or a freeze.
    Performance,
    /// The HUD, menus, prompts or text.
    Interface,
    /// Anything else.
    Other,
}

impl Category {
    /// The categories in the numpad's order, `1` first.
    pub(crate) const ALL: [Self; 9] = [
        Self::Graphics,
        Self::Lighting,
        Self::Reflections,
        Self::Textures,
        Self::Effects,
        Self::Audio,
        Self::Performance,
        Self::Interface,
        Self::Other,
    ];

    /// The category of numpad key `vk` (`VK_NUMPAD1` to `VK_NUMPAD9`).
    pub(crate) fn from_numpad(vk: u16) -> Option<Self> {
        let index = usize::from(vk.checked_sub(0x61)?);
        Self::ALL.get(index).copied()
    }

    /// The category's name in the report and the log.
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Graphics => "graphics",
            Self::Lighting => "lighting",
            Self::Reflections => "reflections",
            Self::Textures => "textures",
            Self::Effects => "effects",
            Self::Audio => "audio",
            Self::Performance => "performance",
            Self::Interface => "interface",
            Self::Other => "other",
        }
    }
}

/// Why a moment was recorded without a numpad press.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum HitchKind {
    /// A frame longer than [`HITCH_MS`].
    SlowFrame,
    /// A frame longer than [`SEVERE_MS`].
    SevereFrame,
    /// A second under [`DROP_FPS`].
    FpsDrop,
}

impl HitchKind {
    /// The kind's name in the report and the log.
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::SlowFrame => "slow frame",
            Self::SevereFrame => "severe frame",
            Self::FpsDrop => "fps drop",
        }
    }
}

/// The hitch a frame of `frame_ms` is, if one.
pub(crate) fn hitch_of(frame_ms: f64) -> Option<HitchKind> {
    if frame_ms.is_nan() || frame_ms < HITCH_MS {
        return None;
    }
    Some(if frame_ms >= SEVERE_MS {
        HitchKind::SevereFrame
    } else {
        HitchKind::SlowFrame
    })
}

/// The FPS drop a second that ran at `fps` is, if one.
pub(crate) fn fps_drop_of(fps: f64) -> Option<HitchKind> {
    (fps.is_finite() && fps < DROP_FPS).then_some(HitchKind::FpsDrop)
}

/// One recorded moment.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Entry {
    /// Milliseconds since the run started.
    pub(crate) at_ms: u64,
    /// The frame presented last.
    pub(crate) frame: u64,
    /// What was recorded.
    pub(crate) kind: EntryKind,
    /// A hitch's length, or an FPS drop's frame rate.
    pub(crate) value: Option<f64>,
}

/// The kinds of moment the report groups.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum EntryKind {
    /// A numpad key tagged the moment with a category (`None`: a mark with
    /// no category, such as the F10 issue capture's).
    Mark(Option<Category>),
    /// A hitch or FPS drop.
    Hitch(HitchKind),
}

impl EntryKind {
    fn name(self) -> &'static str {
        match self {
            Self::Mark(Some(category)) => category.name(),
            Self::Mark(None) => "mark",
            Self::Hitch(kind) => kind.name(),
        }
    }
}

/// The bounded ring of recorded moments, and the report written from it.
#[derive(Default)]
pub(crate) struct Entries {
    items: VecDeque<Entry>,
}

impl Entries {
    /// An empty ring.
    pub(crate) const fn new() -> Self {
        Self {
            items: VecDeque::new(),
        }
    }

    /// Records `entry`, letting the oldest one go when the ring is full.
    pub(crate) fn push(&mut self, entry: Entry) {
        if self.items.len() == CAPACITY {
            self.items.pop_front();
        }
        self.items.push_back(entry);
    }

    /// How many moments are kept.
    #[cfg_attr(not(test), expect(dead_code, reason = "only the report's tests count the ring"))]
    pub(crate) fn len(&self) -> usize {
        self.items.len()
    }

    /// The report of every kept moment: the marks grouped by category, the
    /// hitches by kind, then the moments in time order, in the run's seconds.
    pub(crate) fn report(&self, session_ms: u64) -> String {
        use std::fmt::Write;
        let mut report = String::new();
        let _ = writeln!(report, "ReVIctory problem report");
        let _ = writeln!(
            report,
            "session {:.1} s, {} moment(s) kept (newest {})",
            session_ms as f64 / 1000.0,
            self.items.len(),
            CAPACITY
        );
        let counts = |kind: EntryKind| self.items.iter().filter(|entry| entry.kind == kind).count();
        let marks = Category::ALL
            .iter()
            .map(|&category| (EntryKind::Mark(Some(category)), counts(EntryKind::Mark(Some(category)))))
            .filter(|&(_, count)| count > 0)
            .chain(
                [EntryKind::Mark(None)]
                    .into_iter()
                    .map(|kind| (kind, counts(kind)))
                    .filter(|&(_, count)| count > 0),
            )
            .collect::<Vec<_>>();
        if marks.is_empty() {
            let _ = writeln!(report, "\nno marks: press numpad 1-9 while a problem is visible");
        } else {
            let _ = writeln!(report, "\nmarks");
            for (kind, count) in marks {
                let _ = writeln!(report, "  {:<12} {count}", kind.name());
            }
        }
        let hitches = [
            HitchKind::SlowFrame,
            HitchKind::SevereFrame,
            HitchKind::FpsDrop,
        ]
        .map(|kind| (kind, counts(EntryKind::Hitch(kind))))
        .into_iter()
        .filter(|&(_, count)| count > 0)
        .collect::<Vec<_>>();
        if !hitches.is_empty() {
            let _ = writeln!(report, "\nhitches");
            for (kind, count) in hitches {
                let _ = writeln!(report, "  {:<12} {count}", kind.name());
            }
        }
        if !self.items.is_empty() {
            let _ = writeln!(report, "\ntimeline");
            for entry in &self.items {
                let _ = write!(
                    report,
                    "  {:>9.3} s  frame {} {}",
                    entry.at_ms as f64 / 1000.0,
                    entry.frame,
                    entry.kind.name()
                );
                match (entry.kind, entry.value) {
                    (EntryKind::Hitch(HitchKind::FpsDrop), Some(fps)) => {
                        let _ = writeln!(report, " ({fps:.1} fps)");
                    }
                    (EntryKind::Hitch(_), Some(ms)) => {
                        let _ = writeln!(report, " ({ms:.0} ms)");
                    }
                    _ => {
                        let _ = writeln!(report);
                    }
                }
            }
        }
        report
    }
}

/// The run's clock: the same start for every moment and the report.
fn session_start() -> Instant {
    static START: OnceLock<Instant> = OnceLock::new();
    *START.get_or_init(Instant::now)
}

/// Microseconds since the run started.
fn now_us() -> u64 {
    u64::try_from(session_start().elapsed().as_micros()).unwrap_or(u64::MAX)
}

/// The moments recorded so far: one ring for the whole process.
static ENTRIES: Mutex<Entries> = Mutex::new(Entries::new());

fn entries() -> MutexGuard<'static, Entries> {
    ENTRIES.lock().unwrap_or_else(|e| e.into_inner())
}

/// Whether the feature is on (`VICTORY_PROBLEM_REPORT`, off only when
/// `0`/`off`/`false`/`no`).
pub(crate) fn enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        !std::env::var("VICTORY_PROBLEM_REPORT").ok().is_some_and(|value| {
            matches!(
                value.trim().to_ascii_lowercase().as_str(),
                "0" | "off" | "false" | "no"
            )
        })
    })
}

/// Where the report goes: `VICTORY_PROBLEM_REPORT_DIR`, else
/// `%LOCALAPPDATA%\revictory`, else beside the executable.
fn folder() -> Option<&'static PathBuf> {
    static DIR: OnceLock<Option<PathBuf>> = OnceLock::new();
    DIR.get_or_init(|| {
        let dir = std::env::var_os("VICTORY_PROBLEM_REPORT_DIR")
            .map(PathBuf::from)
            .or_else(|| {
                std::env::var_os("LOCALAPPDATA").map(|local| Path::new(&local).join("revictory"))
            })
            .or_else(|| Some(std::env::current_exe().ok()?.parent()?.to_path_buf()))?;
        Some(dir)
    })
    .as_ref()
}

/// The file the report is flushed to.
fn report_path() -> Option<PathBuf> {
    Some(folder()?.join("problem-report.txt"))
}

/// The last flush's time, and the last present's, as microseconds since the
/// run started (`0`: none yet).
static LAST_FLUSH_US: AtomicU64 = AtomicU64::new(0);
static LAST_PRESENT_US: AtomicU64 = AtomicU64::new(0);
/// The second being counted for the FPS drop: when it began and its frames.
static SECOND_START_US: AtomicU64 = AtomicU64::new(0);
static SECOND_FRAMES: AtomicU32 = AtomicU32::new(0);

/// Writes the ring's report to [`report_path`], at most once a second unless
/// `force` (a numpad press is the player asking for it now).
fn flush(force: bool) {
    let now = now_us();
    let last = LAST_FLUSH_US.load(Relaxed);
    if !force && now.saturating_sub(last) < 1_000_000 {
        return;
    }
    if LAST_FLUSH_US
        .compare_exchange(last, now, Relaxed, Relaxed)
        .is_err()
    {
        return;
    }
    let Some(path) = report_path() else { return };
    let report = entries().report(now);
    if let Some(parent) = path.parent()
        && let Err(error) = std::fs::create_dir_all(parent)
    {
        tracing::warn!(%error, "problem report: the folder could not be created");
        return;
    }
    match std::fs::write(&path, report) {
        Ok(()) => tracing::info!(path = %path.display(), "problem report written"),
        Err(error) => tracing::warn!(%error, "problem report not written"),
    }
}

/// Records `kind` in the ring, logs it, and flushes the report.
fn record(kind: EntryKind, value: Option<f64>) {
    let frame = crate::frame::current();
    let at_ms = now_us() / 1000;
    entries().push(Entry {
        at_ms,
        frame,
        kind,
        value,
    });
    tracing::info!(?kind, frame, ?value, "problem recorded");
    flush(false);
}

/// A present at `now`: records the hitch the gap since the last present is,
/// and an FPS drop the second it ends, if any. One atomic load and swap on an
/// even frame; the ring is only taken when something is recorded.
pub(crate) fn note_present(now: Instant) {
    if !enabled() {
        return;
    }
    let us = u64::try_from(now.duration_since(session_start()).as_micros()).unwrap_or(u64::MAX);
    let last = LAST_PRESENT_US.swap(us, Relaxed);
    if last != 0 && us > last {
        let gap_ms = (us - last) as f64 / 1000.0;
        if let Some(kind) = hitch_of(gap_ms) {
            record(EntryKind::Hitch(kind), Some(gap_ms));
        }
    }
    let frames = SECOND_FRAMES.fetch_add(1, Relaxed) + 1;
    let began = SECOND_START_US.load(Relaxed);
    if began != 0
        && us.saturating_sub(began) >= 1_000_000
        && SECOND_START_US
            .compare_exchange(began, us, Relaxed, Relaxed)
            .is_ok()
    {
        SECOND_FRAMES.store(0, Relaxed);
        let fps = f64::from(frames) * 1e6 / (us - began) as f64;
        if let Some(kind) = fps_drop_of(fps) {
            record(EntryKind::Hitch(kind), Some(fps));
        }
    } else if began == 0 {
        SECOND_START_US.compare_exchange(0, us, Relaxed, Relaxed).ok();
    }
}

/// Records a numpad press as a mark of `vk`'s category. `true` when `vk` is
/// a numpad key and the feature is on: the key is the marking feature's then.
pub fn numpad(vk: u16) -> bool {
    if !enabled() {
        return false;
    }
    let Some(category) = Category::from_numpad(vk) else {
        return false;
    };
    entry(Some(category));
    true
}

/// Records an issue mark with no category (the F10 issue capture's).
#[cfg_attr(
    not(feature = "diagnostics"),
    expect(dead_code, reason = "only the diagnostics builds' F10 handler marks")
)]
pub(crate) fn note_issue_mark() {
    if enabled() {
        entry(None);
    }
}

/// Records a mark, logs it and flushes the report at once.
fn entry(category: Option<Category>) {
    let frame = crate::frame::current();
    let at_ms = now_us() / 1000;
    entries().push(Entry {
        at_ms,
        frame,
        kind: EntryKind::Mark(category),
        value: None,
    });
    tracing::info!(category = category.map(Category::name), frame, "problem marked");
    flush(true);
}

#[cfg(test)]
mod tests {
    use super::{
        CAPACITY, Category, DROP_FPS, Entries, Entry, EntryKind, HITCH_MS, HitchKind, SEVERE_MS,
        fps_drop_of, hitch_of,
    };

    fn mark(at_ms: u64, category: Option<Category>) -> Entry {
        Entry {
            at_ms,
            frame: at_ms * 2,
            kind: EntryKind::Mark(category),
            value: None,
        }
    }

    fn hitch(at_ms: u64, kind: HitchKind, value: f64) -> Entry {
        Entry {
            at_ms,
            frame: at_ms * 2,
            kind: EntryKind::Hitch(kind),
            value: Some(value),
        }
    }

    #[test]
    fn the_numpad_keys_name_nine_readable_categories() {
        assert_eq!(Category::ALL.len(), 9);
        assert_eq!(Category::from_numpad(0x61), Some(Category::Graphics));
        assert_eq!(Category::from_numpad(0x65), Some(Category::Effects));
        assert_eq!(Category::from_numpad(0x69), Some(Category::Other));
        // Not numpad keys (F1, '0', Enter), and nothing past 9.
        assert_eq!(Category::from_numpad(0x70), None);
        assert_eq!(Category::from_numpad(b'0'.into()), None);
        assert_eq!(Category::from_numpad(0x6a), None);
        assert_eq!(Category::from_numpad(0x60), None);
        let names: Vec<_> = Category::ALL.iter().map(|c| c.name()).collect();
        assert_eq!(
            names,
            [
                "graphics",
                "lighting",
                "reflections",
                "textures",
                "effects",
                "audio",
                "performance",
                "interface",
                "other"
            ]
        );
    }

    #[test]
    fn frames_are_graded_into_hitch_kinds() {
        assert_eq!(hitch_of(16.7), None);
        assert_eq!(hitch_of(HITCH_MS - 0.1), None);
        assert_eq!(hitch_of(HITCH_MS), Some(HitchKind::SlowFrame));
        assert_eq!(hitch_of(SEVERE_MS - 1.0), Some(HitchKind::SlowFrame));
        assert_eq!(hitch_of(SEVERE_MS), Some(HitchKind::SevereFrame));
        assert_eq!(hitch_of(f64::INFINITY), Some(HitchKind::SevereFrame));
        // A non-finite gap says nothing (the first present, a clock reset).
        assert_eq!(hitch_of(f64::NAN), None);
        assert_eq!(hitch_of(-1.0), None);
        assert_eq!(hitch_of(1000.0), Some(HitchKind::SevereFrame));
    }

    #[test]
    fn a_slow_second_is_an_fps_drop() {
        assert_eq!(fps_drop_of(60.0), None);
        assert_eq!(fps_drop_of(DROP_FPS), None);
        assert_eq!(fps_drop_of(DROP_FPS - 0.1), Some(HitchKind::FpsDrop));
        assert_eq!(fps_drop_of(12.0), Some(HitchKind::FpsDrop));
        assert_eq!(fps_drop_of(f64::NAN), None);
    }

    #[test]
    fn the_ring_keeps_the_newest_and_forgets_the_oldest() {
        let mut entries = Entries::new();
        for i in 0..CAPACITY as u64 {
            entries.push(mark(i, None));
        }
        assert_eq!(entries.len(), CAPACITY);
        entries.push(mark(1000, Some(Category::Audio)));
        assert_eq!(entries.len(), CAPACITY);
        let report = entries.report(60_000);
        assert!(report.contains("frame 2000"), "the newest is kept");
        assert!(!report.contains("  0.000 s"), "the oldest was let go");
    }

    #[test]
    fn the_report_groups_marks_by_category_and_hitches_by_kind() {
        let mut entries = Entries::new();
        entries.push(mark(1200, Some(Category::Graphics)));
        entries.push(mark(1800, Some(Category::Graphics)));
        entries.push(mark(2100, Some(Category::Audio)));
        entries.push(mark(2400, None));
        entries.push(hitch(3000, HitchKind::SlowFrame, 62.0));
        entries.push(hitch(4100, HitchKind::SevereFrame, 380.0));
        entries.push(hitch(5000, HitchKind::FpsDrop, 21.5));

        let report = entries.report(6000);

        assert!(report.starts_with("ReVIctory problem report\nsession 6.0 s, 7 moment(s)"));
        // Marks grouped by their category, and the uncategorised one named.
        assert!(report.contains("  graphics     2\n"));
        assert!(report.contains("  audio        1\n"));
        assert!(report.contains("  mark         1\n"));
        // Hitches grouped by kind.
        assert!(report.contains("  slow frame   1\n"));
        assert!(report.contains("  severe frame 1\n"));
        assert!(report.contains("  fps drop     1\n"));
        // The timeline keeps times, frames, kinds and their values in order.
        let first = report.find("  1.200 s").unwrap();
        let last = report.find("  5.000 s").unwrap();
        assert!(first < last);
        assert!(report.contains("frame 2400 graphics"));
        assert!(report.contains("frame 6000 slow frame (62 ms)"));
        assert!(report.contains("frame 8200 severe frame (380 ms)"));
        assert!(report.contains("frame 10000 fps drop (21.5 fps)"));
        // Nothing of the machine or the player goes in.
        for private in ["LOCALAPPDATA", "Users", "\\\\", "C:\\"] {
            assert!(!report.contains(private), "{private}");
        }
    }

    #[test]
    fn a_report_with_no_marks_says_how_to_make_one() {
        let mut entries = Entries::new();
        entries.push(hitch(2000, HitchKind::SlowFrame, 80.0));

        let report = entries.report(3000);

        assert!(report.contains("no marks: press numpad 1-9"));
        assert!(report.contains("slow frame   1"));
        assert!(!report.contains("marks\n"));
    }
}
