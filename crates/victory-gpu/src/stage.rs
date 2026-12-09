//! The boot-stage ladder's frame milestones, recorded from the title's
//! `Present` (`queue`).
//!
//! The draws a frame ran are the difference of `draw::drawn`, which the
//! capture side already reads for "the world's first frame" (500 draws) and
//! which `resource`'s world rate samples (1,000 draws a frame over ten).
//! Both are recorded here without asking for a capture or anything of the
//! title: the stages are the run log's, not diagnostics'.

use std::sync::atomic::{AtomicU64, Ordering};

use victory_core::stage::{self, Stage};

/// The draws in a frame from which the title is drawing a 3D scene: the
/// first frame `capture` keeps for `VICTORY_CAPTURE_WORLD`.
const GAMEPLAY_DRAWS: u64 = 500;

/// The world's draw rate, over [`SAMPLE_FRAMES`] frames: `resource`'s
/// reading of the world (its `WORLD_DRAWS_PER_FRAME`).
const WORLD_DRAWS_PER_FRAME: u64 = 1_000;

/// How many frames a world-rate sample spans (`resource`'s sampling).
const SAMPLE_FRAMES: u64 = 10;

/// At the present of `frame`: records the ladder's frame milestones.
pub(crate) fn presented(frame: u64) {
    if frame == 1 {
        stage::reached(Stage::FirstPresent);
    }
    // The draws this frame ran on the host.
    static DRAWN: AtomicU64 = AtomicU64::new(0);
    let drawn = crate::draw::drawn();
    let frame_draws = drawn.saturating_sub(DRAWN.swap(drawn, Ordering::Relaxed));
    if frame_draws >= GAMEPLAY_DRAWS {
        stage::reached(Stage::FirstGameplay);
    }
    // The draw rate over the last sample: the world's once it keeps up.
    if frame.is_multiple_of(SAMPLE_FRAMES) {
        static LAST_FRAME: AtomicU64 = AtomicU64::new(0);
        static LAST_DRAWN: AtomicU64 = AtomicU64::new(0);
        let frames = frame.saturating_sub(LAST_FRAME.swap(frame, Ordering::Relaxed));
        let draws = drawn.saturating_sub(LAST_DRAWN.swap(drawn, Ordering::Relaxed));
        if frames > 0 && draws / frames >= WORLD_DRAWS_PER_FRAME {
            stage::reached(Stage::InWorld);
        }
    }
}
