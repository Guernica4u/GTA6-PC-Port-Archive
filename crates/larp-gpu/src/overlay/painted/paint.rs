// Ported from the author's own panel (crates/darner-gpu/src/host/hud.rs, their Darner branch).

use super::sensors;

#[derive(Clone, Default)]
pub(super) struct Snapshot {
    pub(super) fps: f64,
    pub(super) frame_ms: f64,
    pub(super) gpu_ms: f64,
    pub(super) gpu_pct: u32,
    /// Whether the card's busy share is known (it is not, at times: the panels show a dash).
    pub(super) gpu_known: bool,
    pub(super) submit_ms: f64,
    /// Of a frame, the ms the title slept for Reflex and the ms of the present.
    pub(super) sleep_ms: f64,
    pub(super) present_ms: f64,
    pub(super) low1_fps: f64,
    pub(super) draws: u64,
    /// The mean of the draws over the whole time open (in play only).
    #[allow(dead_code)] // (kept for the figures the large panel shows)
    pub(super) draws_avg: u64,
    /// Draws a frame recorded but not run (no host pipeline for their shaders yet).
    pub(super) skipped: u64,
    pub(super) width: u32,
    pub(super) height: u32,
    pub(super) gpu_name: String,
    // Byte counts. A failed query is distinct from a measured zero.
    #[allow(dead_code)] // (kept for the figures the large panel shows)
    pub(super) vram_local: Option<(u64, u64)>, // process usage, OS budget
    pub(super) vram_dedicated: Option<u64>,    // adapter capacity
    /// Frame generation: frames shown for each rendered one (0: off), whether
    /// it is AMD's, and the screen's frames a second.
    pub(super) generation: (u32, bool),
    /// The frames a second the screen shows (generated ones included).
    pub(super) screen_fps: f64,
    pub(super) cpu_name: String,
    pub(super) cpu_pct: f32,
    /// Each logical processor's share.
    pub(super) cores_pct: Vec<f32>,
    pub(super) sys_ram_used_gb: f64,
    pub(super) sys_ram_total_gb: f64,
    /// Over the last minute: fps (average, lowest, highest), frame-time percentiles and draws.
    #[allow(dead_code)] // (kept for the figures the large panel shows)
    pub(super) fps_avg: f64,
    /// The frame time 0.01 % of the session's frames are over (the 0.01 % low's).
    #[allow(dead_code)] // (kept for the figures the large panel shows)
    pub(super) p9999_ms: f32,
    /// Frames over 100 ms in the last minute.
    #[allow(dead_code)] // (kept for the figures the large panel shows)
    pub(super) stalls: usize,
    /// The scene's size and the DLSS mode ("" without DLSS).
    #[allow(dead_code)] // (kept for the figures the large panel shows)
    pub(super) dlss: String,
    /// What upscales the picture, with its mode where known.
    pub(super) upscaler: String,
    /// The card's and the processor's sensors.
    pub(super) hw: sensors::Reading,
    pub(super) counted: bool,
    #[allow(dead_code)] // (kept for the figures the large panel shows)
    pub(super) on_target: f32,
    /// The same for 60 fps (the 30 fps one is `on_target`).
    #[allow(dead_code)] // (kept for the figures the large panel shows)
    pub(super) on_target60: f32,
    #[allow(dead_code)] // (kept for the figures the large panel shows)
    pub(super) session_s: u64,
}

impl Snapshot {
    /// The milliseconds of a frame the card was busy (the share of its clock), not the time the
    /// submitting thread waited for it.
    pub(super) fn gpu_busy_ms(&self) -> f64 {
        self.frame_ms * f64::from(self.gpu_pct.min(100)) / 100.0
    }

    /// The milliseconds of a frame the processor side worked: the frame less what it spent asleep
    /// for Reflex, waiting for the card and in the present (never under the submitting thread's own
    /// work).
    pub(super) fn cpu_busy_ms(&self) -> f64 {
        (self.frame_ms - self.sleep_ms - self.gpu_ms - self.present_ms).max(self.submit_ms)
    }

    /// The response estimated from those two figures, one after the other (the panels' one
    /// estimate: the stages overlap, and the real input-to-screen time also depends on the frame
    /// queue, which is not measured).
    pub(super) fn latency_ms(&self) -> f64 {
        self.cpu_busy_ms() + self.gpu_busy_ms()
    }
}

pub(super) fn gib(bytes: u64) -> f64 {
    bytes as f64 / (1u64 << 30) as f64
}

// The bars' palette.

pub(super) const O_WHITE: [u8; 3] = [255, 255, 255];
/// Labels, beside their white figures.
pub(super) const O_LABEL: [u8; 3] = [213, 162, 212];
/// Something switched off.
pub(super) const O_OFF: [u8; 3] = [184, 156, 192];
pub(super) const O_CYAN: [u8; 3] = [253, 116, 175];
pub(super) const O_AMBER: [u8; 3] = [242, 181, 64];
pub(super) const O_RED: [u8; 3] = [232, 70, 58];
