//! The wave each translated program runs at: a per-program policy over what
//! the host device reports it can run (`WaveLaneCountMin`/`Max`), what the
//! console program needs, and the existing wave switches.
//!
//! Why per program: the host's wave lanes are a device capability, not one
//! choice for every shader. A console wave64 compute program that uses no
//! cross-lane operation and whose thread group is at most 32 threads runs
//! exactly as well on 32-lane waves: its lanes keep their numbers 0..31, no
//! lane reads another, and the group is one wave either way. Declaring
//! `WaveSize(32)` there lets the card run two such groups in one 64-lane
//! wave instead of one group in half a wave (occupancy), which is what the
//! policy adds to the existing rules (a console wave64 compute program on an
//! RDNA host that uses no LDS already declares 32; one whose group is the
//! whole wave and that uses LDS keeps the console's 64 unless this policy
//! can safely say 32). Only a compute program can declare a wave size:
//! DXIL's `[WaveSize]` has no meaning on vertex, pixel, geometry or mesh
//! stages, whose wave is the driver's and about which the translator makes
//! no assumption — the policy returns `None` there.
//!
//! The policy is capability-gated (a host that reports 32-lane waves,
//! `WaveLaneCountMin <= 32`, and a wider maximum, so that the declaration is
//! a choice and not the only wave it has) and revertible
//! (`VICTORY_WAVE_POLICY=0` keeps the old rules).
//!
//! The policy only ever *adds* a declaration where the old rules left one
//! out or declared the console's wave: the lowering's emulation of a
//! console wave64 program as two 32-lane waves is a different decision and
//! stays where it is (`VICTORY_WAVE32_RELAX`, `VICTORY_WAVE_WIDE`).

use crate::native::HwStage;

/// The wave lanes the host device reports it runs: `min..=max` are the
/// sizes it can choose from (`0` when no device was probed).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HostWaves {
    pub min: u32,
    pub max: u32,
}

impl HostWaves {
    /// What the host startup probed (`victory-gpu`'s `host`).
    pub(crate) fn of_host() -> Self {
        Self {
            min: super::lower::host_min_wave(),
            max: super::lower::host_max_wave(),
        }
    }

    /// Whether the device runs waves of `lanes` (an unprobed device runs
    /// none: no device, no new declaration).
    pub fn can_run(&self, lanes: u32) -> bool {
        self.min != 0 && self.min <= lanes && lanes <= self.max
    }
}

/// What the policy asks about one program.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Program {
    /// The program's stage: only compute can declare a wave size.
    pub stage: HwStage,
    /// The console's program runs 64-lane waves.
    pub console_wave64: bool,
    /// Its thread group, in threads (1 for stages without one).
    pub group: u32,
    /// Its code reads other lanes, lane masks as data, DPP, permutations or
    /// wave-wide branches: it needs the console's lane count and order.
    pub console_lanes: bool,
}

/// The wave size the policy declares for `p` on `host`, when it can pick a
/// different one than the old rules: `Some(32)` for a console wave64
/// compute program whose group fits in one 32-lane wave and that never
/// touches another lane. `None` keeps the old choice.
///
/// Soundness of the `Some(32)`:
/// - `console_lanes` false: no instruction or branch depends on which lanes
///   are in the wave or on their order, so a 32-lane wave is exact;
/// - `group <= 32`: the group is one wave either way, so its lanes are
///   0..group-1, the console wave's first lanes;
/// - LDS: the group is at most one wave, so no LDS value is shared across
///   a wave boundary that the console's 64-lane wave could have shared
///   without a barrier; the group's own LDS and barriers are unchanged.
pub(crate) fn declared(host: HostWaves, p: Program) -> Option<u32> {
    let new_choice = p.stage == HwStage::Cs
        && p.console_wave64
        && !p.console_lanes
        && p.group <= 32
        // A host whose only wave is 32 already gets this from the lowering
        // (a console wave64 program folded onto 32); the policy is for a
        // host that has both, so that the declaration is a choice.
        && host.can_run(32)
        && host.max > 32;
    new_choice.then_some(32)
}

/// `VICTORY_WAVE_POLICY`'s text: on unless it says otherwise. Pure, for
/// testing.
pub(crate) fn switch_on(value: Option<&str>) -> bool {
    !matches!(
        value.map(str::trim),
        Some("0") | Some("off") | Some("false")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A host with both wave sizes (an RDNA card: 32 and 64).
    const BOTH: HostWaves = HostWaves { min: 32, max: 64 };
    /// A 32-lane-only host (NVIDIA): the lowering's own fold handles it.
    const WAVE32: HostWaves = HostWaves { min: 32, max: 32 };
    /// A 64-lane-only host.
    const WAVE64: HostWaves = HostWaves { min: 64, max: 64 };
    /// No device probed.
    const NONE: HostWaves = HostWaves { min: 0, max: 0 };

    fn program(stage: HwStage, wave64: bool, group: u32, lanes: bool) -> Program {
        Program {
            stage,
            console_wave64: wave64,
            group,
            console_lanes: lanes,
        }
    }

    /// The wave a group of 32 threads of a wave-independent console wave64
    /// compute program runs at: 32 when the host has both sizes, the old
    /// choice otherwise.
    #[test]
    fn a_small_wave_independent_group_declares_32_where_the_host_has_it() {
        let small = program(HwStage::Cs, true, 32, false);
        assert_eq!(declared(BOTH, small), Some(32));
        // 32-lane-only: its own fold already says 32; 64-lane-only cannot.
        assert_eq!(declared(WAVE32, small), None);
        assert_eq!(declared(WAVE64, small), None);
        // No device probed: no new declaration.
        assert_eq!(declared(NONE, small), None);
    }

    /// Nothing that needs the console's lane layout is declared 32; a group
    /// of more than one 32-lane wave stays as it was; a console wave32
    /// program is not this policy's business; and no stage but compute
    /// declares a wave size at all.
    #[test]
    fn the_policy_refuses_what_it_cannot_prove() {
        let cases = [
            program(HwStage::Cs, true, 32, true),   // reads other lanes
            program(HwStage::Cs, true, 64, false),  // two 32-lane waves
            program(HwStage::Cs, true, 128, false), // several waves
            program(HwStage::Cs, false, 32, false), // console wave32
            program(HwStage::Ps, true, 32, false),
            program(HwStage::Vs, true, 32, false),
            program(HwStage::Gs, true, 32, false),
            program(HwStage::Ms, true, 32, false),
        ];
        for p in cases {
            assert_eq!(declared(BOTH, p), None, "{p:?}");
        }
    }

    /// The host's report is what decides: no 32 among its wave sizes means
    /// no new declaration.
    #[test]
    fn only_a_host_that_reports_32_lane_waves_gets_the_new_declaration() {
        let small = program(HwStage::Cs, true, 32, false);
        assert!(BOTH.can_run(32) && BOTH.can_run(64));
        assert!(!WAVE64.can_run(32));
        assert!(WAVE32.can_run(32) && !WAVE32.can_run(64));
        assert!(!NONE.can_run(32));
        assert_eq!(
            declared(HostWaves { min: 16, max: 64 }, small),
            Some(32),
            "any host that runs 32-lane waves among others"
        );
        assert_eq!(declared(HostWaves { min: 64, max: 128 }, small), None);
    }

    /// The switch is on unless it says off; an unknown value keeps it on.
    #[test]
    fn the_switch_is_on_unless_it_says_off() {
        for value in [None, Some("1"), Some("on"), Some("true"), Some("auto"), Some("")] {
            assert!(switch_on(value), "{value:?}");
        }
        for value in [Some("0"), Some("off"), Some("false"), Some(" 0 ")] {
            assert!(!switch_on(value), "{value:?}");
        }
    }
}
