//! Pipeline hitches while playing: what took a frame's time, printed beside
//! the frame interval by the presenter (`host/panel.rs`).
//!
//! A frame that runs long has three candidates this module can name from the
//! pipeline make path (`crate::pipeline::make`) and the copy path:
//!
//! - **pipelines made on the drawing thread**: a host pipeline built by the
//!   title's presenting thread itself (the workers were off, the pool had no
//!   thread for it, or the draw asked synchronously). Nothing else of that
//!   frame ran meanwhile, so its cost is the stall;
//! - **a wait**: the title's recording thread blocked for a worker making a
//!   pipeline it needs (`VICTORY_PIPELINE_WAIT_MS`, half a second a frame by
//!   default);
//! - **the copy path**: the frame's host title-memory copies and texture
//!   refreshes (`crate::host::refresh`), from the panel's counters.
//!
//! A present whose interval is at least `VICTORY_HITCH_LOG_MS` milliseconds
//! (unset or `0`: off, the default) logs:
//!
//! ```text
//! hitch: frame 8123 took 41.2 ms (VICTORY_HITCH_LOG_MS=25): pipelines made 3 (1 on the drawing thread
//! for 28.4 ms, 2 elsewhere for 3.1 ms; longest 28.4 ms on the drawing thread, 5a1c3f7e); 1 wait for
//! 6.2 ms (longest 6.2 ms); the copy path 1.4 ms, texture refreshes 0.3 ms; likely: a pipeline made on
//! the drawing thread
//! ```
//!
//! How a reviewer reads it: `took` is the present-to-present interval (the
//! frame time the title showed); `pipelines made` counts the host pipelines
//! built between the two presents, split by the thread that built them — the
//! drawing thread's pipelines are stalls, the workers' are not unless the title
//! waited; `longest` names the key of the most expensive one and whether it
//! was on the drawing thread; `waits` is time title threads spent blocked for
//! a worker's pipeline in that frame; `the copy path` is host title-memory
//! copying and `texture refreshes` is the staging work beside it; `likely`
//! names the biggest of the drawing thread's pipeline time, the waits and the
//! copies. With all three near zero the line says `likely: nothing of the
//! pipeline or copy path`, and the hitch lies elsewhere (the card, the title
//! itself).
//!
//! The accounting is between presents: every host pipeline made and every
//! wait ended since the last one is added to a single frame's numbers, and
//! the present takes them (and starts the next frame empty), whatever frame
//! tick a worker's compile fell in. Under the threshold the numbers are
//! dropped without a line, so a run at frame rate writes nothing. With the
//! line off (the default) nothing is recorded and a present costs one
//! `OnceLock` read; with it on, the recording is a relaxed load and a lock
//! per made pipeline, never per draw.

use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock};

/// The threshold `VICTORY_HITCH_LOG_MS` names in milliseconds, `None` when
/// the line is off: unset or `0` (the default), so a run without the switch
/// writes no hitch line.
fn parse_threshold(raw: Option<&str>) -> Option<f64> {
    let ms = raw?.trim().parse::<f64>().ok()?;
    (ms.is_finite() && ms > 0.0).then_some(ms)
}

/// The threshold in milliseconds, `None` when the line is off.
fn threshold() -> Option<f64> {
    static THRESHOLD: OnceLock<Option<f64>> = OnceLock::new();
    *THRESHOLD.get_or_init(|| {
        let raw = std::env::var("VICTORY_HITCH_LOG_MS").ok();
        match parse_threshold(raw.as_deref()) {
            Some(ms) => {
                tracing::info!(
                    threshold_ms = ms,
                    "hitch log: a present at or over this interval names the pipeline and copy work beside it \
                     (VICTORY_HITCH_LOG_MS; unset or 0 is off)"
                );
                Some(ms)
            }
            None => {
                if raw.is_some() {
                    tracing::info!("hitch log off (VICTORY_HITCH_LOG_MS=0)");
                }
                None
            }
        }
    })
}

/// Whether a frame of `frame_ms` is one the log names: the threshold is on
/// and the frame is at or over it.
pub(crate) fn qualifies(frame_ms: f64, threshold_ms: f64) -> bool {
    threshold_ms > 0.0 && frame_ms.is_finite() && frame_ms >= threshold_ms
}

/// The thread that presented last (the title's drawing thread), as Windows
/// ids; 0 before the first present.
static DRAWING: AtomicU32 = AtomicU32::new(0);

/// This thread is presenting: the title's drawing thread from here on.
/// Whether the line is on (the switch is read here).
pub(crate) fn presenting() -> bool {
    if threshold().is_none() {
        return false;
    }
    // SAFETY: a plain query.
    DRAWING.store(
        unsafe { windows_sys::Win32::System::Threading::GetCurrentThreadId() },
        Relaxed,
    );
    true
}

fn thread_id() -> u32 {
    // SAFETY: a plain query.
    unsafe { windows_sys::Win32::System::Threading::GetCurrentThreadId() }
}

/// Whether this make is on the title's drawing thread: the presenting
/// thread when there is one. Before the first present (or off the panel) a
/// thread of ours that is not a pipeline worker counts as the title's.
fn on_drawing(worker: bool) -> bool {
    let drawing = DRAWING.load(Relaxed);
    if drawing == 0 {
        !worker
    } else {
        drawing == thread_id()
    }
}

/// What the pipelines did in one frame.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct FrameStats {
    /// Pipelines made in all.
    pub(crate) made: u32,
    /// Of them, on the drawing thread, and the rest.
    pub(crate) drawing: u32,
    /// Milliseconds sum and the longest single make.
    pub(crate) drawing_ms: f64,
    pub(crate) other_ms: f64,
    pub(crate) longest_ms: f64,
    pub(crate) longest: String,
    pub(crate) longest_drawing: bool,
    /// Waits of title threads for a worker's pipeline in this frame.
    pub(crate) waits: u32,
    pub(crate) wait_ms: f64,
    pub(crate) longest_wait_ms: f64,
}

impl FrameStats {
    /// One host pipeline of `ms` was made; `drawing`: on the title's drawing
    /// thread.
    pub(crate) fn made(&mut self, drawing: bool, ms: f64, what: &str) {
        self.made += 1;
        if drawing {
            self.drawing += 1;
            self.drawing_ms += ms;
        } else {
            self.other_ms += ms;
        }
        if ms > self.longest_ms {
            self.longest_ms = ms;
            self.longest = what.to_owned();
            self.longest_drawing = drawing;
        }
    }

    /// One wait for a worker's pipeline of `ms`.
    pub(crate) fn waited(&mut self, ms: f64) {
        self.waits += 1;
        self.wait_ms += ms;
        self.longest_wait_ms = self.longest_wait_ms.max(ms);
    }

    /// Pipelines made off the drawing thread.
    pub(crate) fn elsewhere(&self) -> u32 {
        self.made.saturating_sub(self.drawing)
    }
}

/// What the pipelines did since the last present. One bucket, reset by every
/// present: which frame tick a make fell in is not what a reviewer asks
/// (a worker may finish after the tick), only what happened between the two
/// presents whose times the line prints.
static CURRENT: Mutex<Option<FrameStats>> = Mutex::new(None);

/// Changes the work since the last present under one lock (workers make
/// pipelines at the same time); `false` when the line is off.
fn with_current(change: impl FnOnce(&mut FrameStats)) -> bool {
    if threshold().is_none() {
        return false;
    }
    let mut current = CURRENT.lock().unwrap_or_else(|e| e.into_inner());
    change(current.get_or_insert_with(FrameStats::default));
    true
}

/// A host pipeline of `ms` was made on this thread since the last present;
/// `worker`: this thread is one of the pipeline workers.
pub(crate) fn pipeline_made(worker: bool, ms: f64, what: &str) {
    // (The thread is looked up only when the line is on: `with_current` is
    // what reads the switch, and the closure does not run when it is off.)
    with_current(|stats| stats.made(on_drawing(worker), ms, what));
}

/// A title thread waited `ms` for a worker's pipeline since the last present.
pub(crate) fn pipeline_waited(ms: f64) {
    with_current(|stats| stats.waited(ms));
}

/// A present just ended: `frame_ms` since the one before, `copies_ms` of
/// host title-memory copies and `textures_ms` of texture refreshes in it.
/// Logs the hitch line when the frame is at or over the threshold, and
/// starts the next frame's work from empty either way.
pub(crate) fn presented(frame: u64, frame_ms: f64, copies_ms: f64, textures_ms: f64) {
    let Some(threshold) = threshold() else { return };
    let stats = CURRENT
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take()
        .unwrap_or_default();
    if let Some(line) = format_line(frame, &stats, frame_ms, copies_ms, textures_ms, threshold) {
        tracing::info!("{line}");
    }
}

/// The frame the line names as the likely cause: the biggest of the drawing
/// thread's pipelines, the waits and the copy path.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Culprit {
    DrawingPipeline,
    Wait,
    CopyPath,
    Nothing,
}

impl Culprit {
    pub(crate) fn text(self) -> &'static str {
        match self {
            Culprit::DrawingPipeline => "a pipeline made on the drawing thread",
            Culprit::Wait => "a wait for a host pipeline",
            Culprit::CopyPath => "the copy path",
            Culprit::Nothing => "nothing of the pipeline or copy path",
        }
    }
}

/// Which of the three had the frame: compared in milliseconds, ties to the
/// earlier one in the list above.
pub(crate) fn culprit(stats: &FrameStats, copies_ms: f64) -> Culprit {
    let drawing = stats.drawing_ms.max(0.0);
    let wait = stats.wait_ms.max(0.0);
    let copies = copies_ms.max(0.0);
    if drawing > 0.0 && drawing >= wait && drawing >= copies {
        Culprit::DrawingPipeline
    } else if wait > 0.0 && wait >= copies {
        Culprit::Wait
    } else if copies > 0.0 {
        Culprit::CopyPath
    } else {
        Culprit::Nothing
    }
}

/// The line for one present, or `None` under the threshold. Pure: the
/// aggregation tests (`this module's tests`) call it with made-up stats.
pub(crate) fn format_line(
    frame: u64,
    stats: &FrameStats,
    frame_ms: f64,
    copies_ms: f64,
    textures_ms: f64,
    threshold_ms: f64,
) -> Option<String> {
    if !qualifies(frame_ms, threshold_ms) {
        return None;
    }
    let pipelines = if stats.made == 0 {
        "pipelines made none".to_owned()
    } else {
        format!(
            "pipelines made {} ({} on the drawing thread for {:.1} ms, {} elsewhere for {:.1} ms; longest \
             {:.1} ms{}, {})",
            stats.made,
            stats.drawing,
            stats.drawing_ms,
            stats.elsewhere(),
            stats.other_ms,
            stats.longest_ms,
            if stats.longest_drawing {
                " on the drawing thread"
            } else {
                ""
            },
            if stats.longest.is_empty() {
                "no key"
            } else {
                &stats.longest
            },
        )
    };
    let waits = if stats.waits == 0 {
        "no waits".to_owned()
    } else {
        format!(
            "{} wait{} for {:.1} ms (longest {:.1} ms)",
            stats.waits,
            if stats.waits == 1 { "" } else { "s" },
            stats.wait_ms,
            stats.longest_wait_ms,
        )
    };
    let cause = culprit(stats, copies_ms);
    Some(format!(
        "hitch: frame {frame} took {frame_ms:.1} ms (VICTORY_HITCH_LOG_MS={threshold_ms:.0}): {pipelines}; \
         {waits}; the copy path {copies_ms:.1} ms, texture refreshes {textures_ms:.1} ms; likely: {}",
        cause.text(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stats() -> FrameStats {
        FrameStats::default()
    }

    #[test]
    fn frames_at_or_over_the_threshold_qualify() {
        assert!(!qualifies(24.9, 25.0));
        assert!(qualifies(25.0, 25.0));
        assert!(qualifies(25.1, 25.0));
        assert!(!qualifies(1_000.0, 0.0));
        assert!(!qualifies(f64::NAN, 25.0));
    }

    #[test]
    fn the_line_is_off_unless_the_switch_is_a_positive_number() {
        assert_eq!(parse_threshold(None), None);
        assert_eq!(parse_threshold(Some("")), None);
        assert_eq!(parse_threshold(Some("0")), None);
        assert_eq!(parse_threshold(Some(" 0 ")), None);
        assert_eq!(parse_threshold(Some("-5")), None);
        assert_eq!(parse_threshold(Some("nan")), None);
        assert_eq!(parse_threshold(Some("inf")), None);
        assert_eq!(parse_threshold(Some("25")), Some(25.0));
        assert_eq!(parse_threshold(Some(" 12.5 ")), Some(12.5));
    }

    #[test]
    fn nothing_is_printed_under_the_threshold() {
        let mut frame = stats();
        frame.made(true, 40.0, "a");
        assert_eq!(format_line(7, &frame, 24.9, 3.0, 1.0, 25.0), None);
        assert!(format_line(7, &frame, 25.0, 3.0, 1.0, 25.0).is_some());
    }

    #[test]
    fn pipelines_are_split_between_the_drawing_thread_and_the_others() {
        let mut frame = stats();
        frame.made(true, 8.0, "drawing");
        frame.made(false, 2.0, "worker");
        frame.made(false, 3.0, "worker");
        assert_eq!((frame.made, frame.drawing, frame.elsewhere()), (3, 1, 2));
        assert_eq!((frame.drawing_ms, frame.other_ms), (8.0, 5.0));
    }

    #[test]
    fn the_longest_pipeline_is_kept_with_its_thread() {
        let mut frame = stats();
        frame.made(true, 12.0, "a");
        frame.made(false, 40.0, "b");
        frame.made(false, 5.0, "c");
        assert_eq!(
            (
                frame.longest_ms,
                frame.longest.as_str(),
                frame.longest_drawing
            ),
            (40.0, "b", false)
        );
        let mut frame = stats();
        frame.made(false, 2.0, "b");
        frame.made(true, 30.0, "a");
        assert_eq!(
            (
                frame.longest_ms,
                frame.longest.as_str(),
                frame.longest_drawing
            ),
            (30.0, "a", true)
        );
    }

    #[test]
    fn waits_add_up_and_keep_the_longest() {
        let mut frame = stats();
        frame.waited(2.0);
        frame.waited(9.0);
        assert_eq!(
            (frame.waits, frame.wait_ms, frame.longest_wait_ms),
            (2, 11.0, 9.0)
        );
    }

    #[test]
    fn the_biggest_of_the_three_is_the_likely_cause() {
        let mut frame = stats();
        frame.made(true, 30.0, "drawing");
        frame.waited(5.0);
        assert_eq!(culprit(&frame, 1.0), Culprit::DrawingPipeline);
        assert_eq!(culprit(&frame, 40.0), Culprit::CopyPath);

        let mut frame = stats();
        frame.waited(20.0);
        assert_eq!(culprit(&frame, 2.0), Culprit::Wait);
        assert_eq!(culprit(&frame, 0.0), Culprit::Wait);

        let frame = stats();
        assert_eq!(culprit(&frame, 0.0), Culprit::Nothing);
    }

    #[test]
    fn the_line_reads_with_the_numbers_a_reviewer_needs() {
        let mut frame = stats();
        frame.made(true, 28.4, "5a1c3f7e");
        frame.made(false, 2.0, "b");
        frame.made(false, 1.1, "c");
        frame.waited(6.2);
        let line = format_line(8123, &frame, 41.2, 1.4, 0.3, 25.0).unwrap();
        assert_eq!(
            line,
            "hitch: frame 8123 took 41.2 ms (VICTORY_HITCH_LOG_MS=25): pipelines made 3 (1 on the \
             drawing thread for 28.4 ms, 2 elsewhere for 3.1 ms; longest 28.4 ms on the drawing thread, \
             5a1c3f7e); 1 wait for 6.2 ms (longest 6.2 ms); the copy path 1.4 ms, texture refreshes \
             0.3 ms; likely: a pipeline made on the drawing thread"
        );
    }
}
