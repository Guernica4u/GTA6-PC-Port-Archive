//! The run's boot-stage ladder, one log line per milestone with the
//! milliseconds since the process started.
//!
//! A run's opening names its milestones once each — `init`, `pe-mapped`,
//! `hle-up`, `first-present`, `first-gameplay`, `in-world` — so two runs can
//! be compared and a regression bisected: which stage moved? Each line is a
//! `tracing::info!`; a stage reached twice, or out of order (the title
//! presents while the main thread is still finishing the bring-up), is not
//! logged again.
//!
//! The lines are recorded from the real boundaries: the CLI ([`start`],
//! `main`), the loader once the image is mapped, the HLE bring-up just
//! before title code first runs, the title's first `Present`
//! (`victory_gpu::queue`), its first frame that drew a 3D scene (500 draws,
//! the frame `victory_gpu::capture` calls the world's first), and the world's
//! draw rate (1,000 draws a frame over ten, the rate
//! `victory_gpu::resource` reads the world by).

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Instant;

/// One milestone of a run's startup, in ladder order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Stage {
    /// The CLI started, before the configuration is read.
    Init = 0,
    /// The title's PE image is mapped (its DLLs and imports are next).
    PeMapped = 1,
    /// The HLE runtime is up and imports are bound: title code is about to run.
    HleUp = 2,
    /// The title's first `Present`.
    FirstPresent = 3,
    /// The title's first frame that drew a 3D scene.
    FirstGameplay = 4,
    /// The world's draw rate, once the title is in the world.
    InWorld = 5,
}

impl Stage {
    /// Every stage, in the order of the ladder.
    pub const ALL: [Stage; 6] = [
        Stage::Init,
        Stage::PeMapped,
        Stage::HleUp,
        Stage::FirstPresent,
        Stage::FirstGameplay,
        Stage::InWorld,
    ];

    /// How many stages the ladder has.
    pub const COUNT: usize = Stage::ALL.len();

    /// The ladder's position of this stage.
    pub const fn index(self) -> usize {
        self as usize
    }

    /// The name the log line carries.
    pub const fn name(self) -> &'static str {
        match self {
            Stage::Init => "init",
            Stage::PeMapped => "pe-mapped",
            Stage::HleUp => "hle-up",
            Stage::FirstPresent => "first-present",
            Stage::FirstGameplay => "first-gameplay",
            Stage::InWorld => "in-world",
        }
    }
}

/// Which stages a run has logged: one bit per [`Stage`]. Pure, so the order
/// and the once-only rule are tested without a clock or a title.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Ladder(u32);

impl Ladder {
    /// Notes `stage`; `true` the first time (it is to be logged), `false`
    /// when it was noted before (it is not logged again).
    pub fn note(&mut self, stage: Stage) -> bool {
        let bit = 1u32 << stage.index();
        let fresh = self.0 & bit == 0;
        self.0 |= bit;
        fresh
    }

    /// Whether `stage` was noted.
    pub fn seen(self, stage: Stage) -> bool {
        self.0 & (1u32 << stage.index()) != 0
    }

    /// Whether every stage of the ladder was noted.
    pub fn complete(self) -> bool {
        self.0 & ((1u32 << Stage::COUNT) - 1) == (1u32 << Stage::COUNT) - 1
    }
}

/// Since when the stages are measured: the process's start, set by
/// [`start`] (or, if that was not called, by the first [`reached`]).
static START: OnceLock<Instant> = OnceLock::new();

/// The stages logged so far ([`Ladder`]'s bits).
static SEEN: AtomicU32 = AtomicU32::new(0);

fn start_instant() -> Instant {
    *START.get_or_init(Instant::now)
}

/// Starts the ladder's clock: the process's start, so `init`'s milliseconds
/// are the process's own. Called first thing by `main`.
pub fn start() {
    start_instant();
}

/// Logs `stage` with the milliseconds since [`start`], once; `true` if this
/// call logged it, `false` if it had been logged already. Cheap enough for
/// a hot path (the frame-side stages): an atomic, and the log line once.
pub fn reached(stage: Stage) -> bool {
    let bit = 1u32 << stage.index();
    if SEEN.fetch_or(bit, Ordering::Relaxed) & bit != 0 {
        return false;
    }
    let elapsed_ms = u64::try_from(start_instant().elapsed().as_millis()).unwrap_or(u64::MAX);
    tracing::info!(stage = stage.name(), elapsed_ms, "boot stage");
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_ladder_names_its_stages_in_order_once_each() {
        assert_eq!(Stage::COUNT, Stage::ALL.len());
        let mut ladder = Ladder::default();
        for (i, stage) in Stage::ALL.into_iter().enumerate() {
            assert_eq!(stage.index(), i, "{} is at {i}", stage.name());
            assert!(!ladder.seen(stage));
            assert!(
                ladder.note(stage),
                "{} is logged the first time",
                stage.name()
            );
            assert!(ladder.seen(stage));
            assert!(!ladder.note(stage), "{} is not logged twice", stage.name());
        }
        assert!(ladder.complete());
    }

    #[test]
    fn the_names_are_the_boot_vocabulary() {
        let names: Vec<&str> = Stage::ALL.iter().map(|stage| stage.name()).collect();
        assert_eq!(
            names,
            [
                "init",
                "pe-mapped",
                "hle-up",
                "first-present",
                "first-gameplay",
                "in-world",
            ]
        );
    }

    #[test]
    fn a_stage_reached_out_of_order_is_still_noted_once() {
        // The title may present before the main thread has logged the
        // bring-up; the line is still emitted (the clock is what orders
        // runs, not the emission order), once.
        let mut ladder = Ladder::default();
        assert!(ladder.note(Stage::FirstPresent));
        assert!(!ladder.note(Stage::FirstPresent));
        assert!(ladder.note(Stage::Init));
        assert!(!ladder.complete());
        assert!(!ladder.seen(Stage::InWorld));
    }
}
