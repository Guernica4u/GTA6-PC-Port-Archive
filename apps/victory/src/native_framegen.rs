//! `VICTORY_FIDELITYFX_FRAMEGEN_NATIVE=1`: AMD frame generation of the title's
//! own 1920x1080 frames, with no upscale of ours (`victory_gpu::framegen`'s
//! native mode). It builds on the direct path, and its depth, motion vectors,
//! jitter and camera only reach the host through the title's own FidelityFX
//! dispatch, so the switches it needs are checked here, before anything is
//! loaded: one that cannot work is turned off for the run with the reason said,
//! rather than starting a run that generates nothing and does not say why.

/// The switch, as `run.conf` and the menu name it.
pub(super) const SWITCH: &str = "VICTORY_FIDELITYFX_FRAMEGEN_NATIVE";

const FRAME_GENERATION: &str = "VICTORY_FIDELITYFX_FRAMEGEN";
const DIRECT: &str = "VICTORY_FIDELITYFX_FRAMEGEN_DIRECT";

// Exactly "1", as run.conf writes an empty `VAR=` for off.
fn asked(name: &str) -> bool {
    std::env::var_os(name).is_some_and(|v| v == "1")
}

/// Whether native frame generation was asked for.
pub(super) fn requested() -> bool {
    asked(SWITCH)
}

/// Whether the frame generation switch is on.
pub(super) fn frame_generation() -> bool {
    asked(FRAME_GENERATION)
}

/// Whether the direct path (no proxy swap chain) is on.
pub(super) fn direct() -> bool {
    asked(DIRECT)
}

/// Why native frame generation cannot run with these switches and folders, or
/// `None` when it can.
///
/// `upscaled`: `VICTORY_FSR_4K` was requested, which renders smaller than it
/// presents. `frame_generation`, `direct`: those switches. `no_folder`: no
/// FidelityFX folder is configured to load the DLLs from.
pub(super) fn refusal(
    upscaled: bool,
    frame_generation: bool,
    direct: bool,
    no_folder: bool,
) -> Option<&'static str> {
    if upscaled {
        return Some("it needs no VICTORY_FSR_4K: the title renders 1920x1080 itself");
    }
    if !frame_generation {
        return Some("it needs VICTORY_FIDELITYFX_FRAMEGEN=1");
    }
    if !direct {
        return Some("it needs VICTORY_FIDELITYFX_FRAMEGEN_DIRECT=1");
    }
    if no_folder {
        return Some("amd_fidelityfx_framegeneration_dx12.dll not found (run ./setup.sh fsr4)");
    }
    None
}

#[cfg(test)]
mod tests {
    use super::refusal;

    #[test]
    fn native_mode_runs_with_every_requirement_met() {
        assert_eq!(refusal(false, true, true, false), None);
    }

    #[test]
    fn an_upscale_of_ours_is_not_native() {
        let why = refusal(true, true, true, false).unwrap();
        assert!(why.contains("VICTORY_FSR_4K"), "{why}");
    }

    #[test]
    fn native_mode_needs_frame_generation_and_the_direct_path() {
        let why = refusal(false, false, true, false).unwrap();
        assert!(why.contains("VICTORY_FIDELITYFX_FRAMEGEN=1"), "{why}");
        let why = refusal(false, true, false, false).unwrap();
        assert!(
            why.contains("VICTORY_FIDELITYFX_FRAMEGEN_DIRECT=1"),
            "{why}"
        );
    }

    #[test]
    fn native_mode_needs_the_dlls() {
        let why = refusal(false, true, true, true).unwrap();
        assert!(why.contains("framegeneration"), "{why}");
        assert!(why.contains("setup.sh fsr4"), "{why}");
    }
}
