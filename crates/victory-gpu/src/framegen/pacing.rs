//! The frame time frame generation is given, paced the way AMD's own pacing
//! thread takes it.
//!
//! Ported from ByBogdy/victory-bogdy v1.4 (`PR #109`, GPL-3.0), whose pacing
//! side itself cites iceboerg00/larp-amd `b4cab91f` and ReVIctory PR #262:
//!
//! - The steps between the title's frames are averaged over the last
//!   [`pace_frames`] of them: one long or short frame moves the interval by a
//!   few percent, not by half (as AMD's `frame-interpolation-swap-chain`
//!   pacing thread takes the steps).
//! - The mean is the frame time FSR is given in its prepare pass
//!   ([`smooth_frame_ms`], on; `0`: the title's own frame time, as before).
//!   A lumpy frame time is paced out as judder in the generated frames.
//! - A pacer spins the last [`spin_tail`] of each wait on the clock rather
//!   than sleeping it: a sleep ends on the system's timer, a millisecond late
//!   or more. 1 ms of spin per shown picture kept one core of a 6-core
//!   processor busy, hence 200 µs since v1.4 FINAL (was 1000).
//!
//! This port has no pacer thread: AMD's frame generation swap chain is the
//! one that presents and paces the generated frames ([`crate::framegen`]
//! hands it only the frame time). So the steps and their mean are the part
//! that fits: they are taken per prepare pass, and the spin schedule is kept
//! as a pure function and tested, but spent nowhere.
//!
//! Switches: `VICTORY_FRAMEGEN_PACE_FRAMES` (8), `VICTORY_FRAMEGEN_SMOOTH_MS`
//! (on; `0`/`off`), `VICTORY_FRAMEGEN_SPIN_US` (200, at most 4000).

use std::collections::VecDeque;
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// The default step the frame time starts at when no step was measured yet
/// (a 30 fps frame), as the upstream pacer's.
const STARTING_STEP: Duration = Duration::from_micros(33_333);

/// A step is clamped to these: the title's frame may be a stall, which is not
/// the pace of the frames after it.
const SHORTEST_STEP: Duration = Duration::from_millis(4);
const LONGEST_STEP: Duration = Duration::from_millis(100);

/// A gap longer than this between two prepares is a pause (menus, loading, a
/// teardown), not a frame: the steps start again from the next one.
const PAUSE: Duration = Duration::from_millis(500);

/// Frames whose steps are averaged (`VICTORY_FRAMEGEN_PACE_FRAMES`, 8; `0` or
/// `1`: half the last step and half the interval before, as before).
fn pace_frames() -> usize {
    static N: Mutex<Option<usize>> = Mutex::new(None);
    let mut cached = N.lock().unwrap_or_else(|e| e.into_inner());
    *cached.get_or_insert_with(|| {
        parse_pace_frames(
            std::env::var("VICTORY_FRAMEGEN_PACE_FRAMES")
                .ok()
                .as_deref(),
        )
    })
}

/// The value of `VICTORY_FRAMEGEN_PACE_FRAMES`: 8 unless asked for another,
/// at most 64.
fn parse_pace_frames(value: Option<&str>) -> usize {
    value
        .and_then(|value| value.trim().parse::<usize>().ok())
        .unwrap_or(8)
        .min(64)
}

/// Whether FSR is given the paced mean as its frame time
/// (`VICTORY_FRAMEGEN_SMOOTH_MS`, on; `0`/`off`: the title's own frame time).
fn smooth_frame_ms() -> bool {
    static ON: Mutex<Option<bool>> = Mutex::new(None);
    let mut cached = ON.lock().unwrap_or_else(|e| e.into_inner());
    *cached.get_or_insert_with(|| {
        parse_smooth(std::env::var("VICTORY_FRAMEGEN_SMOOTH_MS").ok().as_deref())
    })
}

fn parse_smooth(value: Option<&str>) -> bool {
    value.is_none_or(|value| !matches!(value.trim(), "0" | "off"))
}

/// The last part of each wait of a pacer spun on the clock rather than slept
/// (`VICTORY_FRAMEGEN_SPIN_US`, 200; `0`: none; at most 4000).
fn spin_tail() -> Duration {
    static US: Mutex<Option<u64>> = Mutex::new(None);
    let mut cached = US.lock().unwrap_or_else(|e| e.into_inner());
    Duration::from_micros(*cached.get_or_insert_with(|| {
        parse_spin_us(std::env::var("VICTORY_FRAMEGEN_SPIN_US").ok().as_deref())
    }))
}

fn parse_spin_us(value: Option<&str>) -> u64 {
    value
        .and_then(|value| value.trim().parse::<u64>().ok())
        .unwrap_or(200)
        .min(4000)
}

/// How a wait for `due` from `now` is spent: slept for most of it and spun
/// for the last [`spin_tail`], as the upstream pacer thread does. None of it
/// when the deadline has already passed. (Kept and tested for parity; the
/// layer has no pacer thread to spend it: AMD's swap chain owns the pacing of
/// the generated frames.)
#[allow(dead_code)]
fn wait_plan(now: Instant, due: Instant) -> (Duration, Duration) {
    let spin = spin_tail();
    if due <= now {
        return (Duration::ZERO, Duration::ZERO);
    }
    let left = due - now;
    if left > spin {
        (left - spin, spin)
    } else {
        (Duration::ZERO, left)
    }
}

/// The mean of `steps`; none yet: the starting step.
fn mean(steps: &VecDeque<Duration>) -> Duration {
    if steps.is_empty() {
        return STARTING_STEP;
    }
    steps.iter().sum::<Duration>() / steps.len() as u32
}

/// The pacing state: the last steps between the title's frames and the
/// interval their mean gives.
#[derive(Default)]
struct Pacer {
    /// When the last frame was prepared (`None`: none yet).
    last: Option<Instant>,
    /// The last steps, at most [`pace_frames`] of them.
    steps: VecDeque<Duration>,
    /// The mean of `steps`, or [`STARTING_STEP`].
    interval: Option<Duration>,
    /// Half the last step and half the interval before: what the interval was
    /// before the mean, for `VICTORY_FRAMEGEN_PACE_FRAMES` 0/1.
    blended: Duration,
}

static PACER: Mutex<Option<Pacer>> = Mutex::new(None);

fn pacer() -> MutexGuard<'static, Option<Pacer>> {
    PACER.lock().unwrap_or_else(|e| e.into_inner())
}

impl Pacer {
    /// Starts the pacing again: the next step is measured from the one after
    /// it (a context teardown or recreate leaves a gap, not a frame), and the
    /// interval starts at [`STARTING_STEP`].
    fn reset(&mut self) {
        *self = Pacer {
            blended: STARTING_STEP,
            ..Pacer::default()
        };
    }

    /// One prepare pass at `now`: a step since the last one when it is no
    /// pause, at most the last `frames` of them kept.
    fn step(&mut self, now: Instant, frames: usize) {
        let Some(last) = self.last.replace(now) else {
            return;
        };
        let elapsed = now.saturating_duration_since(last);
        if elapsed >= PAUSE {
            // A pause is not a frame: start over from this one.
            self.steps.clear();
            self.interval = None;
            self.blended = STARTING_STEP;
            return;
        }
        let step = elapsed.clamp(SHORTEST_STEP, LONGEST_STEP);
        if frames >= 2 {
            // The mean of the last steps, as AMD's own pacing thread takes
            // them: one long frame moves the steps by a few percent.
            while self.steps.len() >= frames {
                self.steps.pop_front();
            }
            self.steps.push_back(step);
            self.interval = Some(mean(&self.steps));
        } else {
            // Half the last step and half the interval before, as before.
            self.blended = (self.blended + step) / 2;
        }
    }

    /// The frame time to give the prepare pass: the title's own `raw_ms`
    /// unless the mean is on, in which case the paced interval.
    fn frame_time(&self, raw_ms: f32, smooth: bool) -> f32 {
        if !smooth {
            return raw_ms;
        }
        match self.interval {
            Some(interval) => interval.as_secs_f32() * 1000.0,
            None if self.blended > Duration::ZERO => self.blended.as_secs_f32() * 1000.0,
            None => STARTING_STEP.as_secs_f32() * 1000.0,
        }
    }
}

/// The frame time for one prepare pass, `raw_ms` the title's own: the paced
/// mean of the last steps when that is on, else `raw_ms`.
pub(crate) fn frame_time(raw_ms: f32) -> f32 {
    let mut guard = pacer();
    let pacer = guard.get_or_insert_with(|| Pacer {
        blended: STARTING_STEP,
        ..Pacer::default()
    });
    pacer.step(Instant::now(), pace_frames());
    pacer.frame_time(raw_ms, smooth_frame_ms())
}

/// The pacing starts again: a new frame generation context (the steps before
/// its creation are not the frames it paces).
pub(crate) fn reset() {
    if let Some(pacer) = pacer().as_mut() {
        pacer.reset();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One 97 ms frame among 33 ms ones moves the interval by 8 ms, not by
    /// 32 (the upstream test).
    #[test]
    fn one_long_frame_moves_the_mean_by_its_share_only() {
        let ms = Duration::from_millis;
        let mut steps: VecDeque<Duration> = std::iter::repeat_n(ms(33), 7).collect();
        steps.push_back(ms(97));
        assert_eq!(mean(&steps), ms(41));
        assert_eq!(mean(&VecDeque::new()), STARTING_STEP);
    }

    /// The switches are read as upstream: 8 frames, smoothing on, 200 µs of
    /// spin, and the values that turn each off or bound it.
    #[test]
    fn the_pacing_switches_parse_their_values() {
        assert_eq!(parse_pace_frames(None), 8);
        assert_eq!(parse_pace_frames(Some("4")), 4);
        assert_eq!(parse_pace_frames(Some(" 0 ")), 0);
        assert_eq!(parse_pace_frames(Some("1000")), 64);
        assert_eq!(parse_pace_frames(Some("no")), 8);
        assert!(parse_smooth(None));
        assert!(parse_smooth(Some("1")));
        assert!(!parse_smooth(Some("0")));
        assert!(!parse_smooth(Some("off")));
        assert_eq!(parse_spin_us(None), 200);
        assert_eq!(parse_spin_us(Some("0")), 0);
        assert_eq!(parse_spin_us(Some("9000")), 4000);
        assert_eq!(parse_spin_us(Some("no")), 200);
    }

    /// The pacer's step: clamped, averaged over the asked number of frames,
    /// and a pause starts it over rather than being one step.
    #[test]
    fn the_pacer_averages_the_steps_and_starts_over_after_a_pause() {
        let base = Instant::now();
        let mut pacer = Pacer {
            blended: STARTING_STEP,
            ..Pacer::default()
        };
        // Steps of 10 ms, one prepare a step, over 8 frames.
        for frame in 0..8u32 {
            pacer.step(base + Duration::from_millis(10) * frame, 8);
        }
        // The first step is measured from the second (7 steps in all).
        assert_eq!(pacer.interval, Some(Duration::from_millis(10)));
        // A step under the clamp and one over it are the clamp's.
        pacer.step(base + Duration::from_millis(81), 8);
        pacer.step(base + Duration::from_millis(82), 8);
        assert!(
            pacer
                .steps
                .iter()
                .all(|step| *step >= SHORTEST_STEP && *step <= LONGEST_STEP)
        );
        // A pause is not a step: the steps start again.
        pacer.step(base + Duration::from_millis(82) + PAUSE, 8);
        assert!(pacer.steps.is_empty());
        assert_eq!(pacer.interval, None);
        assert_eq!(
            pacer.frame_time(16.0, true),
            STARTING_STEP.as_secs_f32() * 1000.0
        );
        // Off, the title's own frame time is handed over unchanged.
        assert_eq!(pacer.frame_time(16.0, false), 16.0);
    }

    /// With 0/1 frames of the mean the step is blended as before v1.4: half
    /// the last step and half the interval before.
    #[test]
    fn without_the_mean_the_step_is_blended() {
        let base = Instant::now();
        let mut pacer = Pacer {
            blended: Duration::from_millis(10),
            ..Pacer::default()
        };
        pacer.step(base, 0);
        pacer.step(base + Duration::from_millis(20), 0);
        assert_eq!(pacer.blended, Duration::from_millis(15));
        assert_eq!(pacer.interval, None);
    }

    /// The wait plan: slept up to the spun tail, then spun for it; nothing
    /// when the deadline has passed. Both parts together are the whole wait
    /// and the spin never exceeds the tail (200 µs).
    #[test]
    fn a_wait_is_slept_up_to_a_bounded_spin_tail() {
        let now = Instant::now();
        let tail = spin_tail();
        assert_eq!(tail, Duration::from_micros(200));
        let (sleep, spin) = wait_plan(now, now + Duration::from_millis(5));
        assert_eq!(sleep + spin, Duration::from_millis(5));
        assert_eq!(spin, tail);
        let (sleep, spin) = wait_plan(now, now + Duration::from_micros(50));
        assert_eq!(sleep, Duration::ZERO);
        assert_eq!(spin, Duration::from_micros(50));
        assert_eq!(wait_plan(now, now), (Duration::ZERO, Duration::ZERO));
        assert_eq!(
            wait_plan(now, now - Duration::from_millis(1)),
            (Duration::ZERO, Duration::ZERO)
        );
    }
}
