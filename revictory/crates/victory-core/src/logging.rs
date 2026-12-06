//! One tracing setup for every binary.
//!
//! Format: `HH:MM:SS.mmm LEVEL [tag] message fields...`
//!
//! Filter with `VICTORY_LOG` (falls back to `RUST_LOG`), e.g.
//! `VICTORY_LOG=victory_loader=trace,info`. Verbose periodic profiler dumps
//! use target [`STATS_TARGET`] (`victory::stats`) and are suppressed by
//! default; enable them with `VICTORY_STATS_LOG=1` or
//! `VICTORY_LOG=victory::stats=info,info`. Debug and trace output exist
//! only in builds with the `diagnostics` feature; a plain release build
//! logs info and above whatever the filter asks for.
//!
//! `VICTORY_LOG_FILE=<path>`: every line is added to that file too, without
//! colours (`victory play` names one for each start). The file is held to
//! [`DEFAULT_LOG_MAX`] bytes: there it becomes `<name>.1.log` (the one before
//! it is deleted) and a new one is started, so one long run keeps at most
//! twice that on disk however much it logs. `VICTORY_LOG_MAX_MB` changes the
//! piece size in MiB; `VICTORY_LOG_MAX_MB=0` keeps one unbounded file.

use std::fmt;
use std::io::{IsTerminal, Write};
use std::sync::OnceLock;

use tracing::{Event, Level, Subscriber};
use tracing_subscriber::EnvFilter;
use tracing_subscriber::filter::LevelFilter;
use tracing_subscriber::fmt::format::Writer;
use tracing_subscriber::fmt::{FmtContext, FormatEvent, FormatFields};
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::registry::LookupSpan;
use tracing_subscriber::util::SubscriberInitExt;

/// Tracing target for verbose periodic profiler/telemetry dumps.
/// Hidden by default; opt in with `VICTORY_STATS_LOG=1` or
/// `VICTORY_LOG=victory::stats=info`.
pub const STATS_TARGET: &str = "victory::stats";

/// The most verbose level this build can log.
const CAP: LevelFilter = if cfg!(feature = "diagnostics") {
    LevelFilter::TRACE
} else {
    LevelFilter::INFO
};

/// Whether verbose periodic profiler telemetry (`VICTORY_STATS_LOG=1` or an
/// explicit `victory::stats` directive in `VICTORY_LOG`/`RUST_LOG`) is active.
pub fn stats_enabled() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| {
        stats_enabled_from(
            std::env::var("VICTORY_STATS_LOG").ok().as_deref(),
            std::env::var("VICTORY_LOG")
                .or_else(|_| std::env::var("RUST_LOG"))
                .ok()
                .as_deref(),
        )
    })
}

fn stats_enabled_from(stats_env: Option<&str>, log_env: Option<&str>) -> bool {
    if let Some(v) = stats_env {
        let v = v.trim();
        if v == "1" || v.eq_ignore_ascii_case("true") || v.eq_ignore_ascii_case("yes") || v.eq_ignore_ascii_case("on") {
            return true;
        }
        if v == "0" || v.eq_ignore_ascii_case("false") || v.eq_ignore_ascii_case("no") || v.eq_ignore_ascii_case("off") {
            return false;
        }
    }
    if let Some(filter) = log_env {
        return filter_mentions_stats(filter) && !filter.contains("victory::stats=off");
    }
    false
}

fn filter_mentions_stats(filter: &str) -> bool {
    filter.split(',').any(|part| {
        let target = part.trim().split('=').next().unwrap_or("");
        target == STATS_TARGET || target == "victory::stats"
    })
}

fn build_filter(default_level: &str, log_env: Option<&str>, stats: bool) -> EnvFilter {
    let base = log_env
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(default_level);
    let spec = if !stats && !filter_mentions_stats(base) {
        format!("{base},{STATS_TARGET}=off")
    } else {
        base.to_owned()
    };
    EnvFilter::try_new(&spec).unwrap_or_else(|_| {
        let fallback = if stats {
            default_level.to_owned()
        } else {
            format!("{default_level},{STATS_TARGET}=off")
        };
        EnvFilter::new(fallback)
    })
}

pub fn init(default_level: &str) {
    let log_env = std::env::var("VICTORY_LOG")
        .or_else(|_| std::env::var("RUST_LOG"))
        .ok();
    let stats = stats_enabled();
    let filter = build_filter(default_level, log_env.as_deref(), stats);
    let stderr_ansi = std::io::stderr().is_terminal();

    let _ = tracing_subscriber::registry()
        .with(CAP)
        .with(filter)
        .with(
            tracing_subscriber::fmt::layer()
                .event_format(CompactFormat)
                .with_ansi(stderr_ansi)
                .with_writer(std::io::stderr),
        )
        .with(log_file().map(|file| {
            tracing_subscriber::fmt::layer()
                .event_format(CompactFormat)
                .with_ansi(false)
                .with_writer(std::sync::Mutex::new(file))
        }))
        .try_init();
}

/// Compact human-readable log formatter:
/// `HH:MM:SS.mmm INFO  [gpu] message key=value`
struct CompactFormat;

impl<S, N> FormatEvent<S, N> for CompactFormat
where
    S: Subscriber + for<'a> LookupSpan<'a>,
    N: for<'a> FormatFields<'a> + 'static,
{
    fn format_event(
        &self,
        ctx: &FmtContext<'_, S, N>,
        mut writer: Writer<'_>,
        event: &Event<'_>,
    ) -> fmt::Result {
        let meta = event.metadata();
        let ansi = writer.has_ansi_escapes();
        let (h, m, s, ms) = local_hms_ms();
        let tag = short_target(meta.target());
        let level = *meta.level();

        if ansi {
            let level_color = match level {
                Level::ERROR => "\x1b[1;31m",
                Level::WARN => "\x1b[33m",
                Level::INFO => "\x1b[32m",
                Level::DEBUG => "\x1b[34m",
                Level::TRACE => "\x1b[35m",
            };
            write!(
                writer,
                "\x1b[2m{h:02}:{m:02}:{s:02}.{ms:03}\x1b[0m {level_color}{:<5}\x1b[0m \x1b[36m[{tag}]\x1b[0m ",
                level.as_str()
            )?;
        } else {
            write!(
                writer,
                "{h:02}:{m:02}:{s:02}.{ms:03} {:<5} [{tag}] ",
                level.as_str()
            )?;
        }

        ctx.field_format().format_fields(writer.by_ref(), event)?;
        writeln!(writer)
    }
}

/// Maps verbose Rust module targets to concise subsystem tags.
pub fn short_target(target: &str) -> &str {
    if target == STATS_TARGET {
        return "stats";
    }
    if target == "victory_gpu::vram"
        || target.starts_with("victory_gpu::vram::")
        || target == "victory_gpu::pool"
        || target.starts_with("victory_gpu::pool::")
        || target == "victory_gpu::residency"
    {
        return "vram";
    }
    if target == "victory_gpu::pipeline" || target.starts_with("victory_gpu::pipeline::") {
        return "pipe";
    }
    if target == "victory_gpu::shader_cache" || target == "victory_shader" || target.starts_with("victory_shader::") {
        return "shader";
    }
    if target == "victory_gpu::framegen" || target.starts_with("victory_gpu::framegen::") {
        return "fg";
    }
    if target == "victory_gpu::dlss" || target.starts_with("victory_gpu::dlss::") {
        return "dlss";
    }
    if target == "victory_gpu::overlay" || target.starts_with("victory_gpu::overlay::") {
        return "ui";
    }
    if target == "victory_gpu::replay" || target.starts_with("victory_gpu::replay::") || target == "victory_replay" || target.starts_with("victory_replay::") {
        return "replay";
    }
    if target == "victory_gpu" || target.starts_with("victory_gpu::") {
        return "gpu";
    }
    if target.starts_with("victory_hle::modules::dstorage")
        || target.starts_with("victory_hle::title_stream")
        || target.starts_with("victory_hle::title_pump")
    {
        return "stream";
    }
    if target.starts_with("victory_hle::modules::audio")
        || target.starts_with("victory_hle::bink")
        || target.starts_with("victory_hle::modules::apu")
        || target.starts_with("victory_hle::modules::dsp")
    {
        return "audio";
    }
    if target.starts_with("victory_hle::modules::fidelityfx") {
        return "fsr";
    }
    if target.starts_with("victory_hle::modules::xmem") {
        return "mem";
    }
    if target.starts_with("victory_hle::modules::gameinput") {
        return "input";
    }
    if target.starts_with("victory_hle::modules::lifecycle") {
        return "life";
    }
    if target == "victory_hle" || target.starts_with("victory_hle::") {
        return "hle";
    }
    if target == "victory_loader" || target.starts_with("victory_loader::") {
        return "loader";
    }
    if target == "victory_formats" || target.starts_with("victory_formats::") {
        return "fmt";
    }
    if target == "victory_pipeline" || target.starts_with("victory_pipeline::") {
        return "cache";
    }
    if target == "victory_game" || target.starts_with("victory_game::") {
        return "game";
    }
    if target == "victory_core" || target.starts_with("victory_core::") {
        return "core";
    }
    if target == "victory" || target.starts_with("victory::") {
        return "app";
    }
    target.rsplit("::").next().unwrap_or(target)
}

#[cfg(windows)]
fn local_hms_ms() -> (u16, u16, u16, u16) {
    use windows_sys::Win32::Foundation::SYSTEMTIME;
    use windows_sys::Win32::System::SystemInformation::GetLocalTime;
    let mut st = SYSTEMTIME {
        wYear: 0,
        wMonth: 0,
        wDayOfWeek: 0,
        wDay: 0,
        wHour: 0,
        wMinute: 0,
        wSecond: 0,
        wMilliseconds: 0,
    };
    // SAFETY: `st` is a valid writable SYSTEMTIME struct.
    unsafe { GetLocalTime(&mut st) };
    (st.wHour, st.wMinute, st.wSecond, st.wMilliseconds)
}

#[cfg(not(windows))]
fn local_hms_ms() -> (u16, u16, u16, u16) {
    let dur = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    let secs = dur.as_secs() % 86_400;
    let h = (secs / 3600) as u16;
    let m = ((secs % 3600) / 60) as u16;
    let s = (secs % 60) as u16;
    let ms = dur.subsec_millis() as u16;
    (h, m, s, ms)
}

/// The default cap: the most one piece of a run's log file holds, in bytes.
/// A session of some hours writes 10 to 25 MB; a run that logs the same error
/// every frame used to grow its file until the disk was full.
const DEFAULT_LOG_MAX: u64 = 32 << 20;

/// The piece size from `VICTORY_LOG_MAX_MB` (unset or unreadable: the
/// default; `0`: no cap).
fn log_max_from_env(value: Option<&str>) -> u64 {
    match value
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .and_then(|v| v.parse::<u64>().ok())
    {
        Some(0) => 0,
        Some(mb) => mb.saturating_mul(1 << 20),
        None => DEFAULT_LOG_MAX,
    }
}

/// What one write does, given the bytes already in the current piece. Pure, so
/// the boundary cases can be tested without files.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Step {
    /// The bytes fit (or there is no cap): add them to the current piece.
    Append,
    /// They would cross the cap: rename the piece and start a new one.
    Turn,
}

/// The decision for `incoming` bytes when `written` bytes are already in the
/// current piece and the cap is `cap` (0: no cap). A piece that exactly fills
/// the cap is kept; the next byte turns it. An empty piece is never turned,
/// so one event larger than the cap is kept whole rather than moved into an
/// empty `<name>.1.log`; the cap is on the piece, not on a line.
fn step(written: u64, incoming: usize, cap: u64) -> Step {
    if cap == 0 || written == 0 {
        return Step::Append;
    }
    if written.saturating_add(incoming as u64) > cap {
        Step::Turn
    } else {
        Step::Append
    }
}

/// The earlier piece's name: `x.log` gives `x.1.log`, `x.txt` gives `x.1.txt`.
/// Whether that piece exists yet does not matter; the first turn creates it.
fn earlier_piece(path: &std::path::Path) -> std::path::PathBuf {
    match path.extension().and_then(|e| e.to_str()) {
        Some(ext) if !ext.is_empty() => path.with_extension(format!("1.{ext}")),
        _ => path.with_extension("1.log"),
    }
}

/// The log file, held to a cap: at that size it is renamed to `<name>.1.log`,
/// replacing the piece before it, and started again. A cap of 0 keeps one
/// file.
struct Capped {
    path: std::path::PathBuf,
    file: Option<std::fs::File>,
    written: u64,
    cap: u64,
}

impl Capped {
    fn new(path: std::path::PathBuf, file: std::fs::File, cap: u64) -> Self {
        // `log_file` creates the file just before opening it, so it is empty here.
        let written = file.metadata().map_or(0, |m| m.len());
        Self { path, file: Some(file), written, cap }
    }

    /// The earlier piece's name: `x.log` gives `x.1.log`.
    fn earlier(&self) -> std::path::PathBuf {
        earlier_piece(&self.path)
    }

    /// Starts the file again, the piece so far kept as the earlier one. Where
    /// it cannot be renamed (another program holds it), it is emptied instead:
    /// the size is held either way.
    fn turn(&mut self) {
        self.file = None;
        let reopen_last_words = crate::last_words::close_log_for_rotate(&self.path);
        let earlier = self.earlier();
        let renamed = std::fs::rename(&self.path, &earlier).is_ok();
        let mut open = std::fs::OpenOptions::new();
        if renamed {
            open.create(true).append(true);
        } else {
            // Emptied first, then reopened for appending, as `log_file` does:
            // `last_words` writes through a handle of its own, and a handle at
            // its own position would write over the lines it appends after
            // this turn. (Rust refuses append and truncate in one open.)
            let _ = std::fs::OpenOptions::new().create(true).write(true).truncate(true).open(&self.path);
            open.create(true).append(true);
        }
        self.file = open.open(&self.path).ok();
        if reopen_last_words {
            crate::last_words::reopen_log_after_rotate(&self.path);
        }
        self.written = 0;
        if let Some(file) = self.file.as_mut() {
            let note = if renamed {
                format!("[log] this file is held to {} MB: the lines before these are in {}\n", self.cap >> 20, earlier.display())
            } else {
                format!("[log] this file is held to {} MB: the lines before these were dropped\n", self.cap >> 20)
            };
            if file.write_all(note.as_bytes()).is_ok() {
                self.written = note.len() as u64;
            }
        }
    }
}

impl Write for Capped {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        if step(self.written, buf.len(), self.cap) == Step::Turn {
            self.turn();
        }
        // The file could not be opened again at the last turn: tried again now and then.
        if self.file.is_none() {
            self.written += buf.len() as u64;
            if self.written > 1 << 20 {
                self.written = 0;
                // Emptied then reopened for appending, as `log_file` does
                // (`last_words` has a handle of its own).
                let _ = std::fs::OpenOptions::new().create(true).write(true).truncate(true).open(&self.path);
                self.file = std::fs::OpenOptions::new().create(true).append(true).open(&self.path).ok();
            }
            return Ok(buf.len());
        }
        if let Some(file) = self.file.as_mut() {
            file.write_all(buf)?;
            self.written += buf.len() as u64;
        }
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// `VICTORY_LOG_FILE=<path>`: the same lines also go to that file (created
/// or truncated), so a run's numbers can be read afterwards. Logs carry game
/// data, so the path must be outside the repository (`policy`); a refused or
/// unopenable path is reported on stderr and the run goes on without it.
fn log_file() -> Option<Capped> {
    let path = std::path::PathBuf::from(std::env::var_os("VICTORY_LOG_FILE")?);
    if let Err(e) = crate::policy::ensure_outside_repo(&path) {
        eprintln!("VIctory: VICTORY_LOG_FILE refused: {e}");
        return None;
    }
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        let _ = std::fs::create_dir_all(dir);
    }
    // Emptied, then written at its end: `last_words` appends to it through a
    // handle of its own, and a handle that writes at its own position would
    // write over those lines.
    std::fs::File::create(&path)
        .and_then(|_| std::fs::OpenOptions::new().append(true).open(&path))
        .map_err(|e| eprintln!("VIctory: VICTORY_LOG_FILE {}: {e}", path.display()))
        .ok()
        .map(|file| Capped::new(path, file, log_max_from_env(std::env::var("VICTORY_LOG_MAX_MB").ok().as_deref())))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_verbose_targets_to_short_tags() {
        assert_eq!(short_target("victory::stats"), "stats");
        assert_eq!(short_target("victory_gpu::host"), "gpu");
        assert_eq!(short_target("victory_gpu::vram"), "vram");
        assert_eq!(short_target("victory_gpu::pipeline::make"), "pipe");
        assert_eq!(short_target("victory_shader::emit"), "shader");
        assert_eq!(short_target("victory_hle::modules::dstorage"), "stream");
        assert_eq!(short_target("victory_hle::modules::lifecycle"), "life");
        assert_eq!(short_target("victory_hle::modules::fidelityfx"), "fsr");
        assert_eq!(short_target("victory_loader::windows"), "loader");
        assert_eq!(short_target("victory::run"), "app");
        assert_eq!(short_target("some_other::module"), "module");
    }

    #[test]
    fn stats_disabled_by_default_and_enabled_by_env_or_filter() {
        assert!(!stats_enabled_from(None, None));
        assert!(!stats_enabled_from(Some("0"), None));
        assert!(!stats_enabled_from(Some("off"), Some("victory::stats=info")));
        assert!(stats_enabled_from(Some("1"), None));
        assert!(stats_enabled_from(Some("true"), None));
        assert!(stats_enabled_from(None, Some("info,victory::stats=info")));
        assert!(!stats_enabled_from(None, Some("info,victory::stats=off")));
        assert!(!stats_enabled_from(None, Some("debug")));
    }

    #[test]
    fn filter_suppresses_stats_target_unless_enabled() {
        let f_off = build_filter("info", None, false).to_string();
        assert!(f_off.contains("victory::stats=off"), "{f_off}");
        let f_on = build_filter("info", None, true).to_string();
        assert!(!f_on.contains("victory::stats=off"), "{f_on}");
    }

    #[test]
    fn rotation_is_decided_just_under_at_and_over_the_cap() {
        const CAP: u64 = 1000;
        // Just under: the line fits in the current piece.
        assert_eq!(step(900, 99, CAP), Step::Append);
        // Exactly at the cap: kept, not turned.
        assert_eq!(step(900, 100, CAP), Step::Append);
        assert_eq!(step(999, 1, CAP), Step::Append);
        // Over the cap: the current piece becomes the earlier one.
        assert_eq!(step(900, 101, CAP), Step::Turn);
        assert_eq!(step(1000, 1, CAP), Step::Turn);
        // An empty piece is never turned: one event larger than the cap stays
        // whole (a line is not split), rather than moving into an empty `.1`.
        assert_eq!(step(0, 5000, CAP), Step::Append);
    }

    #[test]
    fn a_zero_cap_disables_rotation() {
        assert_eq!(step(u64::MAX / 2, usize::MAX, 0), Step::Append);
        assert_eq!(step(0, 1, 0), Step::Append);
        // Unset: 32 MiB; 0: no cap; a value is MiB.
        assert_eq!(log_max_from_env(None), DEFAULT_LOG_MAX);
        assert_eq!(log_max_from_env(Some("0")), 0);
        assert_eq!(log_max_from_env(Some("8")), 8 << 20);
        assert_eq!(log_max_from_env(Some("nonsense")), DEFAULT_LOG_MAX);
    }

    /// The first turn has no earlier piece to replace yet: the rename creates
    /// `<name>.1.log` and the current file keeps only what was written after
    /// the turn.
    #[test]
    fn a_missing_earlier_piece_is_created_by_the_first_turn() {
        use std::io::Write;
        let dir = std::env::temp_dir().join(format!("victory-log-cap-missing-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("victory-play-x.log");
        let earlier = earlier_piece(&path);
        assert_eq!(earlier, dir.join("victory-play-x.1.log"));
        assert!(!earlier.exists(), "the fixture starts without an earlier piece");
        let file = std::fs::OpenOptions::new().create(true).append(true).open(&path).unwrap();
        let mut log = Capped::new(path.clone(), file, 1000);
        log.write_all(&[b'a'; 500]).unwrap();
        log.write_all(&[b'b'; 600]).unwrap();
        drop(log);
        assert!(earlier.exists(), "the first turn creates the earlier piece");
        let before = std::fs::read_to_string(&earlier).unwrap();
        assert!(before.ends_with(&"a".repeat(500)), "the earlier lines are kept");
        let now = std::fs::read_to_string(&path).unwrap();
        assert!(now.contains(&"b".repeat(600)), "the tail after the turn is in the new file");
        assert!(!now.contains(&"a".repeat(500)), "the earlier lines are not repeated");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// `VICTORY_LOG_MAX_MB=0` disables the cap even across writes that would
    /// otherwise turn several times.
    #[test]
    fn a_zero_cap_keeps_one_file() {
        use std::io::Write;
        let dir = std::env::temp_dir().join(format!("victory-log-cap-off-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("victory-play-x.log");
        let file = std::fs::OpenOptions::new().create(true).append(true).open(&path).unwrap();
        let mut log = Capped::new(path.clone(), file, 0);
        for _ in 0..100 {
            log.write_all(&[b'x'; 1000]).unwrap();
        }
        drop(log);
        assert_eq!(std::fs::metadata(&path).unwrap().len(), 100_000);
        assert!(!dir.join("victory-play-x.1.log").exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_log_file_is_held_to_two_pieces() {
        use std::io::Write;
        let dir = std::env::temp_dir().join(format!("victory-log-cap-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("victory-play-x.log");
        let file = std::fs::OpenOptions::new().create(true).append(true).open(&path).unwrap();
        let mut log = Capped::new(path.clone(), file, 1000);
        let line = [b'a'; 99];
        for _ in 0..500 {
            log.write_all(&line).unwrap();
            log.write_all(b"\n").unwrap();
        }
        drop(log);
        let earlier = dir.join("victory-play-x.1.log");
        let (now, before) = (std::fs::metadata(&path).unwrap().len(), std::fs::metadata(&earlier).unwrap().len());
        assert!(now <= 1000 && before <= 1000, "{now} {before}");
        assert!(now > 0 && before > 0);
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 2);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// `last_words` writes to the log file through a handle of its own, opened
    /// for appending. A turn that cannot rename the file (another program
    /// holds it) empties and reopens it: unless it reopens for appending too,
    /// the log's next line is written at the handle's own position and over a
    /// line `last_words` appended since the turn. A directory at the earlier
    /// piece's name makes the rename fail, as another program holding the file
    /// would.
    #[test]
    fn a_last_words_handle_still_appends_after_a_turn() {
        use std::io::Write;
        let dir = std::env::temp_dir().join(format!("victory-log-cap-last-words-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("victory-play-x.log");
        std::fs::create_dir(dir.join("victory-play-x.1.log")).unwrap();
        let file = std::fs::OpenOptions::new().create(true).append(true).open(&path).unwrap();
        let mut log = Capped::new(path.clone(), file, 1000);
        // As `last_words` opens it: `CreateFileW` with `FILE_APPEND_DATA`.
        let mut last_words = std::fs::OpenOptions::new().create(true).append(true).open(&path).unwrap();
        let line = [b'a'; 99];
        for _ in 0..10 {
            log.write_all(&line).unwrap();
            log.write_all(b"\n").unwrap();
        }
        // The next line is over the piece: the rename fails and the file is emptied.
        log.write_all(b"a turn\n").unwrap();
        last_words.write_all(b"last words after the turn\n").unwrap();
        log.write_all(b"logged after the turn\n").unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.ends_with("last words after the turn\nlogged after the turn\n"), "{text:?}");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
