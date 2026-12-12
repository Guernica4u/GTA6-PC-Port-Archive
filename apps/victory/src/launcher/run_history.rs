//! A local, bounded record of completed launcher Play sessions.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs::{self, File};
use std::io::{self, BufReader, Read, Seek, Write as _};
use std::path::{Path, PathBuf};
use std::time::Duration;

const LIMIT: usize = 20;
const MAX_FILE_BYTES: u64 = 256 * 1024;
const HEADER: &str = "ReVIctory run history (latest first)";
const SEPARATOR: &str = "\n\n---\n\n";

// Only retain settings useful for interpreting performance. The process
// environment can also contain credentials, paths, and arbitrary overrides.
const SETTINGS: &[(&str, &str, &str)] = &[
    ("Save profile", "VICTORY_SAVE_PROFILE", "Default"),
    ("D3D12 adapter selection", "VICTORY_D3D12_ADAPTER", "Auto"),
    ("Output size", "VICTORY_OUTPUT", "Game default"),
    ("Frame interval (ms)", "VICTORY_FRAME_INTERVAL_MS", "Game default"),
    ("Upscaler tier", "VICTORY_FSR_4K", "Game default"),
    ("DLSS", "VICTORY_DLSS", "Game default"),
    ("FSR version", "VICTORY_FSR_VERSION", "Game default"),
    ("FSR frame generation", "VICTORY_FSR_FRAMEGEN", "Game default"),
    ("FSR frame generation version", "VICTORY_FRAMEGEN_VERSION", "Game default"),
    ("DLSS frame generation", "VICTORY_DLSS_FRAMEGEN", "Game default"),
    ("DLSS frame generation multiplier", "VICTORY_DLSS_FG_MULT", "Game default"),
    ("Ray tracing", "VICTORY_HW_RT", "Game default"),
    ("Ray tracing preset", "VICTORY_RT_PRESET", "Game default"),
    ("Performance mode", "VICTORY_PERFORMANCE_MODE", "Game default"),
    ("Title quality overrides", "VICTORY_TITLE_QUALITY", "Game default"),
    ("HDR", "VICTORY_HDR10", "Game default"),
    ("Ultrawide", "VICTORY_ULTRAWIDE", "Game default"),
    ("LOD scale", "VICTORY_LOD_SCALE", "Game default"),
    ("Software pages", "VICTORY_SOFT_PAGES", "Game default"),
    ("Thin threads", "VICTORY_THIN_THREADS", "Auto"),
    ("Wide threads", "VICTORY_WIDE_THREADS", "Auto"),
    ("In-place updates", "VICTORY_INPLACE", "Game default"),
];

pub(super) fn path(home: &Path) -> PathBuf {
    home.join("run-history.txt")
}

pub(super) struct Run<'a> {
    pub started_utc: &'a str,
    pub elapsed: Duration,
    pub code: u32,
    pub series_s: bool,
    pub env: &'a BTreeMap<String, (String, String)>,
}

pub(super) fn utc_now() -> String {
    let mut time = windows_sys::Win32::Foundation::SYSTEMTIME::default();
    // SAFETY: GetSystemTime writes to a valid SYSTEMTIME.
    unsafe { windows_sys::Win32::System::SystemInformation::GetSystemTime(&mut time) };
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02} UTC",
        time.wYear, time.wMonth, time.wDay, time.wHour, time.wMinute, time.wSecond,
    )
}

/// The caller holds the exclusive writer for launcher output through this
/// update, so another Play session cannot overwrite that log or this history.
pub(super) fn record(home: &Path, run: Run<'_>, mut output: File) -> io::Result<()> {
    let summary = output
        .rewind()
        .ok()
        .and_then(|_| super::last_run::summarize_reader(BufReader::new(&mut output)).ok().flatten());
    append(home, &entry(run, summary))
}

fn entry(run: Run<'_>, summary: Option<super::last_run::RunSummary>) -> String {
    let console = if run.series_s { "Series S" } else { "Series X" };
    let mut entry = format!(
        "Started {}\nDuration {:.1}s | Exit {:#010X} | Console {console}\n",
        run.started_utc, run.elapsed.as_secs_f64(), run.code,
    );
    if let Some(s) = summary {
        let _ = writeln!(
            entry,
            "Frame pacing across {} focused play windows\n  Median {:.1} FPS ({:.1} ms/frame)\n  10th-percentile {:.1} FPS ({:.1} ms/frame)\n  {:.0}% of windows below 15 FPS",
            s.windows, s.median_fps, 1000.0 / s.median_fps, s.p10_fps, 1000.0 / s.p10_fps, s.dip_percent,
        );
    } else {
        entry.push_str("Frame pacing unavailable (no focused play windows in this run's output).\n");
    }
    entry.push_str("Effective launch settings (before in-game edits):\n");
    for &(label, key, fallback) in SETTINGS {
        let value = run.env.get(key).map(|(_, value)| value.as_str()).unwrap_or(fallback);
        let clean: String = value.chars().take(96).map(|c| if c.is_control() { ' ' } else { c }).collect();
        let _ = writeln!(entry, "  {label} = {clean}");
    }
    entry
}

fn append(home: &Path, entry: &str) -> io::Result<()> {
    let path = path(home);
    let mut previous = Vec::new();
    match File::open(&path) {
        Ok(file) => {
            file.take(MAX_FILE_BYTES + 1).read_to_end(&mut previous)?;
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    let mut history = format!("{HEADER}{SEPARATOR}{}", entry.trim_end());
    if previous.len() as u64 <= MAX_FILE_BYTES
        && let Ok(previous) = std::str::from_utf8(&previous)
        && let Some(previous) = previous.strip_prefix(HEADER).and_then(|s| s.strip_prefix(SEPARATOR))
    {
        for older in previous.trim_end().split(SEPARATOR).take(LIMIT - 1) {
            if history.len() + SEPARATOR.len() + older.len() >= MAX_FILE_BYTES as usize {
                break;
            }
            history.push_str(SEPARATOR);
            history.push_str(older);
        }
    }
    history.push('\n');
    let temp = path.with_extension("tmp");
    let result = (|| {
        let mut file = File::create(&temp)?;
        file.write_all(history.as_bytes())?;
        file.sync_all()?;
        drop(file);
        fs::rename(&temp, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(temp);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_only_the_latest_runs() {
        let home = tempfile::tempdir().unwrap();
        for n in 0..=LIMIT {
            append(home.path(), &format!("Run {n:02}")).unwrap();
        }
        let history = fs::read_to_string(path(home.path())).unwrap();
        let runs: Vec<_> = history.trim_end().split(SEPARATOR).skip(1).collect();
        assert_eq!(runs.len(), LIMIT);
        assert_eq!(runs[0], "Run 20");
        assert_eq!(runs[LIMIT - 1], "Run 01");
    }

    #[test]
    fn records_final_settings_and_only_current_output() {
        let home = tempfile::tempdir().unwrap();
        let output = home.path().join("output.txt");
        let env = BTreeMap::from([
            ("VICTORY_FRAME_INTERVAL_MS".into(), ("victory_frame_interval_ms".into(), "25".into())),
            ("VICTORY_SAVE_PROFILE".into(), ("VICTORY_SAVE_PROFILE".into(), "Test\n---\nProfile".into())),
            ("UNRELATED".into(), ("UNRELATED".into(), "secret".into())),
        ]);
        let run = |started_utc| Run { started_utc, elapsed: Duration::from_secs(8), code: 0, series_s: false, env: &env };
        fs::write(&output, "[gpu] 25.0 fps | 40.0ms (prep 1.0ms) | focused=true | draws=1000\n").unwrap();
        record(home.path(), run("2026-12-12 08:00:00 UTC"), File::open(&output).unwrap()).unwrap();
        fs::write(&output, "Exited before gameplay\n").unwrap();
        record(home.path(), run("2026-12-12 09:00:00 UTC"), File::open(&output).unwrap()).unwrap();
        let history = fs::read_to_string(path(home.path())).unwrap();
        let mut runs = history.split(SEPARATOR).skip(1);
        let last = runs.next().unwrap();
        assert!(last.contains("Frame pacing unavailable"));
        assert!(last.contains("Frame interval (ms) = 25"));
        assert!(last.contains("Save profile = Test --- Profile"));
        assert!(!history.contains("secret"));
        assert!(runs.next().unwrap().contains("Median 25.0 FPS (40.0 ms/frame)"));
        assert!(runs.next().is_none());
    }
}
