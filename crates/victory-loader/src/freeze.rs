//! Freeze forensics: when no frame has been presented for 15 s (`VICTORY_FREEZE`,
//! default 15, `0` off), write one report naming what is still running.
//!
//! It answers the three questions a frozen picture asks: which threads burned
//! CPU over a short window (one busy thread is a stuck loop; none is a
//! deadlock), where each GPU queue waits, and what the last title-facing
//! D3D12 call was. The report goes to `<data>/<title id>/temp/freeze-<unix>-<pid>.txt`
//! beside `crashes.log`, the same text is appended to `crashes.log`, and one
//! warning headline reaches the play log: raw `module+rva` stacks stay in the
//! file, not in a user-facing line.
//!
//! Cost while healthy: one thread polling a counter every second; no file, no
//! stack read, no allocation until a freeze actually happens.

use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::stacks;

/// Seconds without a present before a report (overridable by `VICTORY_FREEZE`).
const DEFAULT_FREEZE: Duration = Duration::from_secs(15);

/// How long the CPU samples are apart: enough for a spinning thread to show,
/// short enough to keep the report quick (`VICTORY_FREEZE_CPU_MS` overrides).
const CPU_WINDOW: Duration = Duration::from_secs(3);

/// `VICTORY_FREEZE`: `None` when off, the documented default otherwise.
fn freeze_after(value: Option<&str>) -> Option<Duration> {
    match value.map(str::trim) {
        None | Some("") => Some(DEFAULT_FREEZE),
        Some("0") => None,
        Some(text) => text.parse::<f64>().ok().filter(|s| *s > 0.0).map(Duration::from_secs_f64),
    }
}

fn cpu_window(value: Option<&str>) -> Duration {
    value
        .and_then(|text| text.trim().parse::<u64>().ok())
        .filter(|ms| *ms > 0)
        .map_or(CPU_WINDOW, Duration::from_millis)
}

/// The freeze report's only state: when the last presented count changed, and
/// whether this episode was already reported (one report per freeze, re-armed
/// by the next present).
#[derive(Debug)]
pub struct FreezeWatch {
    threshold: Duration,
    seen: u64,
    since: Instant,
    armed: bool,
    reported: bool,
}

impl FreezeWatch {
    #[must_use]
    pub fn new(threshold: Duration) -> Self {
        Self {
            threshold,
            seen: 0,
            since: Instant::now(),
            armed: false,
            reported: false,
        }
    }

    /// Whether the picture has stopped: `true` once per freeze episode. The
    /// first present arms it (a cold start's shader compile is not a freeze).
    pub fn tick(&mut self, presented: u64, now: Instant) -> bool {
        if !self.armed {
            if presented == 0 {
                return false;
            }
            self.armed = true;
            self.seen = presented;
            self.since = now;
            return false;
        }
        if presented != self.seen {
            self.seen = presented;
            self.since = now;
            self.reported = false;
            return false;
        }
        if !self.reported && now.duration_since(self.since) >= self.threshold {
            self.reported = true;
            return true;
        }
        false
    }
}

/// What the CPU samples say about the frozen process.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Diagnosis {
    /// No thread used the CPU in the window: nothing runs, so a deadlock.
    Deadlock,
    /// One thread used the CPU: a stuck loop (the report names it).
    Stuck,
    /// Several threads used it: work continues but no frame comes out.
    Running,
}

/// Counts the threads that used more than 10 % of the window; keys are the
/// per-thread CPU nanosecond deltas, in the report's thread order.
#[must_use]
pub fn classify(cpu_ns: &[Option<u64>], window_ns: u64) -> Diagnosis {
    let threshold = window_ns / 10;
    let busy = cpu_ns.iter().filter(|delta| delta.is_some_and(|ns| ns > threshold)).count();
    match busy {
        0 => Diagnosis::Deadlock,
        1 => Diagnosis::Stuck,
        _ => Diagnosis::Running,
    }
}

/// One thread's part of the report.
pub struct ThreadReport {
    pub id: u32,
    pub name: String,
    pub cpu_ns: Option<u64>,
    pub stack: String,
}

/// The report's headline and body: at a glance what stopped, then the queues,
/// then every thread with its CPU time and stack.
#[must_use]
pub fn report_text(
    at: u64,
    presented: u64,
    stall: Duration,
    gpu: &str,
    diagnosis: Diagnosis,
    threads: &[ThreadReport],
) -> String {
    let busy = match diagnosis {
        Diagnosis::Stuck => threads
            .iter()
            .find(|thread| thread.cpu_ns.is_some_and(|ns| ns > 0))
            .map(|thread| if thread.name.is_empty() { format!("thread {}", thread.id) } else { format!("thread {} \"{}\"", thread.id, thread.name) })
            .unwrap_or_else(|| "a thread".to_owned()),
        Diagnosis::Deadlock => "nothing is running: the threads deadlock".to_owned(),
        Diagnosis::Running => {
            let count = threads.iter().filter(|thread| thread.cpu_ns.is_some_and(|ns| ns > 0)).count();
            format!("{count} threads are still running, but no frame comes out")
        }
    };
    let mut out = String::new();
    out.push_str("VIctory freeze report\n");
    out.push_str(&format!("at (unix)              : {at}\n"));
    out.push_str(&format!("no frame presented for : {:.0} s\n", stall.as_secs_f64()));
    out.push_str(&format!("frames presented       : {presented} (not advancing)\n"));
    out.push_str(&format!(
        "what is likely         : {}\n",
        match diagnosis {
            Diagnosis::Stuck => format!("one thread is stuck in a loop: {busy}"),
            Diagnosis::Deadlock => busy.clone(),
            Diagnosis::Running => busy.clone(),
        }
    ));
    out.push_str("\nwhat the card side holds:\n");
    out.push_str(gpu);
    out.push_str("\nthreads (top frame first):\n");
    for thread in threads {
        out.push_str(&format!(
            "  thread {:<6} \"{}\" cpu over the window: {}\n",
            thread.id,
            thread.name,
            thread.cpu_ns.map_or("unknown".to_owned(), |ns| format!("{:.1} ms", ns as f64 / 1e6))
        ));
        out.push_str(&thread.stack);
    }
    out
}

/// `freeze-<unix>-<pid>.txt`, beside the crash log (the minidump name shape).
#[must_use]
pub fn freeze_file_name(unix: u64, pid: u32) -> String {
    format!("freeze-{unix}-{pid}.txt")
}

/// Samples every thread's CPU over [`CPU_WINDOW`], then reads its stack; the
/// process is frozen meanwhile, so this is the moment to spend on it.
fn capture(gpu: String, window: Duration) -> String {
    let ids = stacks::other_threads();
    let mut threads: Vec<(u32, windows_sys::Win32::Foundation::HANDLE, Option<u64>)> = ids
        .iter()
        .filter_map(|&id| stacks::open_thread(id).map(|thread| (id, thread, stacks::cpu_time(thread))))
        .collect();
    std::thread::sleep(window);
    let mut reports = Vec::with_capacity(threads.len());
    for (id, thread, before) in &mut threads {
        let cpu_ns = match (*before, stacks::cpu_time(*thread)) {
            (Some(before), Some(after)) => Some(after.saturating_sub(before).saturating_mul(100)),
            _ => None,
        };
        let name = stacks::name_of(*thread);
        let stack = stacks::stack_text(*id, *thread);
        reports.push(ThreadReport { id: *id, name, cpu_ns, stack });
        stacks::close_thread(*thread);
    }
    let cpu: Vec<Option<u64>> = reports.iter().map(|thread| thread.cpu_ns).collect();
    let diagnosis = classify(&cpu, window.as_nanos() as u64);
    report_text(
        SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs()),
        0,
        window,
        &gpu,
        diagnosis,
        &reports,
    )
}

/// Watches `presented`; on a freeze, writes one report and logs it
/// (`report_dir` is the title's temp folder, beside `crashes.log`).
pub fn watch_for_freezes(presented: fn() -> u64, gpu: fn() -> String, report_dir: PathBuf) {
    let Some(threshold) = freeze_after(std::env::var("VICTORY_FREEZE").ok().as_deref()) else {
        return;
    };
    let window = cpu_window(std::env::var("VICTORY_FREEZE_CPU_MS").ok().as_deref());
    std::thread::Builder::new()
        .name("victory-freeze-watch".to_owned())
        .spawn(move || {
            let mut watch = FreezeWatch::new(threshold);
            loop {
                std::thread::sleep(Duration::from_secs(1));
                if !watch.tick(presented(), Instant::now()) {
                    continue;
                }
                let gpu = gpu();
                let mut text = capture(gpu, window);
                let path = report_dir.join(freeze_file_name(
                    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs()),
                    std::process::id(),
                ));
                if std::fs::create_dir_all(&report_dir).is_ok() {
                    let _ = std::fs::write(&path, &text);
                }
                text.push_str(&format!("\nfile: {}\n", path.display()));
                tracing::warn!(
                    stall_s = threshold.as_secs_f64(),
                    path = %path.display(),
                    "the picture stopped updating; a freeze report is in the file (attach it to a bug report)"
                );
                crate::crash::log_crash(&format!(
                    "VIctory freeze: no frame for {:.0} s, report: {}",
                    threshold.as_secs_f64(),
                    path.display()
                ));
            }
        })
        .ok();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn instant(base: Instant, ms: u64) -> Instant {
        base + Duration::from_millis(ms)
    }

    /// One report per freeze, re-armed by the next present; never before the
    /// first present.
    #[test]
    fn a_freeze_is_reported_once_and_rearmed_by_a_present() {
        let base = Instant::now();
        let mut watch = FreezeWatch::new(Duration::from_secs(2));
        assert!(!watch.tick(0, instant(base, 0)));
        assert!(!watch.tick(1, instant(base, 1000)));
        assert!(!watch.tick(1, instant(base, 2000)));
        assert!(watch.tick(1, instant(base, 3000)));
        assert!(!watch.tick(1, instant(base, 9000)), "one report per episode");
        assert!(!watch.tick(2, instant(base, 10_000)), "re-armed by a present");
        assert!(!watch.tick(2, instant(base, 11_500)));
        assert!(watch.tick(2, instant(base, 12_500)));
    }

    #[test]
    fn the_freeze_threshold_is_seconds_and_zero_turns_it_off() {
        assert_eq!(freeze_after(None), Some(DEFAULT_FREEZE));
        assert_eq!(freeze_after(Some("")), Some(DEFAULT_FREEZE));
        assert_eq!(freeze_after(Some("0")), None);
        assert_eq!(freeze_after(Some(" 5 ")), Some(Duration::from_secs(5)));
        assert_eq!(freeze_after(Some("nonsense")), None);
        assert_eq!(cpu_window(None), CPU_WINDOW);
        assert_eq!(cpu_window(Some("500")), Duration::from_millis(500));
    }

    /// One busy thread is a stuck loop, none a deadlock, several work that
    /// still does not present.
    #[test]
    fn the_cpu_samples_say_deadlock_stuck_or_running() {
        let window = Duration::from_secs(3).as_nanos() as u64;
        assert_eq!(classify(&[None, None], window), Diagnosis::Deadlock);
        assert_eq!(classify(&[Some(100), None], window), Diagnosis::Deadlock);
        assert_eq!(classify(&[Some(2_900_000_000), None], window), Diagnosis::Stuck);
        assert_eq!(
            classify(&[Some(2_900_000_000), Some(1_500_000_000)], window),
            Diagnosis::Running
        );
    }

    #[test]
    fn the_report_names_the_stuck_thread_and_keeps_stacks_out_of_the_headline() {
        let threads = vec![
            ThreadReport {
                id: 12,
                name: "victory-send".to_owned(),
                cpu_ns: Some(2_900_000_000),
                stack: "  thread 12 start victory_gpu!send\n    #0 victory_gpu!submit\n".to_owned(),
            },
            ThreadReport { id: 13, name: String::new(), cpu_ns: Some(0), stack: String::new() },
        ];
        let text = report_text(7, 100, Duration::from_secs(15), "card: waiting for fence 4\n", Diagnosis::Stuck, &threads);
        assert!(text.contains("one thread is stuck in a loop: thread 12 \"victory-send\""), "{text}");
        assert!(text.contains("no frame presented for : 15 s"));
        assert!(text.contains("what the card side holds:"));
        assert!(text.contains("#0 victory_gpu!submit"));
        assert!(text.contains("2900.0 ms"), "cpu shown in ms: {text}");
        assert_eq!(freeze_file_name(99, 4242), "freeze-99-4242.txt");
    }
}
