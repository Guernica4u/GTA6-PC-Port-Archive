//! `VICTORY_INPUT_TIMING=1`: one aggregate of input timing a second, and no
//! input values ever.
//!
//! Each poll of the host records where its time went: reading the host
//! (sampling), publishing the readings (the hub's state lock), running the
//! title's device callbacks, and waiting for the locks. The title's own reads
//! record how old the newest reading was when it asked (its consumer lag).
//! Once a second the window is summarised into one `tracing::info!` line whose
//! verdict tells starvation (too few polls), slow callbacks and a lagging
//! consumer apart. The window itself is a handful of bounded atomics; with
//! `VICTORY_INPUT_TIMING` unset nothing is created or recorded.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::{Duration, Instant};

/// The poll thread's cadence (8 ms, `gameinput::POLL`).
const POLL_US: u64 = 8_000;
/// A callback longer than this per poll is what held the polls up.
const CALLBACK_US: u64 = 4_000;
/// A reading older than this when the title asks is consumer lag.
const READING_US: u64 = 32_000;
/// Reading the host this long on average is the sampler's own cost.
const SAMPLING_US: u64 = 4_000;

/// Whether `VICTORY_INPUT_TIMING` asks for the line, read once: set and not
/// `0`/`off`/`false`/`no`.
pub(crate) fn enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        std::env::var("VICTORY_INPUT_TIMING").is_ok_and(|value| {
            !matches!(
                value.trim().to_ascii_lowercase().as_str(),
                "0" | "off" | "false" | "no"
            )
        })
    })
}

/// The run's clock, so the window needs no lock to know when it began.
fn session_start() -> Instant {
    static START: OnceLock<Instant> = OnceLock::new();
    *START.get_or_init(Instant::now)
}

fn now_us() -> u64 {
    u64::try_from(session_start().elapsed().as_micros()).unwrap_or(u64::MAX)
}

/// One timing series of a window: how many samples, their sum and the worst.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Stat {
    pub(crate) samples: u64,
    pub(crate) sum_us: u64,
    pub(crate) max_us: u64,
}

impl Stat {
    /// The mean of the samples, in microseconds (`0` for none).
    pub(crate) fn avg_us(&self) -> u64 {
        self.sum_us.checked_div(self.samples).unwrap_or(0)
    }
}

/// A lock-free counter of [`Stat`]: the poll thread adds, the consumer adds
/// its read ages, and the per-second line takes a snapshot.
#[derive(Default)]
struct Counter {
    samples: AtomicU64,
    sum_us: AtomicU64,
    max_us: AtomicU64,
}

impl Counter {
    const fn new() -> Self {
        Self {
            samples: AtomicU64::new(0),
            sum_us: AtomicU64::new(0),
            max_us: AtomicU64::new(0),
        }
    }

    fn add(&self, us: u64) {
        self.samples.fetch_add(1, Relaxed);
        self.sum_us.fetch_add(us, Relaxed);
        self.max_us.fetch_max(us, Relaxed);
    }

    fn stat(&self) -> Stat {
        Stat {
            samples: self.samples.load(Relaxed),
            sum_us: self.sum_us.load(Relaxed),
            max_us: self.max_us.load(Relaxed),
        }
    }

    fn reset(&self) {
        self.samples.store(0, Relaxed);
        self.sum_us.store(0, Relaxed);
        self.max_us.store(0, Relaxed);
    }
}

/// A second's worth of input timing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Snapshot {
    pub(crate) elapsed: Duration,
    pub(crate) polls: u64,
    /// Reading the host's pads, keys and mouse.
    pub(crate) sampling: Stat,
    /// Publishing the readings into the hub's state.
    pub(crate) publication: Stat,
    /// Running the title's device callbacks.
    pub(crate) callbacks: Stat,
    /// Waiting for the hub's locks (the source and the state).
    pub(crate) lock_waits: Stat,
    /// How old the newest reading was when the title asked for it.
    pub(crate) read_ages: Stat,
}

impl Snapshot {
    /// The stage the numbers point at, or `even`.
    pub(crate) fn verdict(&self) -> &'static str {
        let elapsed_us = u64::try_from(self.elapsed.as_micros()).unwrap_or(u64::MAX);
        // Missing a quarter of the polls is the thread not being scheduled or
        // held elsewhere; a few missed are jitter.
        let expected = elapsed_us / POLL_US;
        if self.polls.saturating_mul(4) < expected.saturating_mul(3) {
            "poll starvation"
        } else if self.callbacks.max_us > CALLBACK_US {
            "callback"
        } else if self.read_ages.max_us > READING_US {
            "consumer lag"
        } else if self.sampling.avg_us() > SAMPLING_US {
            "host sampling"
        } else {
            "even"
        }
    }

    /// The one line a snapshot is logged as (microseconds shown as ms).
    pub(crate) fn line(&self) -> String {
        use std::fmt::Write;
        let elapsed_s = self.elapsed.as_secs_f64().max(1e-9);
        let polls_per_s = self.polls as f64 / elapsed_s;
        let ms = |us: u64| us as f64 / 1000.0;
        let stage = |name: &str, stat: &Stat| {
            format!(
                "{name} avg {:.1} ms max {:.1} ms",
                ms(stat.avg_us()),
                ms(stat.max_us)
            )
        };
        let mut line = format!("{polls_per_s:.0} polls/s");
        for (name, stat) in [
            ("sampling", &self.sampling),
            ("publication", &self.publication),
            ("callbacks", &self.callbacks),
            ("lock waits", &self.lock_waits),
            ("reading age", &self.read_ages),
        ] {
            let _ = write!(line, " | {}", stage(name, stat));
        }
        let _ = write!(line, " | {}", self.verdict());
        line
    }
}

/// A window of input timing, filled by the poll thread and the title's reads.
pub(crate) struct Window {
    began_us: AtomicU64,
    polls: AtomicU64,
    sampling: Counter,
    publication: Counter,
    callbacks: Counter,
    lock_waits: Counter,
    read_ages: Counter,
}

impl Window {
    fn new() -> Self {
        Self {
            began_us: AtomicU64::new(now_us()),
            polls: AtomicU64::new(0),
            sampling: Counter::new(),
            publication: Counter::new(),
            callbacks: Counter::new(),
            lock_waits: Counter::new(),
            read_ages: Counter::new(),
        }
    }

    /// One poll's timings, in microseconds.
    pub(crate) fn poll(&self, sampling_us: u64, publication_us: u64, callback_us: u64, lock_wait_us: u64) {
        self.polls.fetch_add(1, Relaxed);
        self.sampling.add(sampling_us);
        self.publication.add(publication_us);
        self.callbacks.add(callback_us);
        self.lock_waits.add(lock_wait_us);
    }

    /// The age of the reading the title has just been handed, in microseconds.
    pub(crate) fn read_age(&self, us: u64) {
        self.read_ages.add(us);
    }

    /// How long this window has been collecting.
    pub(crate) fn elapsed(&self) -> Duration {
        Duration::from_micros(now_us().saturating_sub(self.began_us.load(Relaxed)))
    }

    /// The window's numbers, and starts a new window.
    pub(crate) fn take(&self) -> Snapshot {
        let snapshot = Snapshot {
            elapsed: self.elapsed(),
            polls: self.polls.load(Relaxed),
            sampling: self.sampling.stat(),
            publication: self.publication.stat(),
            callbacks: self.callbacks.stat(),
            lock_waits: self.lock_waits.stat(),
            read_ages: self.read_ages.stat(),
        };
        self.began_us.store(now_us(), Relaxed);
        self.polls.store(0, Relaxed);
        self.sampling.reset();
        self.publication.reset();
        self.callbacks.reset();
        self.lock_waits.reset();
        self.read_ages.reset();
        snapshot
    }
}

/// The window of the current run, if `VICTORY_INPUT_TIMING` turned it on.
fn window() -> Option<&'static Window> {
    static WINDOW: OnceLock<Option<Window>> = OnceLock::new();
    WINDOW.get_or_init(|| enabled().then(Window::new)).as_ref()
}

/// Records one poll's timings; does nothing while the switch is off.
pub(crate) fn poll(sampling_us: u64, publication_us: u64, callback_us: u64, lock_wait_us: u64) {
    if let Some(window) = window() {
        window.poll(sampling_us, publication_us, callback_us, lock_wait_us);
    }
}

/// Records how old the reading the title was handed is; does nothing while
/// the switch is off.
pub(crate) fn read_age(us: u64) {
    if let Some(window) = window() {
        window.read_age(us);
    }
}

/// Once a window is a second old, logs it and starts a new one.
pub(crate) fn log_if_due() {
    let Some(window) = window() else { return };
    if window.elapsed() < Duration::from_secs(1) {
        return;
    }
    let snapshot = window.take();
    tracing::info!(
        target: "victory_hle::input_timing",
        "input timing: {}",
        snapshot.line()
    );
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::{Counter, Snapshot, Stat};

    fn stat(samples: u64, sum_us: u64, max_us: u64) -> Stat {
        Stat {
            samples,
            sum_us,
            max_us,
        }
    }

    fn snapshot(polls: u64) -> Snapshot {
        Snapshot {
            elapsed: Duration::from_secs(1),
            polls,
            sampling: stat(120, 120 * 400, 2_000),
            publication: stat(120, 120 * 40, 300),
            callbacks: stat(120, 120 * 20, 200),
            lock_waits: stat(240, 240 * 3, 40),
            read_ages: stat(240, 240 * 1_500, 8_000),
        }
    }

    #[test]
    fn a_stat_averages_its_samples_and_keeps_its_worst() {
        let counter = Counter::new();
        for us in [100, 300, 200] {
            counter.add(us);
        }
        let stat = counter.stat();
        assert_eq!(stat.samples, 3);
        assert_eq!(stat.sum_us, 600);
        assert_eq!(stat.max_us, 300);
        assert_eq!(stat.avg_us(), 200);
        counter.reset();
        assert_eq!(counter.stat(), Stat::default());
        assert_eq!(Stat::default().avg_us(), 0);
    }

    #[test]
    fn an_even_second_says_even() {
        let snapshot = snapshot(120);

        assert_eq!(snapshot.verdict(), "even");
        let line = snapshot.line();
        assert!(line.starts_with("120 polls/s"), "{line}");
        for part in [
            "sampling avg 0.4 ms max 2.0 ms",
            "publication avg 0.0 ms max 0.3 ms",
            "callbacks avg 0.0 ms max 0.2 ms",
            "lock waits avg 0.0 ms max 0.0 ms",
            "reading age avg 1.5 ms max 8.0 ms",
            "| even",
        ] {
            assert!(line.contains(part), "{part} in {line}");
        }
        // No input value, key, button or stick has any place in the line.
        for value in ["vk", "key", "button", "stick", "pad="] {
            assert!(!line.contains(value), "{value} in {line}");
        }
    }

    #[test]
    fn too_few_polls_say_starvation_before_anything_else() {
        let mut snapshot = snapshot(10);
        // A window whose callbacks were long as well: starvation wins, the
        // poll thread was not scheduled enough to see frames at all.
        snapshot.callbacks = stat(10, 10 * 8_000, 9_000);
        snapshot.read_ages = stat(10, 10 * 90_000, 100_000);

        assert_eq!(snapshot.verdict(), "poll starvation");
    }

    #[test]
    fn long_callbacks_and_old_readings_are_named() {
        let mut callbacks = snapshot(120);
        callbacks.callbacks = stat(120, 120 * 2_000, 6_000);
        assert_eq!(callbacks.verdict(), "callback");

        let mut lagging = snapshot(120);
        lagging.read_ages = stat(240, 240 * 45_000, 60_000);
        assert_eq!(lagging.verdict(), "consumer lag");

        let mut sampling = snapshot(120);
        sampling.sampling = stat(120, 120 * 7_000, 9_000);
        assert_eq!(sampling.verdict(), "host sampling");
    }

    #[test]
    fn a_window_takes_its_numbers_and_starts_again() {
        let window = super::Window::new();
        window.poll(1_000, 100, 50, 10);
        window.poll(3_000, 300, 150, 30);
        window.read_age(2_500);

        let first = window.take();

        assert_eq!(first.elapsed.as_secs(), 0);
        assert_eq!(first.polls, 2);
        assert_eq!(first.sampling.max_us, 3_000);
        assert_eq!(first.sampling.avg_us(), 2_000);
        assert_eq!(first.publication.max_us, 300);
        assert_eq!(first.callbacks.max_us, 150);
        assert_eq!(first.lock_waits.max_us, 30);
        assert_eq!(first.read_ages.samples, 1);
        let second = window.take();
        assert_eq!(second.polls, 0, "the new window starts empty");
        assert_eq!(second.sampling, Stat::default());
        assert_eq!(second.read_ages, Stat::default());
    }
}
