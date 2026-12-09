//! The title hook AMD Anti-Lag 2 runs from (`victory_gpu::antilag`): the
//! start of `frame_game_state_ingame_tick_q(state)`, one frame of the game
//! in play on the title's update thread, called by its state machine with
//! the state object alone. It runs the tick's job graph (the pads are read
//! in it, then the game updates). The loading screen does not come through it.
//!
//! The site is LarpCity's (`crates/larp-game/src/hooks.rs` `ingame_tick`,
//! the place larp's Reflex and larp-amd's Anti-Lag 2 run from), for the same
//! title executable ReVIctory's other hooks are for. The detour verifies the
//! displaced prologue bytes first, so another build is refused cleanly and
//! Anti-Lag 2 then shows as not available.

use std::sync::atomic::{AtomicUsize, Ordering};

use victory_loader::detour;

/// `frame_game_state_ingame_tick_q`: `push rsi; sub rsp, 30h`, then
/// `mov rsi, rcx` and a call.
const INGAME_TICK_RVA: usize = 0x81_2620;
const INGAME_TICK_ENTRY: &[u8] = &[0x56, 0x48, 0x83, 0xEC, 0x30];

/// `frame_game_state_ingame_tick_q` as it was.
static INGAME_TICK: AtomicUsize = AtomicUsize::new(0);

/// In place of `frame_game_state_ingame_tick_q(state)`: Anti-Lag 2's frame
/// mark, then the tick.
extern "system" fn ingame_ticking(state: usize) -> usize {
    // SAFETY: the trampoline `detour::detour` stored before activation; its
    // caller passes the state alone.
    let original: extern "system" fn(usize) -> usize =
        unsafe { std::mem::transmute(INGAME_TICK.load(Ordering::Acquire)) };
    victory_gpu::antilag::tick_start();
    original(state)
}

/// Places the tick hook in the title image at `base`. Skipped with
/// `VICTORY_ANTILAG2_HOOK=0`.
///
/// # Safety
/// The title image at `[base, base + size_of_image)` must stay mapped for the
/// process lifetime, and no title thread may be executing its code yet.
pub unsafe fn install(base: usize, size_of_image: usize) {
    if std::env::var_os("VICTORY_ANTILAG2_HOOK").is_some_and(|v| v == "0") {
        tracing::info!("antilag_hook: skipped (VICTORY_ANTILAG2_HOOK=0)");
        return;
    }
    if INGAME_TICK_RVA + INGAME_TICK_ENTRY.len() > size_of_image {
        tracing::warn!(
            "antilag_hook: tick site outside the image (another title build?); Anti-Lag 2 not available"
        );
        return;
    }
    let hook = ingame_ticking as *const () as usize;
    // SAFETY: the caller guarantees the image is mapped at `base` and nothing of it runs yet.
    match unsafe {
        detour::detour(
            base + INGAME_TICK_RVA,
            INGAME_TICK_ENTRY,
            &[],
            hook,
            &INGAME_TICK,
        )
    } {
        Ok(()) => {
            tracing::debug!(
                "antilag_hook: frame_game_state_ingame_tick_q at title+{INGAME_TICK_RVA:#x}"
            );
            victory_gpu::antilag::tick_hooked();
        }
        Err(e) => tracing::warn!(
            "antilag_hook: frame_game_state_ingame_tick_q at title+{INGAME_TICK_RVA:#x} not placed: {e}; Anti-Lag 2 not available"
        ),
    }
}
