//! Where deferred direct-framegen presents go among the next frame's submissions:
//! at 2× (`steps = 1`), the real frame goes after `ceil(f * W)` lists aiming at
//! half a frame (`1/2`); at 3×–6× (`steps = 2..=5`), each extra generated frame
//! and then the real frame go at evenly spaced targets `step / (steps + 1)`.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Trigger {
    Units,
    Title,
    Idle,
    /// Shown before anything else changes (no pacing to learn from).
    Flush,
}

const ALPHA: f64 = 0.2;
const GAIN: f64 = 0.25;
const F_LEAST: f64 = 0.2;
const F_MOST: f64 = 0.8;
const F_MULTI_LEAST: f64 = 0.05;
const F_MULTI_MOST: f64 = 0.95;
const DELTA_MOST: f64 = 0.2;
/// A longer interval between landings is a pause, not a frame.
const LONGEST_MS: f64 = 250.0;
/// Deferred this long, it goes at the next idle look whatever the card does.
const STALE: Duration = Duration::from_millis(250);
const KEPT: usize = 8;

pub(crate) struct Slot {
    period_ms: Option<f64>,
    cost_ms: Option<f64>,
    delta: f64,
    /// Units submitted when the last generating list was sent.
    base: Option<u64>,
    /// Generating lists sent and not landed, by submission number.
    flying: VecDeque<u64>,
    landings: VecDeque<(u64, Instant)>,
    last_landing: Option<Instant>,
    pending: Option<Pending>,
    feedback: VecDeque<Feedback>,
    stats: Stats,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Pending {
    fg: u64,
    since: Instant,
    base_units: u64,
    width: Option<u64>,
    /// Next deferred step to present (`1..=steps`; `steps` is the real frame).
    step: usize,
    steps: usize,
}

struct Feedback {
    fg: u64,
    /// The last submission before the real present: it lands right before it.
    after: u64,
    /// Target fraction of the frame period for the real present (`steps / (steps + 1)`).
    target: f64,
    real: Option<Instant>,
}

fn target(step: usize, steps: usize) -> f64 {
    let steps = steps.max(1);
    step.clamp(1, steps) as f64 / (steps + 1) as f64
}

#[derive(Default, Clone, Copy, Debug, PartialEq)]
pub(crate) struct Stats {
    pub(crate) units: u64,
    pub(crate) title: u64,
    pub(crate) idle: u64,
    pub(crate) flush: u64,
    pub(crate) f_sum: f64,
    pub(crate) w_sum: u64,
    pub(crate) frames: u64,
    pub(crate) gap_ms_sum: f64,
    pub(crate) half_ms_sum: f64,
    pub(crate) gaps: u64,
}

impl Slot {
    pub(crate) const fn new() -> Self {
        Self {
            period_ms: None,
            cost_ms: None,
            delta: 0.0,
            base: None,
            flying: VecDeque::new(),
            landings: VecDeque::new(),
            last_landing: None,
            pending: None,
            feedback: VecDeque::new(),
            stats: Stats {
                units: 0,
                title: 0,
                idle: 0,
                flush: 0,
                f_sum: 0.0,
                w_sum: 0,
                frames: 0,
                gap_ms_sum: 0.0,
                half_ms_sum: 0.0,
                gaps: 0,
            },
        }
    }

    #[cfg(test)]
    pub(crate) fn fraction(&self) -> f64 {
        self.fraction_for(1, 1)
    }

    pub(crate) fn fraction_for(&self, step: usize, steps: usize) -> f64 {
        let aim_target = target(step, steps);
        let (least, most) = if steps <= 1 {
            (F_LEAST, F_MOST)
        } else {
            (F_MULTI_LEAST, F_MULTI_MOST)
        };
        let aim = match self.period_ms {
            None => aim_target,
            Some(t) => {
                let rest = t - self.cost_ms.unwrap_or(0.0);
                if rest <= aim_target * t {
                    most
                } else {
                    (aim_target * t) / rest
                }
            }
        };
        (aim + self.delta).clamp(least, most)
    }

    fn due_for(&self, base_units: u64, width: Option<u64>, step: usize, steps: usize) -> u64 {
        let f = self.fraction_for(step, steps);
        match width {
            Some(w) if w > 0 => base_units + (f * w as f64).ceil() as u64,
            _ => u64::MAX,
        }
    }

    /// The unit count the first deferred frame is due at (`steps == 1` for 2×;
    /// `steps == count` for 3×–6×); `u64::MAX` leaves it to the title's present
    /// or the idle look.
    pub(crate) fn sent_many(&mut self, fg: u64, units: u64, now: Instant, steps: usize) -> u64 {
        let steps = steps.max(1);
        let width = self.base.map(|b| units.saturating_sub(b));
        self.base = Some(units);
        self.flying.push_back(fg);
        while self.flying.len() > KEPT {
            self.flying.pop_front();
        }
        let f_real = self.fraction_for(steps, steps);
        self.pending = Some(Pending {
            fg,
            since: now,
            base_units: units,
            width,
            step: 1,
            steps,
        });
        self.stats.frames += 1;
        self.stats.f_sum += f_real;
        if let Some(w) = width.filter(|&w| w > 0) {
            self.stats.w_sum += w;
        }
        self.due_for(units, width, 1, steps)
    }

    /// Convenience for 2× (`steps = 1`).
    #[cfg(test)]
    pub(crate) fn sent(&mut self, fg: u64, units: u64, now: Instant) -> u64 {
        self.sent_many(fg, units, now, 1)
    }

    /// Advances past an intermediate deferred generated frame (`step < steps`)
    /// and returns the unit count at which the next deferred frame is due.
    pub(crate) fn step_presented(&mut self) -> u64 {
        let Some(p) = &mut self.pending else {
            return u64::MAX;
        };
        if p.step < p.steps {
            p.step += 1;
        }
        let (base_units, width, step, steps) = (p.base_units, p.width, p.step, p.steps);
        self.due_for(base_units, width, step, steps)
    }

    /// After a frame without generating, the next width and landing interval would span two frames.
    pub(crate) fn broken(&mut self) {
        self.base = None;
        self.last_landing = None;
    }

    /// Submissions up to `number` landed at `at`.
    pub(crate) fn landed(&mut self, number: u64, at: Instant) {
        while let Some(&fg) = self.flying.front()
            && fg <= number
        {
            self.flying.pop_front();
            if let Some(last) = self.last_landing {
                let ms = at.saturating_duration_since(last).as_secs_f64() * 1e3;
                if ms > 0.0 && ms <= LONGEST_MS {
                    self.period_ms = Some(match self.period_ms {
                        Some(t) => t + ALPHA * (ms - t),
                        None => ms,
                    });
                }
            }
            self.last_landing = Some(at);
            self.landings.push_back((fg, at));
            while self.landings.len() > KEPT {
                self.landings.pop_front();
            }
        }
        for fb in &mut self.feedback {
            if fb.real.is_none() && fb.after <= number {
                fb.real = Some(at);
            }
        }
        self.learn();
    }

    /// The lowest submission number a landing has to reach to matter.
    pub(crate) fn watching(&self) -> u64 {
        let fg = self.flying.front().copied();
        let after = self
            .feedback
            .iter()
            .filter(|fb| fb.real.is_none())
            .map(|fb| fb.after)
            .min();
        fg.into_iter().chain(after).min().unwrap_or(u64::MAX)
    }

    pub(crate) fn landing(&self, fg: u64) -> Option<Instant> {
        self.landings.iter().find(|l| l.0 == fg).map(|l| l.1)
    }

    pub(crate) fn idle_due(&self, now: Instant, caught_up: bool) -> bool {
        let Some(p) = self.pending else {
            return false;
        };
        if now.saturating_duration_since(p.since) >= STALE {
            return true;
        }
        if !caught_up {
            return false;
        }
        // (Its landing can be missed when it landed before it was watched for.)
        let landed = self.landing(p.fg).unwrap_or(p.since);
        let delay =
            Duration::from_secs_f64(self.period_ms.unwrap_or(0.0) * target(p.step, p.steps) / 1e3);
        now.saturating_duration_since(landed) >= delay
    }

    /// Maximum wait until [`Self::idle_due`] could become true (`None` when
    /// nothing is deferred). Lets `victory-submit` sleep cleanly instead of
    /// polling every 1 ms while a direct-framegen present is deferred.
    pub(crate) fn idle_wait(&self, now: Instant, caught_up: bool) -> Option<Duration> {
        let p = self.pending?;
        let until_stale = STALE.saturating_sub(now.saturating_duration_since(p.since));
        if until_stale.is_zero() {
            return Some(Duration::ZERO);
        }
        if !caught_up {
            // `framegen::landed` wakes `victory-submit` when the GPU catches
            // up (`finished >= started`); cap fallback sleep at 16 ms.
            return Some(until_stale.min(Duration::from_millis(16)));
        }
        let landed = self.landing(p.fg).unwrap_or(p.since);
        let delay =
            Duration::from_secs_f64(self.period_ms.unwrap_or(0.0) * target(p.step, p.steps) / 1e3);
        let until_delay = delay.saturating_sub(now.saturating_duration_since(landed));
        Some(until_delay.min(until_stale))
    }

    pub(crate) fn presented(&mut self, trigger: Trigger, now: Instant, after: u64, finished: u64) {
        let Some(p) = self.pending.take() else {
            return;
        };
        match trigger {
            Trigger::Units => self.stats.units += 1,
            Trigger::Title => self.stats.title += 1,
            Trigger::Idle => self.stats.idle += 1,
            Trigger::Flush => {
                self.stats.flush += 1;
                return;
            }
        }
        self.feedback.push_back(Feedback {
            fg: p.fg,
            after,
            target: target(p.steps, p.steps),
            real: (finished >= after).then_some(now),
        });
        while self.feedback.len() > 4 {
            self.feedback.pop_front();
        }
        self.learn();
    }

    fn learn(&mut self) {
        while let Some(fb) = self.feedback.front()
            && let Some(real) = fb.real
        {
            let (fg, fb_target) = (fb.fg, fb.target);
            self.feedback.pop_front();
            let (Some(landed), Some(t)) = (self.landing(fg), self.period_ms) else {
                continue;
            };
            let gap = real.saturating_duration_since(landed).as_secs_f64() * 1e3;
            self.stats.gap_ms_sum += gap;
            self.stats.half_ms_sum += t * fb_target;
            self.stats.gaps += 1;
            let error = gap / t - fb_target;
            self.delta = (self.delta - GAIN * error).clamp(-DELTA_MOST, DELTA_MOST);
        }
    }

    pub(crate) fn cost(&mut self, ms: f64) {
        if ms.is_finite() && ms >= 0.0 {
            self.cost_ms = Some(match self.cost_ms {
                Some(c) => c + ALPHA * (ms - c),
                None => ms,
            });
        }
    }

    pub(crate) fn take_stats(&mut self) -> Stats {
        std::mem::take(&mut self.stats)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(n: f64) -> Duration {
        Duration::from_secs_f64(n / 1e3)
    }

    fn settled(slot: &mut Slot, t0: Instant, t: f64, frames: u64) -> Instant {
        let mut at = t0;
        for n in 0..frames {
            slot.sent(n * 10, n * 100, at);
            at += ms(t);
            slot.landed(n * 10, at);
            slot.presented(Trigger::Flush, at, n * 10, n * 10);
        }
        at
    }

    #[test]
    fn aims_at_half_a_frame_of_the_work_after_the_generating_list() {
        let mut slot = Slot::new();
        assert_eq!(slot.fraction(), 0.5, "nothing known: half");
        let t0 = Instant::now();
        settled(&mut slot, t0, 30.0, 40);
        assert!((slot.period_ms.unwrap() - 30.0).abs() < 0.01);
        // f* = (T/2) / (T - c)
        slot.cost(6.0);
        assert!((slot.fraction() - 15.0 / 24.0).abs() < 1e-9);
        slot.cost_ms = Some(20.0);
        assert_eq!(
            slot.fraction(),
            F_MOST,
            "most of the frame is ours: as late as allowed"
        );
    }

    #[test]
    fn due_after_a_share_of_the_last_frames_lists() {
        let mut slot = Slot::new();
        let t0 = Instant::now();
        assert_eq!(slot.sent(1, 100, t0), u64::MAX, "no width yet");
        slot.presented(Trigger::Title, t0, 1, 0);
        // 40 lists in the frame: due after 20 more.
        assert_eq!(slot.sent(2, 140, t0), 160);
        slot.presented(Trigger::Units, t0, 2, 0);
        // A share rounds up.
        let mut short = Slot::new();
        short.sent(1, 0, t0);
        assert_eq!(short.sent(2, 3, t0), 5);
        // A frame without generating breaks the width.
        slot.broken();
        assert_eq!(slot.sent(3, 500, t0), u64::MAX);
        assert_eq!(slot.stats.units + slot.stats.title, 2);
    }

    #[test]
    fn the_idle_look_waits_for_the_card_and_half_a_frame() {
        let mut slot = Slot::new();
        let t0 = Instant::now();
        let at = settled(&mut slot, t0, 20.0, 10);
        slot.sent(500, 1000, at);
        assert!(!slot.idle_due(at + ms(9.0), false), "the card is busy");
        let landed = at + ms(20.0);
        slot.landed(500, landed);
        assert!(!slot.idle_due(landed + ms(15.0), false), "the card is busy");
        assert!(!slot.idle_due(landed + ms(9.0), true));
        assert!(slot.idle_due(landed + ms(10.5), true));
        assert!(slot.idle_due(at + STALE, false), "never held for good");
        slot.presented(Trigger::Idle, landed + ms(10.5), 500, 500);
        assert!(slot.pending.is_none());
        assert!(!slot.idle_due(landed + ms(30.0), true));
    }

    #[test]
    fn learns_from_where_the_real_frames_landed() {
        let mut slot = Slot::new();
        let t0 = Instant::now();
        let mut at = settled(&mut slot, t0, 20.0, 20);
        let start = slot.fraction();
        // Real frames land a quarter frame after the generated ones: too early.
        for n in 100..110u64 {
            slot.sent(n * 10, n * 100, at);
            at += ms(20.0);
            slot.landed(n * 10, at);
            slot.presented(Trigger::Units, at, n * 10 + 5, n * 10);
            assert_eq!(slot.watching(), n * 10 + 5);
            slot.landed(n * 10 + 5, at + ms(5.0));
            assert_eq!(slot.watching(), u64::MAX);
        }
        assert!(
            slot.fraction() > start,
            "later: {} > {start}",
            slot.fraction()
        );
        assert!(slot.fraction() <= F_MOST);
        let stats = slot.take_stats();
        assert_eq!(stats.gaps, 10);
        assert!((stats.gap_ms_sum / 10.0 - 5.0).abs() < 0.01);
        assert!((stats.half_ms_sum / 10.0 - 10.0).abs() < 0.01);
        // Real frames at the title's present: far too late, so earlier.
        let late = slot.fraction();
        for n in 200..210u64 {
            slot.sent(n * 10, n * 100, at);
            at += ms(20.0);
            slot.landed(n * 10, at);
            slot.presented(Trigger::Title, at + ms(19.0), n * 10, n * 10);
        }
        assert!(slot.fraction() < late);
        assert!(slot.fraction() >= F_LEAST);
    }

    #[test]
    fn a_pause_is_not_a_frame() {
        let mut slot = Slot::new();
        let t0 = Instant::now();
        let at = settled(&mut slot, t0, 20.0, 10);
        slot.sent(900, 9000, at);
        slot.landed(900, at + ms(2000.0));
        assert!((slot.period_ms.unwrap() - 20.0).abs() < 0.01);
    }

    #[test]
    fn idle_wait_returns_exact_deadline_or_bounded_sleep() {
        let mut slot = Slot::new();
        let t0 = Instant::now();
        assert_eq!(slot.idle_wait(t0, true), None);
        let at = settled(&mut slot, t0, 40.0, 6);
        slot.sent(100, 1000, at);
        // Not caught up: sleeps up to 16 ms instead of 1 ms.
        assert_eq!(slot.idle_wait(at + ms(2.0), false), Some(Duration::from_millis(16)));
        // Caught up after a normal 40 ms frame interval, half-period stays ~20 ms.
        slot.landed(100, at + ms(40.0));
        let wait = slot.idle_wait(at + ms(46.0), true).unwrap();
        assert!(wait >= ms(13.5) && wait <= ms(14.5), "unexpected wait={wait:?}");
        // Past half-period: immediate (zero wait).
        assert_eq!(slot.idle_wait(at + ms(65.0), true), Some(Duration::ZERO));
        // Past STALE even when not caught up: immediate.
        assert_eq!(slot.idle_wait(at + ms(260.0), false), Some(Duration::ZERO));
    }

    #[test]
    fn multi_frame_schedules_evenly_spaced_sub_slots_for_4x_and_6x() {
        let mut slot = Slot::new();
        let t0 = Instant::now();
        // Establish 200 units/frame and 20 ms period with 0 ms cost first.
        let mut at = t0;
        for n in 0..20u64 {
            slot.sent_many(n * 10, n * 200, at, 3);
            at += ms(20.0);
            slot.landed(n * 10, at);
            slot.presented(Trigger::Flush, at, n * 10, n * 10);
        }
        // 4x (steps = 3): targets at 1/4, 2/4, 3/4 -> +50, +100, +150 units.
        let base = 20 * 200;
        assert_eq!(slot.sent_many(200, base, at, 3), base + 50);
        assert_eq!(slot.step_presented(), base + 100);
        assert_eq!(slot.step_presented(), base + 150);
        // Idle deadlines for each sub-slot at 20 ms period: 5 ms, 10 ms, 15 ms.
        slot.presented(Trigger::Flush, at, 200, 200);
        let landed = at + ms(20.0);
        slot.sent_many(210, base + 200, at, 3);
        slot.landed(210, landed);
        assert!(!slot.idle_due(landed + ms(4.5), true));
        assert!(slot.idle_due(landed + ms(5.1), true));
        slot.step_presented();
        assert!(!slot.idle_due(landed + ms(9.5), true));
        assert!(slot.idle_due(landed + ms(10.1), true));
        slot.step_presented();
        assert!(!slot.idle_due(landed + ms(14.5), true));
        assert!(slot.idle_due(landed + ms(15.1), true));
        slot.presented(Trigger::Idle, landed + ms(15.0), 210, 210);
        assert!(slot.pending.is_none());

        // 6x (steps = 5): targets at 1/6..5/6 with 240 units/frame -> +40, +80, +120, +160, +200.
        let mut s6 = Slot::new();
        s6.sent_many(1, 0, t0, 5);
        s6.presented(Trigger::Flush, t0, 1, 1);
        assert_eq!(s6.sent_many(2, 240, t0, 5), 240 + 40);
        assert_eq!(s6.step_presented(), 240 + 80);
        assert_eq!(s6.step_presented(), 240 + 120);
        assert_eq!(s6.step_presented(), 240 + 160);
        assert_eq!(s6.step_presented(), 240 + 200);
    }

    #[test]
    fn multi_frame_learns_against_real_frame_target_fraction() {
        let mut slot = Slot::new();
        let t0 = Instant::now();
        let mut at = t0;
        for n in 0..20u64 {
            slot.sent_many(n * 10, n * 200, at, 3);
            at += ms(20.0);
            slot.landed(n * 10, at);
            slot.presented(Trigger::Flush, at, n * 10, n * 10);
        }
        let start = slot.fraction_for(3, 3);
        // Real frame lands at 10 ms instead of 15 ms (0.50 vs 0.75 target): too early -> shifts later.
        for n in 100..110u64 {
            slot.sent_many(n * 10, n * 200, at, 3);
            at += ms(20.0);
            slot.landed(n * 10, at);
            slot.step_presented();
            slot.step_presented();
            slot.presented(Trigger::Units, at, n * 10 + 5, n * 10);
            slot.landed(n * 10 + 5, at + ms(10.0));
        }
        assert!(slot.fraction_for(3, 3) > start);
        let stats = slot.take_stats();
        assert_eq!(stats.gaps, 10);
        assert!((stats.half_ms_sum / 10.0 - 15.0).abs() < 0.1);
    }
}
