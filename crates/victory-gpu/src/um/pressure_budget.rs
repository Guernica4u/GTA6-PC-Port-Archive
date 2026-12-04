//! Adaptive guest VRAM room controller driven by independent physical and
//! process headroom telemetry (`VICTORY_POOL_PRESSURE_BUDGET`).
//!
//! Tracks the smaller of physical adapter headroom (`total_vram - physical_used`)
//! and process budget headroom (`process_budget - process_usage`, honoring
//! `VICTORY_VRAM_BUDGET_MB`), never adding the two together. Uses hysteresis,
//! post-cut cooldown, delayed-release damping, and bounded eviction steps so
//! brief host/RT bursts do not cause eviction thrashing.

pub(crate) const MIB: u64 = 1 << 20;
pub(crate) const RESERVE: u64 = 768 * MIB;
pub(crate) const LOW: u64 = 384 * MIB;
pub(crate) const LIFT_ROOM: u64 = 1024 * MIB;
pub(crate) const CUT_ROOM: u64 = 2048 * MIB;
pub(crate) const MIN_FLOOR: u64 = 256 * MIB;
pub(crate) const GROW_STEP: u64 = 64 * MIB;
pub(crate) const MAX_CUT_STEP: u64 = 256 * MIB;
pub(crate) const GROW_UTIL_GAP: u64 = 128 * MIB;
pub(crate) const GROW_STREAK: u8 = 4;
pub(crate) const CUT_COOLDOWN: u8 = 8;
pub(crate) const RELEASE_DROP_THRESHOLD: u64 = 64 * MIB;

/// Physical adapter and process video-memory snapshot for one migration wave.
#[derive(Clone, Copy, Debug)]
pub(crate) struct PressureSample {
    pub(crate) total_vram: u64,
    pub(crate) physical_used: u64,
    pub(crate) process_budget: u64,
    pub(crate) process_usage: u64,
}

impl PressureSample {
    /// A zero usage is valid; only absent capacity or budget invalidates a sample.
    fn process_free(self) -> Option<u64> {
        if self.total_vram == 0 || self.process_budget == 0 {
            return None;
        }
        Some(self.process_budget.saturating_sub(self.process_usage))
    }

    pub(crate) fn effective_free(self) -> Option<u64> {
        let physical_free = self.total_vram.saturating_sub(self.physical_used);
        Some(physical_free.min(self.process_free()?))
    }
}

/// Stateful adaptive room controller for unified-memory guest residency.
#[derive(Default, Clone, Copy, Debug)]
pub(crate) struct PressureController {
    room: Option<u64>,
    process_free: Option<u64>,
    healthy_streak: u8,
    cooldown: u8,
    last_live: u64,
}

impl PressureController {
    /// Returns the currently active room limit, falling back to `baseline`.
    pub(crate) fn room(&self, baseline: u64) -> u64 {
        self.room.unwrap_or(baseline)
    }

    /// Use the same headroom basis between migration passes, with fresh physical usage.
    pub(crate) fn free(&self, physical_free: u64) -> u64 {
        self.process_free.map_or(physical_free, |free| physical_free.min(free))
    }

    /// Resets controller state so the fixed baseline cap takes over cleanly.
    pub(crate) fn reset(&mut self) {
        self.room = None;
        self.process_free = None;
        self.healthy_streak = 0;
        self.cooldown = 0;
        self.last_live = 0;
    }

    /// Advances the adaptive cap for one migration pass using `sample`.
    /// Returns `(effective_room, effective_free)`.
    pub(crate) fn update(
        &mut self,
        baseline: u64,
        live: u64,
        sample: Option<PressureSample>,
    ) -> (u64, Option<u64>) {
        let Some(free) = sample.and_then(PressureSample::effective_free) else {
            self.reset();
            return (baseline, None);
        };
        if baseline == 0 {
            self.reset();
            return (0, Some(free));
        }

        self.process_free = sample.and_then(PressureSample::process_free);
        let old = self.room.unwrap_or(baseline);
        let floor = baseline.saturating_sub(CUT_ROOM).max(baseline.min(MIN_FLOOR));
        let ceiling = baseline.saturating_add(LIFT_ROOM);

        let next = if free < RESERVE {
            self.healthy_streak = 0;
            // Delayed-release damping: when an eviction already lowered `live`
            // since the previous pass and we are above the hard `LOW` threshold,
            // wait one wave for driver/GPU retirement instead of double-cutting.
            if free >= LOW
                && self.cooldown > 0
                && self.last_live.saturating_sub(live) >= RELEASE_DROP_THRESHOLD
            {
                self.cooldown = self.cooldown.max(2);
                old.clamp(floor, ceiling)
            } else {
                let deficit = RESERVE - free;
                let desired = live.saturating_sub(deficit);
                let eviction_floor = live.saturating_sub(MAX_CUT_STEP);
                let candidate = desired.max(eviction_floor).min(old).clamp(floor, ceiling);
                self.cooldown = CUT_COOLDOWN;
                candidate
            }
        } else if free < RESERVE + LIFT_ROOM {
            self.healthy_streak = 0;
            self.cooldown = self.cooldown.saturating_sub(1);
            old.clamp(floor, ceiling)
        } else {
            self.cooldown = self.cooldown.saturating_sub(1);
            if self.cooldown == 0 && live >= old.saturating_sub(GROW_UTIL_GAP) {
                self.healthy_streak = self.healthy_streak.saturating_add(1);
                if self.healthy_streak >= GROW_STREAK {
                    self.healthy_streak = 0;
                    old.saturating_add(GROW_STEP).clamp(floor, ceiling)
                } else {
                    old.clamp(floor, ceiling)
                }
            } else {
                self.healthy_streak = 0;
                old.clamp(floor, ceiling)
            }
        };

        self.room = Some(next);
        self.last_live = live;
        (next, Some(free))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn baseline_for_vram(total_gib: u64) -> u64 {
        let total = total_gib * 1024 * MIB;
        total.saturating_sub(12 * 1024 * MIB).max(1024 * MIB)
    }

    fn make_sample(total: u64, physical_free: u64, process_free: u64) -> Option<PressureSample> {
        let process_budget = total;
        Some(PressureSample {
            total_vram: total,
            physical_used: total.saturating_sub(physical_free),
            process_budget,
            process_usage: process_budget.saturating_sub(process_free),
        })
    }

    #[test]
    fn bounds_and_floor_ceiling_hold_across_8_12_16_24_gib() {
        for gib in [8u64, 12, 16, 24] {
            let total = gib * 1024 * MIB;
            let base = baseline_for_vram(gib);
            let mut ctrl = PressureController::default();

            // Sustained headroom lifts smoothly by GROW_STEP every GROW_STREAK passes
            let mut room = base;
            for _ in 0..(16 * usize::from(GROW_STREAK) + 16) {
                let (next, eff) = ctrl.update(base, room, make_sample(total, RESERVE + LIFT_ROOM, RESERVE + LIFT_ROOM));
                assert!(eff.is_some());
                assert!(next >= room && next - room <= GROW_STEP);
                room = next;
            }
            assert_eq!(room, base + LIFT_ROOM, "{gib} GiB ceiling");

            // Deadband holds steady
            for _ in 0..16 {
                for free in [RESERVE, RESERVE + 512 * MIB] {
                    let (next, _) = ctrl.update(base, room, make_sample(total, free, free));
                    assert_eq!(next, room, "{gib} GiB deadband");
                }
            }

            // Sustained hard pressure descends by at most MAX_CUT_STEP relative to live down to floor
            let floor = base.saturating_sub(CUT_ROOM).max(base.min(MIN_FLOOR));
            let mut live = room;
            for _ in 0..64 {
                let (next, _) = ctrl.update(base, live, make_sample(total, 0, 0));
                assert!(next <= room);
                assert!(live.saturating_sub(next) <= MAX_CUT_STEP);
                room = next;
                live = next;
            }
            assert_eq!(room, floor, "{gib} GiB floor");
        }
    }

    #[test]
    fn oscillation_resistance_prevents_premature_regrowth_after_cut() {
        let total = 16 * 1024 * MIB;
        let base = baseline_for_vram(16);
        let mut ctrl = PressureController::default();
        let initial_cut = ctrl.update(base, base, make_sample(total, 512 * MIB, 512 * MIB)).0;
        assert!(initial_cut < base);

        let mut room = initial_cut;
        // Alternating 1 pressure spike + 3 calm passes for 40 passes must not bounce back up
        for step in 0..40 {
            let free = if step % 4 == 0 {
                512 * MIB
            } else {
                RESERVE + LIFT_ROOM + 256 * MIB
            };
            let (next, _) = ctrl.update(base, room, make_sample(total, free, free));
            assert!(next <= room, "unexpected upward bounce at step {step}");
            room = next;
        }

        // Only after CUT_COOLDOWN + GROW_STREAK sustained healthy passes should growth resume
        let mut grew_at = None;
        for step in 1..=20 {
            let (next, _) = ctrl.update(
                base,
                room,
                make_sample(total, RESERVE + LIFT_ROOM + 256 * MIB, RESERVE + LIFT_ROOM + 256 * MIB),
            );
            if next > room {
                grew_at = Some(step);
                break;
            }
        }
        assert!(
            grew_at.is_some_and(|s| s >= u32::from(GROW_STREAK)),
            "expected sustained healthy streak before growth, got {grew_at:?}"
        );
    }

    #[test]
    fn delayed_release_damps_double_cut_while_hard_emergency_cuts_immediately() {
        let total = 12 * 1024 * MIB;
        let base = baseline_for_vram(12); // 1024 MiB
        let mut ctrl = PressureController::default();

        // Pass 0: free = 512 MiB (< RESERVE = 768 MiB) -> cut room from 1024 to 768 MiB
        let (r0, _) = ctrl.update(base, 1024 * MIB, make_sample(total, 512 * MIB, 512 * MIB));
        assert_eq!(r0, 768 * MIB);

        // Pass 1: guest evicted down to 800 MiB (dropped by 224 MiB >= 64 MiB),
        // but driver retirement lags so free stays at 512 MiB (>= LOW = 384 MiB).
        // Must hold at 768 MiB instead of double-cutting.
        let (r1, _) = ctrl.update(base, 800 * MIB, make_sample(total, 512 * MIB, 512 * MIB));
        assert_eq!(r1, 768 * MIB);

        // Hard emergency (`free = 256 MiB < LOW`) must cut immediately despite live drop!
        let (r2, _) = ctrl.update(base, 700 * MIB, make_sample(total, 256 * MIB, 256 * MIB));
        assert!(r2 < r1, "hard emergency below LOW must cut immediately");
    }

    #[test]
    fn oversized_unused_cap_responds_immediately_to_live_set() {
        let total = 16 * 1024 * MIB;
        let base = baseline_for_vram(16); // 4096 MiB (floor = 2048 MiB)
        let mut ctrl = PressureController::default();

        // Only 2560 MiB live when sudden competition leaves free = 500 MiB (deficit = 268 MiB)
        let (r, _) = ctrl.update(base, 2560 * MIB, make_sample(total, 500 * MIB, 500 * MIB));
        // Drops immediately from 4096 MiB to live - MAX_CUT_STEP (2304 MiB) in one pass
        assert_eq!(r, (2560 - 256) * MIB);
    }

    #[test]
    fn zero_usage_and_interpass_headroom_remain_consistent() {
        let total = 16 * 1024 * MIB;
        let base = baseline_for_vram(16);
        let mut ctrl = PressureController::default();
        let sample = PressureSample {
            total_vram: total,
            physical_used: total - 2048 * MIB,
            process_budget: 512 * MIB,
            process_usage: 0,
        };
        assert_eq!(sample.effective_free(), Some(512 * MIB));
        let (room, free) = ctrl.update(base, base, Some(sample));
        assert!(room < base);
        assert_eq!(free, Some(512 * MIB));
        // Non-pass ticks must still respect the last valid process budget.
        assert_eq!(ctrl.free(2048 * MIB), 512 * MIB);
        assert_eq!(ctrl.room(base), room);
        // A fresh physical emergency must not be hidden by the cached budget.
        assert_eq!(ctrl.free(128 * MIB), 128 * MIB);
        // Physical recovery alone cannot exceed the last known process headroom.
        assert_eq!(ctrl.free(4096 * MIB), 512 * MIB);
        assert_eq!(ctrl.update(base, room, None), (base, None));
        assert_eq!(ctrl.free(4096 * MIB), 4096 * MIB);
        assert_eq!(ctrl.room(base), base);
    }

    #[test]
    fn missing_or_zero_telemetry_resets_safely_and_takes_min_headroom() {
        let total = 16 * 1024 * MIB;
        let base = baseline_for_vram(16);
        let mut ctrl = PressureController::default();

        // Tight process budget overrides abundant physical VRAM
        let (r_proc, eff_proc) = ctrl.update(
            base,
            base,
            Some(PressureSample {
                total_vram: total,
                physical_used: 4 * 1024 * MIB,
                process_budget: 8 * 1024 * MIB, // e.g. VICTORY_VRAM_BUDGET_MB=8192
                process_usage: 8 * 1024 * MIB - 512 * MIB,
            }),
        );
        assert_eq!(eff_proc, Some(512 * MIB));
        assert!(r_proc < base);

        // Tight physical VRAM (< LOW) overrides generous process budget
        let (r_phys, eff_phys) = ctrl.update(
            base,
            r_proc,
            Some(PressureSample {
                total_vram: total,
                physical_used: total - 300 * MIB,
                process_budget: total,
                process_usage: 4 * 1024 * MIB,
            }),
        );
        assert_eq!(eff_phys, Some(300 * MIB));
        assert!(r_phys < r_proc);

        // Missing or zeroed samples reset cleanly back to fixed baseline
        for bad in [
            None,
            Some(PressureSample {
                total_vram: 0,
                physical_used: 0,
                process_budget: total,
                process_usage: 1024 * MIB,
            }),
            Some(PressureSample {
                total_vram: total,
                physical_used: 0,
                process_budget: 0,
                process_usage: 1024 * MIB,
            }),
        ] {
            let (r, eff) = ctrl.update(base, 1024 * MIB, bad);
            assert_eq!((r, eff), (base, None));
            assert_eq!(ctrl.room(base), base);
        }
    }
}
