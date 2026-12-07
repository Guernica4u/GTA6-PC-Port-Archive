//! Compute-only stretches of one list (option A of
//! `docs/ARCHITECTURE-PERF.md`): runs of the title's dispatches with no draw
//! between them, by length and weighted by the card's time on them, with
//! what stands between a stretch and the draw after it.
//!
//! A stretch ends at the next draw of its list, or at the list's end. What
//! ends it is the gap between its last dispatch and that draw: a waiting
//! barrier that names indirect arguments final, another waiting barrier, or
//! none. Barriers between two dispatches of a stretch are inside it.
//!
//! The dependence is a proxy: the draw after a stretch depends on it when a
//! waiting barrier that names compute lies between them. The host reads the
//! scope of a title barrier and no resource, so this counts too much
//! dependence: it shows less room for overlap than there is.

use crate::waits::COMPUTE;

/// One step of a list, in recorded order.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Step {
    /// A title dispatch and the card's ticks on it.
    Dispatch(u64),
    /// A title draw (ordinary or mesh, direct or indirect).
    Draw,
    /// A title barrier group: the stages it waits for as the host records
    /// it (0: no wait), and whether it names indirect arguments final.
    Barrier { stages: u8, finals: bool },
}

/// What ends a stretch ([`Length::ends`]).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum End {
    /// A waiting barrier that names indirect arguments final.
    Finals = 0,
    /// Another waiting barrier.
    Waiting = 1,
    /// No waiting barrier before the next draw.
    Nothing = 2,
    /// The list ends before a draw.
    ListEnd = 3,
}

/// Buckets of stretch length: 1, 2 to 3, 4 to 7, ... 64 to 127, 128 or more.
pub(crate) const LENGTHS: usize = 8;

/// The bucket of a stretch of `dispatches` (at least 1).
pub(crate) fn length_bucket(dispatches: u64) -> usize {
    (dispatches.max(1).ilog2() as usize).min(LENGTHS - 1)
}

/// The stretches of one bucket of length.
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub(crate) struct Length {
    pub(crate) stretches: u64,
    pub(crate) dispatches: u64,
    pub(crate) ticks: u64,
    /// Stretches by what ends them, indexed by [`End`].
    pub(crate) ends: [u64; 4],
    /// Stretches whose next draw depends on them by the proxy, and their
    /// ticks.
    pub(crate) dependent: u64,
    pub(crate) dependent_ticks: u64,
}

#[derive(Clone, Default, Debug)]
pub(crate) struct Stretches {
    pub(crate) lengths: [Length; LENGTHS],
}

/// What lies between the last dispatch of an open stretch and now.
#[derive(Default)]
struct Gap {
    finals: bool,
    waits: bool,
    on_compute: bool,
}

impl Stretches {
    /// Adds the stretches of one list's steps.
    pub(crate) fn list(&mut self, steps: &[Step]) {
        let mut open: Option<(u64, u64)> = None;
        let mut gap = Gap::default();
        for step in steps {
            match *step {
                Step::Dispatch(ticks) => {
                    let (n, t) = open.get_or_insert((0, 0));
                    *n += 1;
                    *t += ticks;
                    gap = Gap::default();
                }
                Step::Barrier { stages, finals } => {
                    if open.is_some() && stages != 0 {
                        gap.waits = true;
                        gap.finals |= finals;
                        gap.on_compute |= stages & COMPUTE != 0;
                    }
                }
                Step::Draw => {
                    if let Some(run) = open.take() {
                        let end = if gap.finals {
                            End::Finals
                        } else if gap.waits {
                            End::Waiting
                        } else {
                            End::Nothing
                        };
                        self.close(run, end, gap.on_compute);
                    }
                    gap = Gap::default();
                }
            }
        }
        if let Some(run) = open {
            self.close(run, End::ListEnd, false);
        }
    }

    fn close(&mut self, (dispatches, ticks): (u64, u64), end: End, dependent: bool) {
        let l = &mut self.lengths[length_bucket(dispatches)];
        l.stretches += 1;
        l.dispatches += dispatches;
        l.ticks += ticks;
        l.ends[end as usize] += 1;
        if dependent {
            l.dependent += 1;
            l.dependent_ticks += ticks;
        }
    }

    /// The card's ticks in all stretches.
    pub(crate) fn ticks(&self) -> u64 {
        self.lengths.iter().map(|l| l.ticks).sum()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::waits::{DRAWS, SHADERS};

    const D: fn(u64) -> Step = Step::Dispatch;

    fn of(steps: &[Step]) -> Stretches {
        let mut s = Stretches::default();
        s.list(steps);
        s
    }

    /// A barrier between two dispatches is inside the stretch; the draw
    /// right after it, with nothing between, ends it with no wait. What is
    /// left open at the list's end is a stretch of its own kind.
    #[test]
    fn a_stretch_runs_from_dispatch_to_draw_and_keeps_its_inner_barriers() {
        let s = of(&[
            D(10),
            Step::Barrier {
                stages: COMPUTE,
                finals: false,
            },
            D(20),
            Step::Draw,
            D(5),
        ]);
        assert_eq!(
            s.lengths[1],
            Length {
                stretches: 1,
                dispatches: 2,
                ticks: 30,
                ends: [0, 0, 1, 0],
                dependent: 0,
                dependent_ticks: 0,
            }
        );
        assert_eq!(s.lengths[0].ends, [0, 0, 0, 1]);
        assert_eq!(s.lengths[0].dependent, 0);
        assert_eq!(s.ticks(), 35);
    }

    /// The gap decides the end: final arguments over any other wait; a wait
    /// on compute makes the draw depend on the stretch, a wait on draws only
    /// does not, and a barrier that waits for nothing is no wait.
    #[test]
    fn the_gap_before_the_draw_says_how_a_stretch_ends_and_whether_the_draw_depends() {
        let finals = of(&[
            D(1),
            Step::Barrier {
                stages: DRAWS,
                finals: false,
            },
            Step::Barrier {
                stages: SHADERS,
                finals: true,
            },
            Step::Draw,
        ]);
        assert_eq!(finals.lengths[0].ends, [1, 0, 0, 0]);
        assert_eq!(finals.lengths[0].dependent_ticks, 1);

        let draws_only = of(&[
            D(4),
            Step::Barrier {
                stages: DRAWS,
                finals: false,
            },
            Step::Draw,
        ]);
        assert_eq!(draws_only.lengths[0].ends, [0, 1, 0, 0]);
        assert_eq!(draws_only.lengths[0].dependent, 0);

        let no_wait = of(&[
            D(4),
            Step::Barrier {
                stages: 0,
                finals: true,
            },
            Step::Draw,
        ]);
        assert_eq!(no_wait.lengths[0].ends, [0, 0, 1, 0]);
        assert_eq!(no_wait.lengths[0].dependent, 0);

        // A barrier before the first dispatch belongs to no stretch.
        let before = of(&[
            Step::Barrier {
                stages: COMPUTE,
                finals: true,
            },
            D(4),
            Step::Draw,
        ]);
        assert_eq!(before.lengths[0].ends, [0, 0, 1, 0]);
    }

    /// The example of the spec: a thousand stretches of one dispatch and
    /// five of three hundred. The median length is one; most of the time is
    /// in the long ones, and the buckets show it.
    #[test]
    fn long_stretches_carry_their_share_of_the_time() {
        let mut steps = Vec::new();
        for _ in 0..1000 {
            steps.extend([D(5), Step::Draw]);
        }
        for _ in 0..5 {
            steps.extend(std::iter::repeat_n(D(5), 300));
            steps.push(Step::Draw);
        }
        let s = of(&steps);
        assert_eq!(s.lengths[0].stretches, 1000);
        assert_eq!(s.lengths[0].ticks, 5_000);
        assert_eq!(s.lengths[LENGTHS - 1].stretches, 5);
        assert_eq!(s.lengths[LENGTHS - 1].ticks, 7_500);
        assert_eq!(length_bucket(127), 6);
        assert_eq!(length_bucket(128), 7);
    }
}
