//! ReVictory's cheats and benchmark tools on larp: the game layer of the F1
//! drawer's Cheats tab (`larp_gpu::rv`), made by the game's own functions
//! on the game's own task queue, only when the user clicks.
//!
//! - [`cheats`]: the cheats (ReVictory `victory-hle` `title_cheats.rs`);
//!   `LARP_RV_CHEATS=0` turns them off.
//! - [`bench`]: the benchmark tools (teleport, speed, fly) and the
//!   benchmark runner (`LARP_BENCH=<file.toml>` or `builtin:smoke`,
//!   `LARP_BENCH_COORDS=1`).
//! - [`coop`]: co-op on the game's side (`rv_coop`): our pose, teleports to
//!   friends, copies of their cars.
//! - [`title`]: the reads, code checks and task-queue hook they use.

#[cfg(target_arch = "x86_64")]
pub mod bench;
#[cfg(target_arch = "x86_64")]
pub mod cheats;
#[cfg(target_arch = "x86_64")]
pub(crate) mod coop;
#[cfg(target_arch = "x86_64")]
pub(crate) mod title;

/// Starts both for the title's image at `base`: the task-queue hook (before
/// the title runs), then the checks of the game's code on a thread of
/// their own.
pub fn start(base: usize) {
    #[cfg(target_arch = "x86_64")]
    {
        if !larp_gpu::rv::feed::cheats_enabled() && std::env::var_os("LARP_BENCH").is_none() {
            tracing::info!("ReVictory cheats: off (LARP_RV_CHEATS=0 or LARP_RV_OVERLAY=0)");
            return;
        }
        title::queue_hook::install(base);
        cheats::start(base);
        bench::start(base);
    }
    #[cfg(not(target_arch = "x86_64"))]
    let _ = base;
}

/// The game's update thread, once a frame (larp's hook of
/// `frame_settings_mgr_needs_update`, `apps/larp` `hooks.rs`): the cheats'
/// waiting clicks, the benchmark tools' steps (speed, fly, glide) and co-op
/// (`coop`: pose, teleport, friends' cars). Costs
/// a few atomic loads when idle (co-op: one, `rv_coop::connected()`).
pub fn update_point() {
    #[cfg(target_arch = "x86_64")]
    {
        cheats::update_point();
        bench::update_point();
        #[cfg(windows)]
        coop::update_point();
    }
}
