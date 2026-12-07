//! Rain collision volume height range snapshot.
//!
//! In rain, the title renders a top-down depth map around the camera and
//! `pass_weathering_heightmap_build` converts it to world heights using
//! `height = top + depth * (bottom - top)`. The game tick updates the view and
//! `[top, bottom]` together; at the update/render sync
//! `pass_rain_collision_render_prepare_q` copies the view for rendering but
//! omits `[top, bottom]`, so the render thread can read the next tick's range
//! against the current frame's depth map and cause single-frame ground-fog
//! jumps.
//!
//! We snapshot `[top, bottom]` right after `prepare` and retarget the height
//! map build's two `pass_rain_collision_phase_get` calls to return a fake
//! phase base pointing into the snapshot.

use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering::Relaxed};

static RANGE_AT: AtomicUsize = AtomicUsize::new(0);
static RANGE: [AtomicU32; 2] = [const { AtomicU32::new(0) }; 2];

/// Records the offset of `[top, bottom]` within the rain collision phase
/// object before the hooks are installed.
pub fn hooked(range_at: usize) {
    RANGE_AT.store(range_at, Relaxed);
}

/// Copies `[top, bottom]` from `phase` right after
/// `pass_rain_collision_render_prepare_q` copies the view.
///
/// # Safety
/// `phase` must point to a live rain collision phase object whose prepare just
/// ran.
pub unsafe fn prepared(phase: usize) {
    let range_at = RANGE_AT.load(Relaxed);
    if phase == 0 || range_at == 0 {
        return;
    }
    // SAFETY: two adjacent f32 values inside the live phase object.
    let pair = unsafe { ((phase + range_at) as *const [u32; 2]).read_unaligned() };
    RANGE[0].store(pair[0], Relaxed);
    RANGE[1].store(pair[1], Relaxed);
}

/// Returns a synthetic base address such that `base + range_at` points to the
/// snapshotted `[top, bottom]` pair.
pub fn read() -> usize {
    let range_at = RANGE_AT.load(Relaxed);
    (RANGE.as_ptr() as usize).wrapping_sub(range_at)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshots_height_range_independently_of_subsequent_phase_updates() {
        const OFFSET: usize = 0x20;
        let mut fake_phase = [0u8; 0x40];
        let write_pair = |buf: &mut [u8], top: f32, bottom: f32| {
            buf[OFFSET..OFFSET + 4].copy_from_slice(&top.to_le_bytes());
            buf[OFFSET + 4..OFFSET + 8].copy_from_slice(&bottom.to_le_bytes());
        };
        hooked(OFFSET);
        write_pair(&mut fake_phase, 120.5, -15.25);
        // SAFETY: fake_phase is valid for OFFSET + 8 bytes.
        unsafe { prepared(fake_phase.as_ptr() as usize) };
        // Simulate the next game tick mutating the phase object before render reads it.
        write_pair(&mut fake_phase, 999.0, -999.0);

        let base = read();
        // SAFETY: base.wrapping_add(OFFSET) points directly to RANGE.
        let (top, bottom) = unsafe {
            let p = base.wrapping_add(OFFSET) as *const f32;
            (p.read_unaligned(), p.add(1).read_unaligned())
        };
        assert_eq!(top, 120.5);
        assert_eq!(bottom, -15.25);
    }
}
