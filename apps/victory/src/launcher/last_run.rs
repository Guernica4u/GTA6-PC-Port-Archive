//! A short summary of the last play session, read back from its play log
//! (`logs/play-<stamp>.log`, written when "Write a log" is on), so the
//! launcher can say how the run went without the log being opened.
//!
//! The presenter logs one line per measuring window:
//! `<fps> fps | <ms>ms (prep ..) | focused=<bool> | draws=<n>...`.
//! Only windows of play are counted: the game window had the focus and the
//! title drew a scene (loading screens and menus draw far less).
//!
//! Newer presenters end the line with `| slow100=<n>`, the frames of 100 ms or
//! more since the line before; the summary adds those of the play windows.

use std::path::{Path, PathBuf};

/// Windows with fewer draws than this are loading screens or menus.
const MIN_PLAY_DRAWS: f64 = 100.0;

/// Below this a window counts as a dip (half the usual 30 fps cap).
const DIP_FPS: f64 = 15.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct RunSummary {
    /// Measuring windows of play that were counted.
    pub windows: usize,
    pub median_fps: f64,
    /// The fps the slowest 10% of windows stay below.
    pub p10_fps: f64,
    /// Share of the windows under [`DIP_FPS`], in percent.
    pub dip_percent: f64,
    /// Frames of 100 ms or more in the play windows; `None` when the log is
    /// from a presenter that does not count them.
    pub slow_frames: Option<u64>,
}

impl RunSummary {
    /// One line for the launcher's status bar.
    pub fn line(&self) -> String {
        let mut line = format!(
            "Last run: {:.1} fps median \u{00b7} {:.1} in the slowest 10% \u{00b7} {:.0}% under {DIP_FPS:.0} fps",
            self.median_fps, self.p10_fps, self.dip_percent
        );
        if let Some(slow) = self.slow_frames {
            line += &format!(" \u{00b7} {slow} frames over 100 ms");
        }
        line
    }
}

/// The newest `play-*.log` in `logs`.
pub(super) fn newest_play_log(logs: &Path) -> Option<PathBuf> {
    std::fs::read_dir(logs)
        .ok()?
        .filter_map(Result::ok)
        .filter(|e| {
            let name = e.file_name();
            let name = name.to_string_lossy();
            name.starts_with("play-") && name.ends_with(".log")
        })
        .filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path())))
        .max_by_key(|(modified, _)| *modified)
        .map(|(_, path)| path)
}

/// Reads `path` and summarizes it; `None` when it has no window of play.
pub(super) fn summarize_file(path: &Path) -> Option<RunSummary> {
    let bytes = std::fs::read(path).ok()?;
    summarize(&String::from_utf8_lossy(&bytes))
}

/// Summarizes the presenter's fps lines in a play log.
pub(super) fn summarize(log: &str) -> Option<RunSummary> {
    let windows: Vec<(f64, Option<u64>)> = log.lines().filter_map(play_window).collect();
    if windows.is_empty() {
        return None;
    }
    let slow_frames = windows
        .iter()
        .any(|&(_, slow)| slow.is_some())
        .then(|| windows.iter().filter_map(|&(_, slow)| slow).sum());
    let mut fps: Vec<f64> = windows.into_iter().map(|(fps, _)| fps).collect();
    fps.sort_by(f64::total_cmp);
    let n = fps.len();
    let dips = fps.iter().filter(|&&f| f < DIP_FPS).count();
    Some(RunSummary {
        windows: n,
        median_fps: fps[n / 2],
        p10_fps: fps[n / 10],
        dip_percent: dips as f64 * 100.0 / n as f64,
        slow_frames,
    })
}

/// The fps of one presenter line, if it is a window of play, and its count of
/// frames over 100 ms when the line has one.
fn play_window(line: &str) -> Option<(f64, Option<u64>)> {
    let (head, rest) = line.split_once(" fps | ")?;
    if !rest.contains("focused=true") {
        return None;
    }
    let draws: f64 = rest
        .split_once("draws=")?
        .1
        .split(|c: char| !c.is_ascii_digit() && c != '.')
        .next()?
        .parse()
        .ok()?;
    if draws < MIN_PLAY_DRAWS {
        return None;
    }
    let fps = head.rsplit(' ').next()?.parse().ok()?;
    let slow = rest
        .split_once("slow100=")
        .and_then(|(_, v)| v.split(|c: char| !c.is_ascii_digit()).next()?.parse().ok());
    Some((fps, slow))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(fps: f64, focused: bool, draws: u32) -> String {
        format!(
            "00:37:01.000 INFO  [gpu] {fps:.1} fps | 33.3ms (prep 9.0ms, gpu 1.0ms, present 5.0ms, idle 4.0ms, thin 6.0ms, readback 0.5ms) | focused={focused} | draws={draws}, 12 dropped"
        )
    }

    #[test]
    fn counts_only_focused_windows_with_a_scene() {
        let mut log = String::from("00:36:00.000 INFO  [app] something else\n");
        for f in [30.0, 25.0, 20.0, 18.0, 14.0, 22.0, 24.0, 26.0, 28.0, 12.0] {
            log += &line(f, true, 2000);
            log.push('\n');
        }
        log += &line(60.0, true, 20); // loading screen
        log.push('\n');
        log += &line(5.0, false, 2000); // game in the background
        log.push('\n');
        let s = summarize(&log).unwrap();
        assert_eq!(s.windows, 10);
        assert_eq!(s.median_fps, 24.0);
        assert_eq!(s.p10_fps, 14.0);
        assert_eq!(s.dip_percent, 20.0);
        assert!(s.line().contains("24.0 fps median"), "{}", s.line());
    }

    #[test]
    fn adds_slow_frames_of_play_windows_only() {
        let mut log = String::new();
        for (f, slow) in [(30.0, 0), (24.0, 2), (18.0, 5)] {
            log += &line(f, true, 2000);
            log += &format!(" | slow100={slow}\n");
        }
        log += &line(60.0, true, 20); // loading screen: its hitches do not count
        log += " | slow100=9\n";
        log += &line(5.0, false, 2000); // game in the background
        log += " | slow100=4\n";
        let s = summarize(&log).unwrap();
        assert_eq!(s.windows, 3);
        assert_eq!(s.slow_frames, Some(7));
        assert!(s.line().ends_with("7 frames over 100 ms"), "{}", s.line());
    }

    #[test]
    fn older_logs_leave_slow_frames_out() {
        let mut log = String::new();
        for f in [30.0, 24.0, 18.0] {
            log += &line(f, true, 2000);
            log.push('\n');
        }
        let s = summarize(&log).unwrap();
        assert_eq!(s.slow_frames, None);
        assert!(!s.line().contains("frames over"), "{}", s.line());
    }

    #[test]
    fn pipe_note_before_slow_count_still_parses() {
        let log = line(20.0, true, 2000) + ", 12 dropped | pipe=3 making | slow100=6\n";
        assert_eq!(summarize(&log).unwrap().slow_frames, Some(6));
    }

    #[test]
    fn no_play_no_summary() {
        assert_eq!(summarize("00:00:00.000 INFO  [app] started\n"), None);
        assert_eq!(summarize(&line(60.0, true, 10)), None);
    }
}
