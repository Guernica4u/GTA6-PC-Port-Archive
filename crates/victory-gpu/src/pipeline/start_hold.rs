//! `VICTORY_START_HOLD_MS`: the title's first presents show the compile
//! banner while host pipelines are still being made, instead of a frame whose
//! draws were dropped for want of them.
//!
//! Auto-warm (#214) fills the driver's cache before the title starts, so the
//! queue is usually empty at the first present; this is the in-engine hold for
//! what remains. The switch is 0 (off) unless asked for, so a lap can turn it
//! on.
//!
//! The title itself runs on: a held present shows the banner on black instead
//! of the title's picture, and returns, so no worker thread is blocked and no
//! lock a worker needs is held (the queue's counters are plain atomics). The
//! title's hang watchdog is not touched either: the hold never waits. It lasts
//! until the queue is empty or until the switch's cap has passed since the
//! title's first present, whichever comes first.

use std::time::{Duration, Instant};

/// The switch's value in milliseconds (`VICTORY_START_HOLD_MS`); unset, `0`,
/// or anything that is not a number is off.
pub(crate) fn cap_from(raw: Option<&str>) -> Duration {
    let millis = raw
        .and_then(|value| value.trim().parse::<u64>().ok())
        .unwrap_or(0);
    Duration::from_millis(millis)
}

/// Why a present shows the title's frame rather than the compile banner.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Reason {
    /// The switch is 0 or unset.
    Off,
    /// The host pipeline queue is empty.
    Drained,
    /// The switch's cap passed since the title's first present.
    Expired,
    /// The compile banner is off (`VICTORY_PIPELINE_BANNER=0`).
    NoBanner,
    /// The swap chain is a frame generation one (FFX or DLSS-G).
    FrameGeneration,
    /// A frame is being saved (diagnostics).
    #[cfg(feature = "diagnostics")]
    Capture,
    /// A replay is being recorded (diagnostics).
    #[cfg(feature = "diagnostics")]
    Recording,
    /// The overlay's painter could not be made, so no banner can be drawn.
    NoPainter,
}

impl Reason {
    fn text(self) -> &'static str {
        match self {
            Reason::Off => "VICTORY_START_HOLD_MS is 0 or unset",
            Reason::Drained => "the host pipeline queue is empty",
            Reason::Expired => "the cap given by VICTORY_START_HOLD_MS elapsed",
            Reason::NoBanner => "the compile banner is off (VICTORY_PIPELINE_BANNER=0)",
            Reason::FrameGeneration => "the swap chain is frame generation's",
            #[cfg(feature = "diagnostics")]
            Reason::Capture => "a frame is being saved",
            #[cfg(feature = "diagnostics")]
            Reason::Recording => "a replay is being recorded",
            Reason::NoPainter => "the overlay could not draw the banner",
        }
    }
}

/// What a present does with the title's frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Decision {
    /// Present the compile banner frame instead of the title's.
    Hold,
    /// Present the title's frame.
    Pass(Reason),
}

/// What the clock and the queue alone say about this present: `cap` is 0 (off)
/// unless `VICTORY_START_HOLD_MS` asked for a hold, `elapsed` is since the
/// title's first present (the hold's window), and `remaining` counts the host
/// pipelines queued or being made.
pub(crate) fn decide(cap: Duration, elapsed: Duration, remaining: u64) -> Decision {
    if cap.is_zero() {
        return Decision::Pass(Reason::Off);
    }
    if remaining == 0 {
        return Decision::Pass(Reason::Drained);
    }
    if elapsed >= cap {
        return Decision::Pass(Reason::Expired);
    }
    Decision::Hold
}

/// What a present is to do, and the line to log for it.
pub(crate) enum Step {
    /// Present the compile banner frame; `line` is the start line or a
    /// once-a-second tick.
    Hold(Option<String>),
    /// Present the title's frame; `line` says a hold ended or was given up.
    Pass(Option<String>),
}

/// What the hold did over the run.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Counters {
    /// Presents that showed the compile banner.
    pub(crate) held_frames: u64,
    /// Holds begun.
    pub(crate) starts: u64,
    /// Once-a-second lines written during holds.
    pub(crate) ticks: u64,
    /// Holds ended (drained, cap elapsed, or given up while showing).
    pub(crate) ends: u64,
    /// Holds never begun, for one of [`Reason`]'s.
    pub(crate) given_up: u64,
}

/// The hold, present by present.
pub(crate) struct Hold {
    cap: Duration,
    /// The title's first present: the switch's cap counts from here.
    began: Instant,
    /// Since when the hold now on has shown the banner (`None` between holds).
    holding_since: Option<Instant>,
    last_tick: Instant,
    /// Frames of the hold now on.
    held: u64,
    counters: Counters,
    /// The hold is not tried again this run, for this reason.
    stopped: Option<Reason>,
}

impl Hold {
    /// A hold whose window opens at the title's first present, `now`.
    pub(crate) fn new(now: Instant, cap: Duration) -> Hold {
        if !cap.is_zero() {
            tracing::info!(
                cap_ms = cap.as_millis() as u64,
                "start hold: the title's first presents show the compile banner while host pipelines are being made (VICTORY_START_HOLD_MS)"
            );
        }
        Hold {
            cap,
            began: now,
            holding_since: None,
            last_tick: now,
            held: 0,
            counters: Counters::default(),
            stopped: None,
        }
    }

    #[cfg(test)]
    pub(crate) fn counters(&self) -> Counters {
        self.counters
    }

    /// This present, with `remaining` host pipelines queued or being made;
    /// `veto` is the first reason the banner frame cannot be presented, if
    /// any.
    pub(crate) fn step(&mut self, now: Instant, remaining: u64, veto: Option<Reason>) -> Step {
        if self.stopped.is_some() || self.cap.is_zero() {
            return Step::Pass(None);
        }
        let elapsed = now.saturating_duration_since(self.began);
        match decide(self.cap, elapsed, remaining) {
            Decision::Pass(reason) => Step::Pass(self.end(now, reason)),
            Decision::Hold => {
                if let Some(reason) = veto {
                    // The banner cannot be shown for the rest of the run (the
                    // overlay failed, or the banner is off, or frame generation
                    // owns the swap chain): give up instead of presenting black.
                    self.stopped = Some(reason);
                    return Step::Pass(match self.end(now, reason) {
                        Some(line) => Some(line),
                        None => {
                            self.counters.given_up += 1;
                            Some(given_up_line(reason))
                        }
                    });
                }
                self.hold(now, remaining)
            }
        }
    }

    /// The hold shows the banner on this present.
    fn hold(&mut self, now: Instant, remaining: u64) -> Step {
        self.counters.held_frames += 1;
        self.held += 1;
        match self.holding_since {
            None => {
                self.holding_since = Some(now);
                self.last_tick = now;
                self.counters.starts += 1;
                Step::Hold(Some(start_line(remaining, self.cap)))
            }
            Some(since) => {
                if now.saturating_duration_since(self.last_tick) < Duration::from_secs(1) {
                    return Step::Hold(None);
                }
                self.last_tick = now;
                self.counters.ticks += 1;
                Step::Hold(Some(tick_line(
                    remaining,
                    now.saturating_duration_since(since),
                    self.held,
                )))
            }
        }
    }

    /// Ends the hold now on, if any, with the line to log.
    fn end(&mut self, now: Instant, reason: Reason) -> Option<String> {
        let since = self.holding_since.take()?;
        let held = std::mem::take(&mut self.held);
        self.counters.ends += 1;
        Some(end_line(reason, held, now.saturating_duration_since(since)))
    }
}

fn start_line(remaining: u64, cap: Duration) -> String {
    format!(
        "start hold: showing the compile banner while {remaining} host pipelines are made (VICTORY_START_HOLD_MS={})",
        cap.as_millis()
    )
}

fn tick_line(remaining: u64, elapsed: Duration, held: u64) -> String {
    format!(
        "start hold: {remaining} host pipelines still being made, {} ms into the hold ({held} frames)",
        elapsed.as_millis()
    )
}

fn end_line(reason: Reason, held: u64, elapsed: Duration) -> String {
    format!(
        "start hold over after {held} frames in {} ms: {}",
        elapsed.as_millis(),
        reason.text()
    )
}

fn given_up_line(reason: Reason) -> String {
    format!("start hold not shown: {}", reason.text())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The four cases the switch is decided on: work and room under the cap
    /// holds; an empty queue presents the title's frame; a cap of 0 is off;
    /// a cap that has elapsed gives up.
    #[test]
    fn a_present_holds_only_under_the_cap_and_with_pipelines_left() {
        let cap = Duration::from_millis(4000);
        assert_eq!(decide(cap, Duration::ZERO, 3), Decision::Hold);
        assert_eq!(decide(cap, Duration::from_millis(3999), 1), Decision::Hold);
        assert_eq!(
            decide(cap, Duration::from_millis(1), 0),
            Decision::Pass(Reason::Drained)
        );
        assert_eq!(
            decide(Duration::ZERO, Duration::ZERO, 7),
            Decision::Pass(Reason::Off)
        );
        assert_eq!(
            decide(cap, Duration::from_millis(4000), 2),
            Decision::Pass(Reason::Expired)
        );
        assert_eq!(
            decide(cap, Duration::from_secs(9), 2),
            Decision::Pass(Reason::Expired)
        );
    }

    /// The switch is off unless a number of milliseconds asks for it.
    #[test]
    fn the_switch_is_off_unless_asked_for_in_milliseconds() {
        assert!(cap_from(None).is_zero());
        assert!(cap_from(Some("0")).is_zero());
        assert!(cap_from(Some(" 0 ")).is_zero());
        assert_eq!(cap_from(Some("1500")), Duration::from_millis(1500));
        assert_eq!(cap_from(Some(" 2500 ")), Duration::from_millis(2500));
        // Not a number: no hold, as unset.
        assert!(cap_from(Some("soon")).is_zero());
        assert!(cap_from(Some("-1")).is_zero());
        assert!(cap_from(Some("")).is_zero());
    }

    /// The start line, a tick line each second (pipelines left, ms into the
    /// hold) and the end line, with the counters they come with.
    #[test]
    fn a_hold_logs_its_start_each_second_and_its_end() {
        let t0 = Instant::now();
        let cap = Duration::from_millis(10_000);
        let mut hold = Hold::new(t0, cap);

        let Step::Hold(Some(start)) = hold.step(t0, 12, None) else {
            panic!("the first present with work under the cap is a hold")
        };
        assert!(start.contains("12"), "{start}");
        assert!(start.contains("10000"), "{start}");

        // Under a second of holding: no line.
        assert!(matches!(
            hold.step(t0 + Duration::from_millis(800), 11, None),
            Step::Hold(None)
        ));

        let Step::Hold(Some(tick)) = hold.step(t0 + Duration::from_millis(1000), 10, None) else {
            panic!("a second into the hold writes the tick line")
        };
        assert!(tick.contains("10"), "{tick}");
        assert!(tick.contains("1000"), "{tick}");

        // The queue drains: the end says for how long and how many frames.
        let Step::Pass(Some(end)) = hold.step(t0 + Duration::from_millis(1500), 0, None) else {
            panic!("an empty queue ends the hold with its line")
        };
        assert!(end.contains("3 frames"), "{end}");
        assert!(end.contains("1500"), "{end}");
        assert!(end.contains("queue is empty"), "{end}");

        let counters = hold.counters();
        assert_eq!(
            counters,
            Counters { held_frames: 3, starts: 1, ticks: 1, ends: 1, given_up: 0 }
        );

        // Nothing more to say while the queue stays empty.
        assert!(matches!(
            hold.step(t0 + Duration::from_millis(1600), 0, None),
            Step::Pass(None)
        ));
    }

    /// The cap ends a hold that work remains behind, and the window is over.
    #[test]
    fn the_cap_ends_the_hold_and_the_window_closes() {
        let t0 = Instant::now();
        let mut hold = Hold::new(t0, Duration::from_millis(2000));
        assert!(matches!(hold.step(t0, 5, None), Step::Hold(Some(_))));
        // Under the cap: held (with the tick line at the second).
        assert!(matches!(
            hold.step(t0 + Duration::from_millis(1999), 5, None),
            Step::Hold(_)
        ));
        let Step::Pass(Some(end)) = hold.step(t0 + Duration::from_millis(2000), 5, None) else {
            panic!("the cap elapsing ends the hold")
        };
        assert!(end.contains("elapsed"), "{end}");
        assert_eq!(hold.counters().ends, 1);
        // Work remains, but the cap's window has passed: no hold again.
        assert!(matches!(
            hold.step(t0 + Duration::from_millis(2500), 5, None),
            Step::Pass(None)
        ));
        assert_eq!(hold.counters().starts, 1);
    }

    /// A hold that is showing the banner gives up (and says why) when the
    /// banner cannot be drawn; it is not tried again.
    #[test]
    fn a_hold_showing_the_banner_gives_up_with_its_reason() {
        let t0 = Instant::now();
        let mut hold = Hold::new(t0, Duration::from_millis(5000));
        let Step::Hold(Some(start)) = hold.step(t0, 4, None) else {
            panic!("the first present holds")
        };
        assert!(start.contains("4"));
        let Step::Pass(Some(end)) = hold.step(
            t0 + Duration::from_millis(100),
            4,
            Some(Reason::NoBanner),
        ) else {
            panic!("a hold given up while showing writes its end line")
        };
        assert!(end.contains("compile banner is off"), "{end}");
        assert_eq!(hold.counters().ends, 1);
        assert_eq!(hold.counters().given_up, 0);
        assert!(matches!(
            hold.step(t0 + Duration::from_millis(200), 4, None),
            Step::Pass(None)
        ));
    }

    /// A hold that could not show the banner at all says why once, and no
    /// start line was written.
    #[test]
    fn a_hold_never_shown_is_given_up_once() {
        let t0 = Instant::now();
        let mut hold = Hold::new(t0, Duration::from_millis(5000));
        let Step::Pass(Some(line)) = hold.step(t0, 4, Some(Reason::FrameGeneration)) else {
            panic!("a hold that cannot be drawn passes the present with its line")
        };
        assert!(line.contains("frame generation"), "{line}");
        let counters = hold.counters();
        assert_eq!(counters.starts, 0);
        assert_eq!(counters.given_up, 1);
        assert_eq!(counters.held_frames, 0);
        // Not tried again this run.
        assert!(matches!(
            hold.step(t0 + Duration::from_millis(100), 4, None),
            Step::Pass(None)
        ));
    }

    /// The queue draining ends the hold, but more work inside the cap's window
    /// (the next loading batch) shows the banner again.
    #[test]
    fn a_later_batch_is_held_again_inside_the_cap() {
        let t0 = Instant::now();
        let mut hold = Hold::new(t0, Duration::from_millis(3000));
        assert!(matches!(hold.step(t0, 2, None), Step::Hold(Some(_))));
        assert!(matches!(
            hold.step(t0 + Duration::from_millis(500), 0, None),
            Step::Pass(Some(_))
        ));
        assert!(matches!(
            hold.step(t0 + Duration::from_millis(1000), 3, None),
            Step::Hold(Some(_))
        ));
        let counters = hold.counters();
        assert_eq!(counters.starts, 2);
        assert_eq!(counters.ends, 1);
        assert_eq!(counters.held_frames, 2);
    }

    /// A switch of 0 presents the title's frame and says nothing.
    #[test]
    fn a_switch_of_zero_presents_the_title_frame_and_logs_nothing() {
        let t0 = Instant::now();
        let mut hold = Hold::new(t0, Duration::ZERO);
        assert!(matches!(hold.step(t0, 5, None), Step::Pass(None)));
        assert!(matches!(
            hold.step(t0 + Duration::from_millis(100), 5, Some(Reason::NoBanner)),
            Step::Pass(None)
        ));
        assert_eq!(hold.counters(), Counters::default());
    }
}
