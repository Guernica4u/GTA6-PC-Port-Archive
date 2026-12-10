//! Swap-chain presentation, frame pacing meter, and display status.

use super::*;

pub(super) fn swap_format(format: DXGI_FORMAT) -> Option<DXGI_FORMAT> {
    Some(match format.0 {
        27..=32 => DXGI_FORMAT_R8G8B8A8_UNORM,
        87 | 90 | 91 => DXGI_FORMAT_B8G8R8A8_UNORM,
        23..=25 => DXGI_FORMAT_R10G10B10A2_UNORM,
        9..=14 => DXGI_FORMAT_R16G16B16A16_FLOAT,
        _ => return None,
    })
}

pub(super) const BUFFERS: u32 = 3;

/// Microseconds spent inside `IDXGISwapChain::Present` since the last meter
/// tick (for diagnosing DWM / FFX / driver present stalls in release logs).
static PRESENT_US: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

pub(super) fn record_present_us(us: u64) {
    PRESENT_US.fetch_add(us, Ordering::Relaxed);
}

/// A frame at least this long is a spike: logged at once as `stutter:` and
/// recorded for the periodic spike timeline.
const SPIKE_MS: f32 = 50.0;

/// Which CPU-side interval between presents owns most of a spike frame.
///
/// The intervals are differences of cumulative counters at present: preparing
/// submissions, waiting for GPU fences (a CPU wait, not GPU execution) and
/// `Present` itself. They overlap and together can exceed the frame; what they
/// leave is [`SpikeOwner::Unaccounted`], so a frame that no counter covers
/// still gets an owner to follow.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SpikeOwner {
    Preparation,
    GpuWait,
    Present,
    Unaccounted,
}

impl SpikeOwner {
    /// The name logged in the `stutter:` and spike-timeline lines.
    pub(super) const fn label(self) -> &'static str {
        match self {
            Self::Preparation => "preparation",
            Self::GpuWait => "gpu_wait",
            Self::Present => "present",
            Self::Unaccounted => "unaccounted",
        }
    }

    const fn index(self) -> usize {
        match self {
            Self::Preparation => 0,
            Self::GpuWait => 1,
            Self::Present => 2,
            Self::Unaccounted => 3,
        }
    }
}

/// One presented frame's CPU-side accounting at a spike, kept for the periodic
/// spike timeline.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct FrameSpike {
    pub(super) token: u64,
    pub(super) draws: u64,
    pub(super) frame_ms: f64,
    pub(super) prep_ms: f64,
    pub(super) gpu_wait_ms: f64,
    pub(super) present_ms: f64,
    pub(super) unaccounted_ms: f64,
}

impl FrameSpike {
    /// `frame_ms` is the present-to-present time; the other three are deltas of
    /// cumulative CPU-side counters over the same interval. The remainder is
    /// clamped at 0: the intervals overlap and can account for more than the
    /// frame.
    pub(super) fn new(token: u64, draws: u64, frame_ms: f64, prep_ms: f64, gpu_wait_ms: f64, present_ms: f64) -> Self {
        let unaccounted_ms = (frame_ms - (prep_ms + gpu_wait_ms + present_ms)).max(0.0);
        Self {
            token,
            draws,
            frame_ms,
            prep_ms,
            gpu_wait_ms,
            present_ms,
            unaccounted_ms,
        }
    }

    /// The interval that owns the frame: the largest of the four, ties to the
    /// earlier interval in [`SpikeOwner`] order (preparation first).
    pub(super) fn owner(&self) -> SpikeOwner {
        let intervals = [
            (self.prep_ms, SpikeOwner::Preparation),
            (self.gpu_wait_ms, SpikeOwner::GpuWait),
            (self.present_ms, SpikeOwner::Present),
            (self.unaccounted_ms, SpikeOwner::Unaccounted),
        ];
        let mut owner = intervals[0];
        for &candidate in &intervals[1..] {
            if candidate.0 > owner.0 {
                owner = candidate;
            }
        }
        owner.1
    }

    /// The four intervals with their owner, for a timeline entry.
    fn timeline_entry(&self) -> String {
        use std::fmt::Write;
        let mut out = String::new();
        let _ = write!(
            out,
            "token={} frame={:.1}ms prep={:.1} gpu_wait={:.1} present={:.1} unaccounted={:.1} owner={} draws={}",
            self.token,
            self.frame_ms,
            self.prep_ms,
            self.gpu_wait_ms,
            self.present_ms,
            self.unaccounted_ms,
            self.owner().label(),
            self.draws
        );
        out
    }
}

/// The spikes since the last stats line, oldest first (the timeline), with the
/// count by owner over the whole window; at most [`TIMELINE_MAX`] entries are
/// kept for the line.
#[derive(Default)]
struct SpikeLog {
    recent: std::collections::VecDeque<FrameSpike>,
    counts: [u64; 4],
    total: u64,
}

/// Most spikes one timeline line prints; a busier window is reported by its
/// owner counts.
const TIMELINE_MAX: usize = 8;

static SPIKES: Mutex<SpikeLog> = Mutex::new(SpikeLog {
    recent: std::collections::VecDeque::new(),
    counts: [0; 4],
    total: 0,
});

impl SpikeLog {
    fn record(&mut self, spike: FrameSpike) {
        self.total += 1;
        self.counts[spike.owner().index()] += 1;
        if self.recent.len() == TIMELINE_MAX {
            self.recent.pop_front();
        }
        self.recent.push_back(spike);
    }

    /// The periodic line, or `None` when the window had no spikes.
    fn line(&self) -> Option<String> {
        if self.total == 0 {
            return None;
        }
        use std::fmt::Write;
        let mut out = format!(
            "spike timeline: {} frame{} over {:.0} ms since the last line, owned by preparation={}, gpu_wait={}, present={}, unaccounted={}",
            self.total,
            if self.total == 1 { "" } else { "s" },
            SPIKE_MS,
            self.counts[SpikeOwner::Preparation.index()],
            self.counts[SpikeOwner::GpuWait.index()],
            self.counts[SpikeOwner::Present.index()],
            self.counts[SpikeOwner::Unaccounted.index()],
        );
        if self.total > self.recent.len() as u64 {
            let _ = write!(out, " (oldest {} not listed)", self.total - self.recent.len() as u64);
        }
        for spike in &self.recent {
            out.push_str(" | ");
            out.push_str(&spike.timeline_entry());
        }
        Some(out)
    }
}

/// Records a spike for the periodic timeline ([`Meter::frame_at`]).
fn record_spike(spike: FrameSpike) {
    SPIKES.lock().unwrap_or_else(|e| e.into_inner()).record(spike);
}

/// Drains the spikes since the last call and formats the timeline line.
fn take_spike_timeline() -> Option<String> {
    let log = std::mem::take(&mut *SPIKES.lock().unwrap_or_else(|e| e.into_inner()));
    log.line()
}

/// Appends a compact per-reason breakdown ` (reason=N, ...)` for non-zero
/// buckets so the 5-second status line stays parse-compatible with the leading
/// total while showing why draws or indirects were dropped.
fn write_drop_breakdown(out: &mut String, buckets: &[(&str, u64)], frames: f64) {
    use std::fmt::Write;
    let mut any_ge_half = false;
    for &(_, count) in buckets {
        if count > 0 && (count as f64 / frames) >= 0.5 {
            any_ge_half = true;
            break;
        }
    }
    let mut first = true;
    for &(label, count) in buckets {
        if count == 0 {
            continue;
        }
        let per_frame = count as f64 / frames;
        if any_ge_half && per_frame < 0.5 {
            continue;
        }
        if first {
            out.push_str(" (");
            first = false;
        } else {
            out.push_str(", ");
        }
        if per_frame >= 0.5 {
            let _ = write!(out, "{label}={per_frame:.0}");
        } else {
            let _ = write!(out, "{label}=<1");
        }
    }
    if !first {
        out.push(')');
    }
}

pub(super) struct Presenter {
    pub(super) swap_chain: IDXGISwapChain3,
    pub(super) allow_tearing: bool,
    pub(super) width: u32,
    pub(super) height: u32,
    pub(super) format: DXGI_FORMAT,
    pub(super) copy: HostList,
    /// With presents sent ahead ([`late_free_present`]): a list for each
    /// present in the air, and the submission it last flew as (it is used
    /// again once that one has finished).
    pub(super) ahead: Vec<(HostList, u64)>,
    pub(super) hwnd: HWND,
    pub(super) meter: Meter,
    /// Composes a second presented plane over the first ([`crate::compose`]).
    pub(super) composer: Option<crate::compose::Composer>,
    pub(super) panel: panel::Panel,
    /// Borderless ([`crate::borderless`]): a render-target view of the
    /// buffer to clear the black around the picture with (read as the list
    /// is recorded, so one serves every buffer).
    pub(super) clear_view: Option<ID3D12DescriptorHeap>,
    /// The swap chain is FFX's frame-interpolation one
    /// (`VICTORY_FSR_FRAMEGEN`, [`crate::framegen`]).
    pub(super) framegen: Option<crate::framegen::Swap>,
    /// The swap chain is NVIDIA Streamline's DLSS-G proxy swap chain
    /// (`VICTORY_DLSS_FRAMEGEN`, [`crate::dlss`]).
    pub(super) dlss_fg: Option<crate::dlss::DlssSwap>,
    /// HDR10 (`VICTORY_HDR10`): the swap chain's colour space and the
    /// monitor it is on ([`crate::hdr::Output`]).
    pub(super) hdr: crate::hdr::Output,
}

/// Where the picture (`image`, its size) goes in a window whose client area
/// is `client`, borderless ([`crate::borderless`]): the buffers the client
/// area's size and where the picture's top left corner is in them, centred
/// at its own size, when it fits and the aspect ratios differ (3840x2160 in
/// 5120x2160: 640 columns each side; 3840x2160 in 3840x2400: 120 rows
/// top/bottom); else `None`, so same-aspect lower-resolution outputs (e.g.
/// 1920x1080 on 3840x2160, or 3440x1440 on 5120x2160) scale to fill the
/// borderless window instead of postage-stamping at 1:1.
pub(super) fn pillarbox(image: (u32, u32), client: (u32, u32)) -> Option<((u32, u32), (u32, u32))> {
    let fits = client.0 >= image.0 && client.1 >= image.1;
    let same_aspect = image.0 > 0
        && image.1 > 0
        && client.0 > 0
        && client.1 > 0
        && ((image.0 as f64 / image.1 as f64) - (client.0 as f64 / client.1 as f64)).abs() < 0.03;
    (fits && client != image && !same_aspect)
        .then(|| (client, ((client.0 - image.0) / 2, (client.1 - image.1) / 2)))
}

/// The client area's size of `hwnd`; (0, 0) if minimized or unknown.
pub(super) fn client_size(hwnd: HWND) -> (u32, u32) {
    let mut rect = RECT::default();
    // SAFETY: a plain query of a window of this process.
    if unsafe { GetClientRect(hwnd, &mut rect) }.is_err() {
        return (0, 0);
    }
    ((rect.right - rect.left).max(0) as u32, (rect.bottom - rect.top).max(0) as u32)
}

/// The frame rate, shown in the window's caption every second and logged
/// every few seconds.
/// Makes the frame meter's lines of every 5 s: on a thread of ours
/// ("victory-meter"), so presenting goes on (`VICTORY_METER_THREAD`, on
/// unless `=0`: by the presenting thread, as before). Their counters are
/// taken a moment later than the frames they are divided by; they are only
/// logged. Never waits: the thread takes them in order.
pub(super) fn meter_lines(lines: impl FnOnce() + Send + 'static) {
    // Read here: whether the meter's lines of every 5 s leave the presenting thread.
    static ON: OnceLock<bool> = OnceLock::new();
    let on = *ON.get_or_init(|| std::env::var("VICTORY_METER_THREAD").as_deref() != Ok("0"));
    #[cfg(feature = "diagnostics")]
    let on = crate::ab::pick("VICTORY_METER_THREAD").unwrap_or(on);
    type Lines = Box<dyn FnOnce() + Send>;
    static TO: OnceLock<Option<Mutex<std::sync::mpsc::Sender<Lines>>>> = OnceLock::new();
    let to = on.then(|| {
        TO.get_or_init(|| {
            let (to, from) = std::sync::mpsc::channel::<Lines>();
            std::thread::Builder::new()
                .name("victory-meter".into())
                .spawn(move || {
                    for lines in from {
                        lines();
                    }
                })
                .ok()
                .map(|_| Mutex::new(to))
        })
        .as_ref()
    });
    match to.flatten() {
        Some(to) => {
            let lines: Lines = Box::new(lines);
            if let Err(back) = to.lock().unwrap_or_else(|e| e.into_inner()).send(lines) {
                (back.0)();
            }
        }
        None => lines(),
    }
}

pub(super) struct Meter {
    pub(super) last_present: windows::core::HRESULT,
    pub(super) since: std::time::Instant,
    pub(super) last_frame: std::time::Instant,
    pub(super) frame_ms: Vec<f32>,
    pub(super) frames: u32,
    #[cfg(feature = "diagnostics")]
    pub(super) copy_stats_frames: u64,
    pub(super) drawn: u64,
    pub(super) last_frame_drawn: u64,
    pub(super) last_sub_cpu_us: u64,
    pub(super) last_sub_gpu_us: u64,
    pub(super) last_pres_us: u64,
    pub(super) logged: std::time::Instant,
}

impl Meter {
    pub(super) fn new() -> Self {
        let now = std::time::Instant::now();
        let drawn = crate::draw::drawn();
        Meter {
            last_present: windows::Win32::Foundation::S_OK,
            since: now,
            last_frame: now,
            frame_ms: Vec::with_capacity(256),
            frames: 0,
            #[cfg(feature = "diagnostics")]
            copy_stats_frames: 0,
            drawn,
            last_frame_drawn: drawn,
            last_sub_cpu_us: SUBMISSION_US[0].load(Ordering::Relaxed),
            last_sub_gpu_us: SUBMISSION_US[1].load(Ordering::Relaxed),
            last_pres_us: PRESENT_US.load(Ordering::Relaxed),
            logged: now,
        }
    }

    /// Whether a frame completed at `now` makes the frame-rate line (must use
    /// the same `now` passed to [`Meter::record_present_at`] so `panel.frame`
    /// and `Meter::frame_at` roll over on the exact same frame).
    pub(super) fn line_due_at(&self, now: std::time::Instant) -> bool {
        now.saturating_duration_since(self.since) >= std::time::Duration::from_secs(1)
    }

    /// Record a frame once the swap chain has accepted it.
    #[cfg(test)]
    pub(super) fn record_present(&mut self, hwnd: HWND, status: windows::core::HRESULT) -> bool {
        self.record_present_at(hwnd, status, std::time::Instant::now())
    }

    /// Record a frame accepted at `now` (used by [`present_stage`] so pacing
    /// timestamps reflect actual `Present` completion on `victory-send`).
    pub(super) fn record_present_at(
        &mut self,
        hwnd: HWND,
        status: windows::core::HRESULT,
        now: std::time::Instant,
    ) -> bool {
        use windows::Win32::Foundation::S_OK;
        if status != S_OK && status != self.last_present {
            tracing::warn!(?status, "swap chain did not present the frame");
        }
        self.last_present = status;
        if status != S_OK {
            return false;
        }
        self.frame_at(hwnd, now);
        true
    }

    /// Counts a presented frame.
    #[allow(dead_code)]
    pub(super) fn frame(&mut self, hwnd: HWND) {
        self.frame_at(hwnd, std::time::Instant::now());
    }

    /// Counts a presented frame completed at `now`. A frame over [`SPIKE_MS`]
    /// is attributed to one CPU-side interval ([`SpikeOwner`]) and recorded for
    /// the periodic spike timeline.
    pub(super) fn frame_at(&mut self, hwnd: HWND, now: std::time::Instant) {
        #[cfg(feature = "diagnostics")]
        tracing::debug!(target: "victory_gpu::frame", token = crate::frame::current(), "present");
        #[cfg(feature = "diagnostics")]
        crate::copystat::presented();
        let dt_ms = now.saturating_duration_since(self.last_frame).as_secs_f32() * 1000.0;
        self.last_frame = now;
        if victory_core::logging::stats_enabled() {
            let cur_drawn = crate::draw::drawn();
            let cur_cpu = SUBMISSION_US[0].load(Ordering::Relaxed);
            let cur_gpu = SUBMISSION_US[1].load(Ordering::Relaxed);
            let cur_pres = PRESENT_US.load(Ordering::Relaxed);
            let d_draws = cur_drawn.saturating_sub(self.last_frame_drawn);
            let prep_ms = cur_cpu.saturating_sub(self.last_sub_cpu_us) as f64 / 1000.0;
            let gpu_wait_ms = cur_gpu.saturating_sub(self.last_sub_gpu_us) as f64 / 1000.0;
            let pres_ms = cur_pres.saturating_sub(self.last_pres_us) as f64 / 1000.0;
            self.last_frame_drawn = cur_drawn;
            self.last_sub_cpu_us = cur_cpu;
            self.last_sub_gpu_us = cur_gpu;
            self.last_pres_us = cur_pres;
            if self.frames > 0 && dt_ms >= SPIKE_MS {
                let making = crate::pipeline::making();
                let token = crate::frame::current();
                let spike = FrameSpike::new(token, d_draws, f64::from(dt_ms), prep_ms, gpu_wait_ms, pres_ms);
                record_spike(spike);
                let owner = spike.owner();
                let unaccounted = spike.unaccounted_ms;
                meter_lines(move || {
                    tracing::info!(
                        target: victory_core::logging::STATS_TARGET,
                        "stutter: frame={dt_ms:.1}ms (prep {prep_ms:.1}ms, gpu_wait {gpu_wait_ms:.1}ms, present {pres_ms:.1}ms, unaccounted {unaccounted:.1}ms) | owner={} | draws={d_draws} | pipe_making={making} | token={token}",
                        owner.label()
                    );
                });
            }
        }
        if self.frame_ms.len() < 2048 {
            self.frame_ms.push(dt_ms);
        }
        self.frames += 1;
        #[cfg(feature = "diagnostics")]
        {
            self.copy_stats_frames += 1;
        }
        let elapsed = now.saturating_duration_since(self.since);
        if elapsed < std::time::Duration::from_secs(1) {
            return;
        }
        let drawn = crate::draw::drawn();
        let frames = f64::from(self.frames);
        let fps = frames / elapsed.as_secs_f64();
        let ms = elapsed.as_secs_f64() * 1000.0 / frames;
        let draws = (drawn - self.drawn) as f64 / frames;
        let mut samples = std::mem::replace(&mut self.frame_ms, Vec::with_capacity(256));
        (self.since, self.frames, self.drawn) = (now, 0, drawn);
        // The lines (every second, and more every 5 s: sorting, system
        // calls, some forty lines written) are made by a thread of ours
        // ([`meter_lines`]), not by the presenting thread, the lane: about
        // 3 ms each second there (run ask-1), and 30 ms each 5 s (lane2-0).
        // Their counters are taken there, a moment after the frames counted.
        let five = self.logged.elapsed() >= std::time::Duration::from_secs(5);
        if five {
            self.logged = std::time::Instant::now();
        }
        let stats = victory_core::logging::stats_enabled();
        // SAFETY: plain foreground window query on the presenting thread.
        let focused = unsafe { GetForegroundWindow() } == hwnd;
        #[cfg(feature = "diagnostics")]
        let copy_stats_frames = if five && stats { std::mem::take(&mut self.copy_stats_frames) as f64 } else { 0.0 };
        meter_lines(move || {
            // Of a frame, ms preparing submissions and ms waiting for the GPU.
            let [cpu, gpu] = [0, 1].map(|i| {
                SUBMISSION_US[i].swap(0, Ordering::Relaxed) as f64 / 1000.0 / frames
            });
            let present_ms = PRESENT_US.swap(0, Ordering::Relaxed) as f64 / 1000.0 / frames;
            let (idle_ms, thin_ms) = crate::queue::behind_stood_ms(frames, !stats);
            let [copy_ms, copy_mb, texture_ms, texture_mb] = [0, 1, 2, 3].map(|i| {
                let scale = if i % 2 == 0 { 1e3 } else { 1e6 };
                PREPARING[i].swap(0, Ordering::Relaxed) as f64 / scale / frames
            });
            let [back_ms, back_mb] = [0, 1].map(|i| {
                COPY_BACK[i].swap(0, Ordering::Relaxed) as f64 / [1e3, 1e6][i] / frames
            });
            let drop_counts = crate::draw::take_dropped_reasons();
            let dropped = drop_counts.total() as f64 / frames;
            let indirect_counts = crate::list::take_indirect_reasons();
            let indirect = indirect_counts.total() as f64 / frames;
            if five {
                let making = crate::pipeline::making();
                let mut pipe_note = String::new();
                if making > 0 || dropped >= 0.5 || indirect >= 0.5 {
                    use std::fmt::Write;
                    let _ = write!(pipe_note, " | pipe={making} making");
                    if dropped >= 0.5 {
                        let _ = write!(pipe_note, ", {dropped:.0} dropped");
                        write_drop_breakdown(
                            &mut pipe_note,
                            &[
                                ("builder", drop_counts.builder),
                                ("no_pipe", drop_counts.no_pipeline),
                                ("bind", drop_counts.bind),
                                ("prepare", drop_counts.prepare),
                                ("other", drop_counts.other),
                            ],
                            frames,
                        );
                    }
                    if indirect >= 0.5 {
                        let _ = write!(pipe_note, ", {indirect:.0} indirect_dropped");
                        write_drop_breakdown(
                            &mut pipe_note,
                            &[
                                ("sig", indirect_counts.sig),
                                ("exec", indirect_counts.exec),
                                ("mesh_x", indirect_counts.mesh_x),
                            ],
                            frames,
                        );
                    }
                }
                tracing::info!(
                    "{fps:.1} fps | {ms:.1}ms (prep {cpu:.1}ms, gpu {gpu:.1}ms, present {present_ms:.1}ms, idle {idle_ms:.1}ms, thin {thin_ms:.1}ms, readback {back_ms:.1}ms) | focused={focused} | draws={draws:.0}{pipe_note}"
                );
            }
            super::gpu_timings::line(frames, ms);
            if stats && five && let Some(line) = take_spike_timeline() {
                tracing::info!(target: victory_core::logging::STATS_TARGET, "{line}");
            }
            if !stats {
                let _ = (copy_ms, copy_mb, texture_ms, texture_mb, back_mb, &samples);
                #[cfg(feature = "diagnostics")]
                let _ = copy_stats_frames;
                crate::list::thin::reset_line();
                return;
            }
            if !samples.is_empty() {
                samples.sort_unstable_by(f32::total_cmp);
                let n = samples.len();
                let pct = |p: f64| samples[((n as f64 * p).floor() as usize).min(n - 1)];
                let p50 = pct(0.50);
                let p95 = pct(0.95);
                let p99 = pct(0.99);
                let max_ms = samples[n - 1];
                let over_25 = samples.iter().filter(|&&v| v > 25.0).count();
                let over_50 = samples.iter().filter(|&&v| v > 50.0).count();
                let low1_fps = if p99 > 0.001 { 1000.0 / p99 } else { 0.0 };
                tracing::info!(
                    target: victory_core::logging::STATS_TARGET,
                    "frame pacing: n={n} p50={p50:.1}ms p95={p95:.1}ms p99={p99:.1}ms max={max_ms:.1}ms 1%low={low1_fps:.1}fps >25ms={over_25} >50ms={over_50}"
                );
            }
            let mesh_largest = MESH_GROUPS[0].swap(0, Ordering::Relaxed);
            let mesh_groups = MESH_GROUPS[1].swap(0, Ordering::Relaxed) as f64 / frames;
            let refused = BUDGET_NOTES[0].swap(0, Ordering::Relaxed) as f64 / frames;
            let biggest = BUDGET_NOTES[1].swap(0, Ordering::Relaxed);
            tracing::info!(
                target: victory_core::logging::STATS_TARGET,
                "indirect mesh dispatches: the largest group count asked for {mesh_largest} (run: at most 65535), {mesh_groups:.0} groups asked per frame; {refused:.2} indirect records a frame ran empty for want of their list's budget (2^27), the largest cost of one {biggest} (0: under 2^22)"
            );
            crate::shadow::exact_line(frames);
            crate::descriptor::sync_line(frames);
            super::prep_phase_line(frames);
            late_line(frames);
            crate::queue::behind_line(frames);
            card_clock_line(frames, ms);
            upq::line(frames);
            rec::line(frames);
            skip_empty_line(frames);
            joints::line(frames);
            crate::queues::line(frames);
            crate::finals::line(frames);
            #[cfg(feature = "diagnostics")]
            spans::line(frames);
            crate::shadow::back_line(frames);
            crate::shadow::kinds_line(frames);
            if let Some(line) = crate::shadow::filter_line(frames) {
                tracing::info!(target: victory_core::logging::STATS_TARGET, "{line}");
            }
            #[cfg(feature = "diagnostics")]
            split_line(frames);
            {
                let [passes, pieces, compares] = [0, 1, 2].map(|i| CARD_PASSES[i].swap(0, Ordering::Relaxed) as f64 / frames);
                if passes + compares > 0.0 {
                    tracing::info!(
                        target: victory_core::logging::STATS_TARGET,
                        "our passes over copies in the card's memory per frame: {passes:.0} hash passes over {pieces:.0} pieces after \
                         ranges were sent up (VICTORY_CARD_REHASH_RUNS=1 joins them: now {}), {compares:.0} compare passes",
                        if rehash_runs() { "on" } else { "off" }
                    );
                }
            }
            {
                let [own, asking, still, all] =
                    [0, 1, 2, 3].map(|i| crate::texture::REFRESH_WAITS[i].swap(0, Ordering::Relaxed) as f64 / 1000.0 / frames);
                if all >= 1.0 {
                    tracing::info!(
                        target: victory_core::logging::STATS_TARGET,
                        "texture refreshes per frame, all threads: {all:.1} ms, of them {own:.1} ms waiting for a texture another thread \
                         is refreshing, {asking:.1} ms asking the write watch and the guards, {still:.1} ms waiting for title memory to \
                         hold still (the runtime remapping it); the rest is reading, hashing and detiling"
                    );
                }
                let [through, left, filled, short] =
                    [0, 1, 2, 3].map(|i| crate::texture::UNLOCKED[i].swap(0, Ordering::Relaxed) as f64 / frames);
                if through + left + filled > 0.0 {
                    tracing::info!(
                        target: victory_core::logging::STATS_TARGET,
                        "texture refreshes that did not wait for title memory to hold still, per frame (VICTORY_TEXTURE_NO_WAIT=1): \
                         {through:.1} read through the kernel, {left:.1} left for the next refresh (a page was not there), \
                         {filled:.1} first fillings from the pages there (VICTORY_TEXTURE_FILL=0: left empty), {short:.1} of them \
                         with less than was mapped (looked at again)"
                    );
                }
            }
            {
                let [copies, joined] = [0, 1].map(|i| COPIES_JOINED[i].swap(0, Ordering::Relaxed) as f64 / frames);
                if copies > 0.0 {
                    tracing::info!(
                        target: victory_core::logging::STATS_TARGET,
                        "title buffer copies recorded per frame: {copies:.0}, of them {joined:.0} continue the one before \
                         (VICTORY_JOIN_COPIES=1 makes those one copy with it: now {})",
                        if join_copies() { "on" } else { "off" }
                    );
                }
            }
            // Passes over the heap's buffer views for shaders that pick them by index.
            let picked = crate::draw::HEAP_BUFFER_PASSES.swap(0, Ordering::Relaxed) as f64 / frames;
            let picked_ms =
                crate::draw::HEAP_BUFFER_MICROS.swap(0, Ordering::Relaxed) as f64 / 1e3 / frames;
            // Copies between depth textures and their colour twins, each way.
            let [twin_to_depth, twin_to_colour] =
                [2, 3].map(|i| crate::resource::TWINS[i].swap(0, Ordering::Relaxed) as f64 / frames);
            // Depth planes drawn from their twins.
            let planes = crate::resource::PLANES[0].swap(0, Ordering::Relaxed) as f64 / frames;
            // Copies in the card's memory (`crate::shadow::cards`).
            let card = crate::shadow::card_stats();
            #[cfg(feature = "diagnostics")]
            let slow = crate::watch::slow_asks();
            // Over the same frames as the counts above.
            #[cfg(feature = "diagnostics")]
            let drops = crate::pipeline::take_drops();
            if !five {
                return;
            }
            if super::mem_breakdown_on() {
                crate::descriptor::views_line();
                crate::descriptor::kept_line();
            }
                tracing::info!(
                    target: victory_core::logging::STATS_TARGET,
                    "placed texture views: {} writes of another view of the texture a slot showed (it kept the old view until the new was made)",
                    crate::descriptor::host::KEPT_VIEWS.load(Ordering::Relaxed)
                );
                crate::tiles::status();
                // (Only with `VICTORY_HW_RT=1`.)
                crate::hwrt::report_line(frames);
                {
                    let [queued, due, away, partly, oldest] =
                        [0, 1, 2, 3, 4].map(|i| crate::draw::HEAP_TEXTURES_QUEUE[i].load(Ordering::Relaxed));
                    let [same, parts, tails] =
                        [0, 1, 2].map(|i| crate::draw::HEAP_TEXTURES_PARTLY[i].load(Ordering::Relaxed));
                    tracing::info!(
                        target: victory_core::logging::STATS_TARGET,
                        "textures picked by index, the queue: {queued} slots, {due} of them due (the oldest written {oldest} frames ago), \
                         {away} waiting for their memory, {partly} uploaded in part; since the start: {} slots found uploaded already by \
                         the draws that read them through tables, {} writes of tables' slots (due some frames later), {} slots taken out \
                         as read through a table, {parts} uploads of textures not all mapped ({tails} of them without their first page), \
                         {same} looks that found no more mapped; {} slots made stale by a newer view of other memory there, \
                         {} ranges of memory mapped, unmapped or written under texture views ({} dropped), {} slots made due by them, \
                         {} made slots found unmapped and made null",
                        crate::draw::HEAP_TEXTURES_TABLED.load(Ordering::Relaxed),
                        crate::descriptor::host::TABLED_WRITES[0].load(Ordering::Relaxed),
                        crate::descriptor::host::TABLED_WRITES[1].load(Ordering::Relaxed),
                        crate::descriptor::host::STALE[0].load(Ordering::Relaxed),
                        crate::descriptor::host::STALE[1].load(Ordering::Relaxed),
                        crate::descriptor::host::STALE[2].load(Ordering::Relaxed),
                        crate::descriptor::host::STALE[3].load(Ordering::Relaxed),
                        crate::descriptor::host::STALE[4].load(Ordering::Relaxed)
                    );
                    if let Some([rechecks, an, ag, am, fnull, fg, fm]) =
                        crate::descriptor::with_view_heap(crate::descriptor::host::HostHeap::queue_shown)
                    {
                        tracing::info!(
                            target: victory_core::logging::STATS_TARGET,
                            "textures picked by index, what their waiting slots show now: of those waiting for their memory {an} \
                             nothing (null: black, alpha 0), {ag} the gray stand-in, {am} something made (an older view or texture \
                             they keep); of those not looked at yet {fnull} nothing, {fg} the gray stand-in, {fm} something made; \
                             {rechecks} slots uploaded whole wait for a look again (VICTORY_WAIT_STANDIN={}: the gray stand-in for \
                             slots that would show nothing)",
                            u8::from(crate::descriptor::host::wait_standin())
                        );
                    }
                    let [unsteady, past, past_changed] =
                        [0, 1, 2].map(|i| crate::draw::UNSTEADY_LOOKS[i].load(Ordering::Relaxed));
                    let [same, changed] = [0, 1].map(|i| crate::draw::HEAP_TEXTURES_RECHECKED[i].load(Ordering::Relaxed));
                    tracing::info!(
                        target: victory_core::logging::STATS_TARGET,
                        "textures picked by index looked at again after their upload, since the start: {same} found as they were, \
                         {changed} found changed since their upload (looked at and uploaded again); {unsteady} slots found changed kept on being \
                         looked at (VICTORY_RECHECK_ALWAYS); {past} looks at the schedule's last step or past it, {past_changed} of \
                         them found the texture changed"
                    );
                }
                tracing::info!(
                    target: victory_core::logging::STATS_TARGET,
                    "slots of textures made while lists sent before them ran, shown once those had run (VICTORY_SHOW_NEW_LATER={}), since the start: {}",
                    u8::from(crate::descriptor::host::show_new_later()),
                    crate::descriptor::host::NEW_LATER.load(Ordering::Relaxed)
                );
                tracing::info!(target: victory_core::logging::STATS_TARGET, "textures shown, since the start (crate::texlate): {}", crate::texlate::line());
                tracing::info!(target: victory_core::logging::STATS_TARGET, "{}", crate::descriptor::host::neutral_line());
                #[cfg(feature = "diagnostics")]
                for line in crate::late::lines() {
                    tracing::info!(target: victory_core::logging::STATS_TARGET, "{line}");
                }
                if let Some(line) = crate::texstore::line() {
                    tracing::info!(target: victory_core::logging::STATS_TARGET, "{line}");
                }
                if crate::resource::held_only() {
                    let [copies, bytes, grown, whole] = [0, 1, 2, 3].map(|i| crate::resource::HELD[i].load(Ordering::Relaxed));
                    let [flipped, missed] = [0, 1].map(|i| crate::descriptor::host::FLIPPED[i].load(Ordering::Relaxed));
                    let [kept, on_card, uploaded, not_kept] =
                        [0, 1, 2, 3].map(|i| crate::texture::KEEP[i].load(Ordering::Relaxed));
                    tracing::info!(
                        target: victory_core::logging::STATS_TARGET,
                        "textures from the first level viewed (VICTORY_HELD_LEVELS=0: whole), since the start: {copies} host copies of the \
                         levels viewed alone ({} MB on the card, {} MB of title memory whole), {grown} replaced by one with more levels \
                         (VICTORY_KEEP_LEVELS={}: {kept} first uploads took levels of the old copy on the card, {on_card} levels copied on \
                         the card, {uploaded} levels uploaded from title memory, {not_kept} times the old copy's levels were not taken: \
                         written since, unlike, or not known), {flipped} slots made from their new view after its upload had run \
                         ({missed} written again first); {} uploads left \
                         out as the host copy held those bytes (VICTORY_TEXTURE_SAME=0: made); {} MB of texture blocks free; \
                         {} looks for textures to let go, {:.2} ms each, the longest {:.1}",
                        bytes >> 20,
                        whole >> 20,
                        u8::from(crate::texture::keep_levels()),
                        crate::draw::HEAP_TEXTURES_SAME.load(Ordering::Relaxed),
                        crate::pool::texture_room() >> 20,
                        crate::resource::SWEPT_US[0].load(Ordering::Relaxed),
                        crate::resource::SWEPT_US[1].load(Ordering::Relaxed) as f64
                            / 1e3
                            / crate::resource::SWEPT_US[0].load(Ordering::Relaxed).max(1) as f64,
                        crate::resource::SWEPT_US[2].load(Ordering::Relaxed) as f64 / 1e3
                    );
                }
                {
                    let mode = crate::watch::page_writes();
                    let [writes, bytes, guarded, plain] = [0, 1, 2, 3].map(|i| crate::watch::WRITTEN[i].load(Ordering::Relaxed));
                    let [kept, dropped, slots, uploaded] =
                        [0, 1, 2, 3].map(|i| crate::descriptor::host::PAGE_WRITES[i].load(Ordering::Relaxed));
                    tracing::info!(
                        target: victory_core::logging::STATS_TARGET,
                        "writes behind the guards, since the start: {writes} DirectStorage writes into physical pages at addresses the \
                         title had mapped ({} MB); {guarded} guarded 64 KiB blocks of host copies lay under them ({}); {plain} reads to \
                         plain addresses finished ({}); {kept} ranges under texture views kept for the texture pass ({dropped} dropped); \
                         {slots} slots of placed textures held their bytes, {uploaded} of them uploaded before the write ({}) \
                         (VICTORY_PAGE_WRITES: unset or guards opens the guarded blocks, 0 counts only, 1, slots, all)",
                        bytes >> 20,
                        if mode & 1 != 0 { "opened, taken again" } else { "left as they were" },
                        if mode & 4 != 0 { "told as well" } else { "counted only" },
                        if mode & 2 != 0 { "made due again" } else { "left as they were" }
                    );
                }
                #[cfg(feature = "diagnostics")]
                tracing::info!(
                    target: victory_core::logging::STATS_TARGET,
                    "write-watch askings of a millisecond or more: {:.1} a frame, {:.1} ms a frame; the longest asking {:.1} ms",
                    slow[0] as f64 / frames,
                    slow[1] as f64 / 1e3 / frames,
                    slow[2] as f64 / 1e3
                );
                if crate::shadow::cards() {
                    let per_frame = |i: usize| card[i] as f64 / frames;
                    tracing::info!(
                        target: victory_core::logging::STATS_TARGET,
                        "host copies in the card's memory: {} copies {} MB, their bytes from before {} MB; per frame: \
                         {:.1} MB sent up in {:.0} ranges, {:.0} pieces compared on the card, {:.0} of them fetched \
                         ({:.1} MB) with {:.1} more waits for the card ({:.1} ms)",
                        card[7],
                        card[8] >> 20,
                        card[9] >> 20,
                        per_frame(0) / 1e6,
                        per_frame(1),
                        per_frame(2),
                        per_frame(3),
                        per_frame(4) / 1e6,
                        per_frame(5),
                        per_frame(6) / 1e3
                    );
                }
                tracing::info!(
                    target: victory_core::logging::STATS_TARGET,
                    "frame detail: copies {copy_ms:.1}ms {copy_mb:.1}MB, textures {texture_ms:.1}ms {texture_mb:.1}MB, \
                     readback {back_ms:.1}ms {back_mb:.1}MB; heap_buf {picked:.1} passes {picked_ms:.1}ms; \
                     tex_slots placed={placed} obj={objects}; picked_tex uploaded={picked_textures} ({picked_mb}MB) wait={picked_waiting} away={picked_away}; \
                     depth_uav made={du0} bound={du1} cleared={du2} refused={du3}; {refused}",
                    picked_textures = crate::draw::HEAP_TEXTURES.load(Ordering::Relaxed),
                    picked_mb = crate::draw::HEAP_TEXTURE_BYTES.load(Ordering::Relaxed) >> 20,
                    picked_waiting = crate::draw::HEAP_TEXTURES_WAITING.load(Ordering::Relaxed),
                    picked_away = crate::draw::HEAP_TEXTURES_AWAY.load(Ordering::Relaxed),
                    du0 = crate::resource::DEPTH_UNORDERED[0].load(Ordering::Relaxed),
                    du1 = crate::resource::DEPTH_UNORDERED[1].load(Ordering::Relaxed),
                    du2 = crate::resource::DEPTH_UNORDERED[2].load(Ordering::Relaxed),
                    du3 = crate::resource::DEPTH_UNORDERED[3].load(Ordering::Relaxed),
                    refused = format!(
                        "refused_views={} (own={}) | twins alive={} missing={} to_depth={twin_to_depth:.1} to_col={twin_to_colour:.1} | planes={planes:.1}/f not_back={} early={} now={}",
                        crate::descriptor::host::REFUSED_VIEWS.load(Ordering::Relaxed),
                        crate::shadow::OWN_MADE.load(Ordering::Relaxed),
                        crate::resource::TWINS[0].load(Ordering::Relaxed),
                        crate::resource::TWINS[1].load(Ordering::Relaxed),
                        crate::resource::PLANES[1].load(Ordering::Relaxed),
                        crate::resource::PLANES[2].load(Ordering::Relaxed),
                        PLANES_NOW.load(Ordering::Relaxed)
                    ),
                    placed = crate::descriptor::host::PLACED_TEXTURE_SLOTS.load(Ordering::Relaxed),
                    objects = crate::descriptor::host::OBJECT_TEXTURE_SLOTS.load(Ordering::Relaxed)
                );
                crate::recomp_mem::log_five_seconds(frames);
                #[cfg(feature = "diagnostics")]
                {
                    let put = [0, 1, 2, 3].map(|i| crate::shadow::PUT[i].swap(0, Ordering::Relaxed) as f64 / frames);
                    tracing::info!(
                        target: victory_core::logging::STATS_TARGET,
                        "what shaders wrote put into title memory per frame (VICTORY_EXACT_BACK): {:.0} pieces in {:.0} writes, {:.1} MB; {:.0} pieces joined over gaps",
                        put[0],
                        put[1],
                        put[2] / 1e6,
                        put[3]
                    );
                    traffic::line(copy_stats_frames);
                    crate::copystat::log(copy_stats_frames);
                    for (why, n) in drops.iter().take(40) {
                        tracing::info!(
                            target: victory_core::logging::STATS_TARGET,
                            "dropped {:.1}/frame without a host pipeline: {why}",
                            *n as f64 / frames
                        );
                    }
                }
        });
        ensure_window_title(hwnd);
    }
}

/// Ensures the game window displays `"Revictory"` (without frame stats) without
/// blocking the presenting thread.
fn ensure_window_title(hwnd: HWND) {
    if hwnd.0.is_null() {
        return;
    }
    const WANT: &[u16] = &[
        b'R' as u16, b'e' as u16, b'v' as u16, b'i' as u16, b'c' as u16,
        b't' as u16, b'o' as u16, b'r' as u16, b'y' as u16,
    ];
    let mut buffer = [0u16; 64];
    // SAFETY: reads the window's own text without sending a cross-thread message.
    let n = unsafe { InternalGetWindowText(hwnd, &mut buffer) }.max(0) as usize;
    if buffer.get(..n) == Some(WANT) {
        return;
    }
    // Setting the text waits for the window's thread (a title thread, which
    // may not pump for a while), so a background thread performs it and
    // presenting never waits.
    static PENDING: Mutex<Option<usize>> = Mutex::new(None);
    static SETTER: std::sync::Once = std::sync::Once::new();
    *PENDING.lock().unwrap_or_else(|e| e.into_inner()) = Some(hwnd.0 as usize);
    SETTER.call_once(|| {
        let _ = std::thread::Builder::new()
            .name("victory-caption".into())
            .spawn(|| {
                loop {
                    let next = PENDING.lock().unwrap_or_else(|e| e.into_inner()).take();
                    match next {
                        // SAFETY: a window handle and a static NUL-terminated caption.
                        Some(hwnd) => unsafe {
                            let _ = SetWindowTextW(HWND(hwnd as *mut _), w!("Revictory"));
                        },
                        None => std::thread::sleep(std::time::Duration::from_millis(100)),
                    }
                }
            });
    });
}

/// Applies the embedded application icon (resource ID 1) to `hwnd` without
/// blocking the presenting thread.
fn apply_window_icon(hwnd: HWND) {
    if hwnd.0.is_null() {
        return;
    }
    let big = load_app_icon(false);
    let small = load_app_icon(true);
    // SAFETY: `SendNotifyMessageW` returns immediately across threads.
    unsafe {
        if !big.0.is_null() {
            let _ = SendNotifyMessageW(hwnd, WM_SETICON, WPARAM(ICON_BIG as usize), LPARAM(big.0 as isize));
        }
        if !small.0.is_null() {
            let _ = SendNotifyMessageW(hwnd, WM_SETICON, WPARAM(ICON_SMALL as usize), LPARAM(small.0 as isize));
        }
    }
}

fn finish_present(
    p: &mut Presenter,
    status: windows::core::HRESULT,
    finished_at: std::time::Instant,
    generated: bool,
    dlss_generated: bool,
) -> bool {
    if status == windows::Win32::Foundation::S_OK {
        if let Some(fg) = p.framegen.as_mut() {
            fg.after_present(&p.swap_chain, generated);
            p.panel.set_generation(fg.rate());
        } else if let Some(fg) = p.dlss_fg.as_mut() {
            fg.after_present(dlss_generated);
            p.panel.set_generation(fg.rate());
        }
        p.panel.frame(p.meter.line_due_at(finished_at), finished_at);
    }
    p.meter.record_present_at(p.hwnd, status, finished_at)
}

/// Whether `IDXGISwapChain3::Present` can be decoupled onto `victory-send`
/// (`present_stage`): requires presenting ahead and a direct DXGI swap chain.
/// Both AMD FidelityFX Frame Generation proxy swap chains (`p.framegen`) and
/// NVIDIA Streamline DLSS-G (`p.dlss_fg`) expect same-thread `Present` around
/// their `before_present`/`after_present` hooks (calling FFX proxy `Present`
/// from `victory-send` stalls ~37 ms/frame).
const fn can_defer_present(presenting_ahead: bool, has_framegen: bool, has_dlss_fg: bool) -> bool {
    presenting_ahead && !has_framegen && !has_dlss_fg
}

/// Completes the previous frame's asynchronous `Present` (if any) before this
/// frame touches `ResizeBuffers`, `GetCurrentBackBufferIndex`, `before_present`,
/// or `p.panel.draw`.
fn finish_previous(p: &mut Presenter) {
    if let Some(done) = present_stage::take_previous() {
        let _meter = crate::timeline::span("the frame meter");
        let _ = finish_present(p, done.status, done.finished_at, done.generated, done.dlss_generated);
    }
}

impl Host {
    /// Shows `texture`, optionally alpha-compositing a second `overlay` plane
    /// over it (Series S two-plane presentation), and returns them to their states.
    pub(crate) fn present_planes(
        &self,
        texture: &ID3D12Resource,
        state: u32,
        overlay: Option<(&ID3D12Resource, u32)>,
        frame: u64,
    ) -> Option<bool> {
        self.present_planes_inner(texture, state, overlay, frame, true)
    }

    fn present_planes_inner(
        &self,
        texture: &ID3D12Resource,
        state: u32,
        overlay: Option<(&ID3D12Resource, u32)>,
        frame: u64,
        allow_adjust: bool,
    ) -> Option<bool> {
        aside::shown();
        // SAFETY: a live resource.
        let desc = unsafe { texture.GetDesc() };
        let planes = overlay.and_then(|(over, over_state)| {
            // SAFETY: a live overlay resource.
            let over_desc = unsafe { over.GetDesc() };
            Some((
                over,
                D3D12_RESOURCE_STATES(over_state as i32),
                crate::compose::view(&desc)?,
                crate::compose::view(&over_desc)?,
            ))
        });
        // HDR10 (`VICTORY_HDR10`): whether the title's picture is PQ, as it
        // declared it (or, without that, as it was told HDR mode and is
        // 10-bit). The two-plane composite targets a 10-bit back buffer for
        // a PQ picture; without HDR10 the format is the 8-bit SDR one as
        // before.
        let picture = swap_format(desc.Format).map_or(crate::hdr::Encoding::Sdr, crate::hdr::picture_encoding);
        let format = if planes.is_some() {
            if picture == crate::hdr::Encoding::Pq {
                DXGI_FORMAT_R10G10B10A2_UNORM
            } else {
                DXGI_FORMAT_R8G8B8A8_UNORM
            }
        } else {
            let Some(format) = swap_format(desc.Format) else {
                tracing::warn!(format = desc.Format.0, "cannot present this format");
                return None;
            };
            format
        };
        // Live exposure (`VICTORY_EXPOSURE`) needs the picture drawn through
        // a pass that adjusts it, not copied as it is.
        let mut adjust = if allow_adjust && planes.is_none() && crate::compose::exposure_active() {
            crate::compose::view(&desc)
        } else {
            None
        };
        let mut want_composer = planes.is_some() || adjust.is_some();
        let (width, height) = (desc.Width as u32, desc.Height);
        let mut presenter = self.presenter.lock().unwrap_or_else(|e| e.into_inner());
        if presenter.is_none() {
            *presenter = match self.presenter(width, height, format) {
                Ok(p) => Some(p),
                Err(e) => {
                    tracing::warn!(error = %e, "no swap chain");
                    return None;
                }
            };
        }
        let state_u32 = state;
        let p = presenter.as_mut()?;
        finish_previous(p);
        if want_composer && p.composer.is_none() {
            match crate::compose::Composer::new(self, format) {
                Ok(c) => p.composer = Some(c),
                Err(e) => {
                    if planes.is_some() {
                        tracing::warn!(error = %e, "two-plane composer not made; showing base plane only");
                        drop(presenter);
                        return self.present_planes_inner(texture, state_u32, None, frame, false);
                    }
                    tracing::warn!(error = %e, "exposure composer not made; copying picture directly");
                    adjust = None;
                    want_composer = false;
                }
            }
        }
        // Borderless, one plane: the buffers the window's size, the picture
        // in the middle of them at its own size. Minimized (no client area),
        // as the buffers are.
        let boxed = if planes.is_none() && crate::borderless() {
            let client = match client_size(p.hwnd) {
                (0, _) | (_, 0) => (p.width, p.height),
                client => client,
            };
            pillarbox((width, height), client)
        } else {
            None
        };
        if boxed.is_some() && p.clear_view.is_none() {
            // SAFETY: a plain descriptor heap of one render-target view.
            p.clear_view = unsafe {
                self.device.CreateDescriptorHeap::<ID3D12DescriptorHeap>(&D3D12_DESCRIPTOR_HEAP_DESC {
                    Type: D3D12_DESCRIPTOR_HEAP_TYPE_RTV,
                    NumDescriptors: 1,
                    ..Default::default()
                })
            }
            .inspect_err(|e| tracing::warn!(error = %e, "borderless: no view to clear the sides with; the picture is stretched"))
            .ok();
        }
        let boxed = boxed.filter(|_| p.clear_view.is_some());
        let (buffer_width, buffer_height) = boxed.map_or((width, height), |(size, _)| size);
        if (p.width, p.height, p.format) != (buffer_width, buffer_height, format) {
            // Presents sent ahead hold back buffers until they have run.
            settle_now(WHY_SYNC);
            if let Some(fg) = p.framegen.as_mut() {
                fg.resizing();
            }
            if let Some(fg) = p.dlss_fg.as_mut() {
                fg.resizing();
            }
            // SAFETY: no back buffer is held; every submission was waited for.
            let flags = if p.allow_tearing {
                DXGI_SWAP_CHAIN_FLAG_ALLOW_TEARING
            } else {
                DXGI_SWAP_CHAIN_FLAG(0)
            };
            let resized = unsafe {
                p.swap_chain.ResizeBuffers(
                    BUFFERS,
                    buffer_width,
                    buffer_height,
                    format,
                    flags,
                )
            };
            match resized {
                Ok(()) => {
                    if p.format != format {
                        p.composer = None;
                    }
                    (p.width, p.height, p.format) = (buffer_width, buffer_height, format);
                    if let Some(fg) = p.framegen.as_mut() {
                        fg.resized(&p.swap_chain, (buffer_width, buffer_height), format);
                    }
                    if let Some(fg) = p.dlss_fg.as_mut() {
                        fg.resized((buffer_width, buffer_height), format);
                    }
                    // Resizing makes the buffers again: an HDR10 color space
                    // set before must be set again for the new ones.
                    p.hdr.buffers_remade();
                    tracing::info!(
                        width = buffer_width,
                        height = buffer_height,
                        picture = ?(width, height),
                        at = ?boxed.map(|(_, at)| at),
                        format = format.0,
                        frame,
                        "the swap chain's buffers were made again for another size or format"
                    );
                    self.log_video_memory("right after the swap chain's buffers were made again");
                }
                Err(e) => {
                    tracing::warn!(error = %e, width, height, "swap chain not resized");
                    return None;
                }
            }
        }
        // HDR10: the swap chain's colour space for this picture on the
        // monitor the window is on now. A PQ picture on a monitor that is not
        // in HDR mode is drawn through the composer, tone-mapped to SDR.
        let plan = p.hdr.update(&p.swap_chain, p.hwnd, format, picture);
        if plan.tonemap && allow_adjust && planes.is_none() && adjust.is_none() {
            adjust = crate::compose::view(&desc);
            want_composer |= adjust.is_some();
        }
        if want_composer && p.composer.is_none() {
            match crate::compose::Composer::new(self, format) {
                Ok(c) => p.composer = Some(c),
                Err(e) => {
                    if planes.is_some() {
                        tracing::warn!(error = %e, "two-plane composer not made after resize; showing base plane only");
                        drop(presenter);
                        return self.present_planes_inner(texture, state_u32, None, frame, false);
                    }
                    tracing::warn!(error = %e, "exposure composer not made after resize; copying picture directly");
                    adjust = None;
                }
            }
        }
        let state = D3D12_RESOURCE_STATES(state_u32 as i32);
        // SAFETY: our swap chain, list and live source texture(s).
        unsafe {
            let index = p.swap_chain.GetCurrentBackBufferIndex();
            let Ok(back) = p.swap_chain.GetBuffer::<ID3D12Resource>(index) else {
                return None;
            };
            // Sent ahead ([`late_free_present`]) unless the frame is to be
            // read back at once (a saved or listed frame): then a list of
            // its own, one whose last flight has finished or a new one.
            #[cfg(feature = "diagnostics")]
            let (save, read_now) = crate::capture::present_plan(frame);
            #[cfg(not(feature = "diagnostics"))]
            let read_now = false;
            let slot = if late_free_present() && !read_now {
                let finished = FINISHED.load(Ordering::Acquire);
                p.ahead.iter().position(|(_, flown)| *flown <= finished).or_else(|| {
                    let list = self.new_list().ok()?;
                    list.close();
                    p.ahead.push((list, 0));
                    Some(p.ahead.len() - 1)
                })
            } else {
                None
            };
            let copy = match slot {
                Some(i) => &p.ahead[i].0,
                None => &p.copy,
            };
            copy.reset();
            copy.keep(texture);
            let list = &copy.list;
            // Whether the title itself presented two planes (the Series S
            // profile): the frame generation's base is then the first one.
            let two_plane = planes.is_some();
            let composed = if let Some((over, over_state, base_fmt, over_fmt)) = planes {
                copy.keep(over);
                if let Some(composer) = p.composer.as_mut() {
                    let mut pre = Vec::with_capacity(3);
                    if state != D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE {
                        pre.push(transition(texture, state, D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE));
                    }
                    if over_state != D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE {
                        pre.push(transition(over, over_state, D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE));
                    }
                    pre.push(transition(&back, D3D12_RESOURCE_STATE_PRESENT, D3D12_RESOURCE_STATE_RENDER_TARGET));
                    list.ResourceBarrier(&pre);
                    let compose_slot = slot.map_or(0, |i| i + 1);
                    if let Err(err) = composer.record(
                        self,
                        compose_slot,
                        list,
                        [(texture, base_fmt), (over, over_fmt)],
                        &back,
                        (width, height),
                        (0, 0),
                        crate::compose::Mode::Compose,
                        plan,
                    ) {
                        copy.close();
                        drop(back);
                        drop(presenter);
                        tracing::warn!(%err, "could not record display composite; presenting the base plane");
                        return self.present_planes_inner(texture, state_u32, None, frame, false);
                    }
                    static ONCE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
                    if !ONCE.swap(true, Ordering::Relaxed) {
                        tracing::info!(
                            frame,
                            width,
                            height,
                            base_format = base_fmt.0,
                            overlay_format = over_fmt.0,
                            "display output: compositing two planes (overlay active)"
                        );
                    }
                    let mut post = Vec::with_capacity(3);
                    if state != D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE {
                        post.push(transition(texture, D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE, state));
                    }
                    if over_state != D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE {
                        post.push(transition(over, D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE, over_state));
                    }
                    post.push(transition(
                        &back,
                        D3D12_RESOURCE_STATE_RENDER_TARGET,
                        D3D12_RESOURCE_STATE_COPY_DEST,
                    ));
                    list.ResourceBarrier(&post);
                    true
                } else {
                    false
                }
            } else if let Some(base_fmt) = adjust {
                if let Some(composer) = p.composer.as_mut() {
                    // Borderless: black around the picture, which is drawn at
                    // its own size in the middle.
                    let at = boxed.map_or((0, 0), |(_, at)| at);
                    let mut pre = Vec::with_capacity(2);
                    if state != D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE {
                        pre.push(transition(texture, state, D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE));
                    }
                    pre.push(transition(&back, D3D12_RESOURCE_STATE_PRESENT, D3D12_RESOURCE_STATE_RENDER_TARGET));
                    list.ResourceBarrier(&pre);
                    if let (Some(_), Some(heap)) = (boxed, p.clear_view.as_ref()) {
                        let view = heap.GetCPUDescriptorHandleForHeapStart();
                        self.device.CreateRenderTargetView(&back, None, view);
                        list.ClearRenderTargetView(view, &[0.0, 0.0, 0.0, 1.0], None);
                    }
                    let compose_slot = slot.map_or(0, |i| i + 1);
                    if let Err(err) = composer.record(
                        self,
                        compose_slot,
                        list,
                        [(texture, base_fmt), (texture, base_fmt)],
                        &back,
                        (width, height),
                        at,
                        crate::compose::Mode::Adjust,
                        plan,
                    ) {
                        copy.close();
                        drop(back);
                        drop(presenter);
                        tracing::warn!(%err, "could not record the exposure pass; this frame is not presented");
                        return None;
                    }
                    static ONCE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
                    if !ONCE.swap(true, Ordering::Relaxed) {
                        tracing::info!(
                            frame,
                            exposure_ev = crate::live::EXPOSURE.get(),
                            "display output: applying the live exposure to the picture"
                        );
                    }
                    let mut post = Vec::with_capacity(2);
                    if state != D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE {
                        post.push(transition(texture, D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE, state));
                    }
                    post.push(transition(
                        &back,
                        D3D12_RESOURCE_STATE_RENDER_TARGET,
                        D3D12_RESOURCE_STATE_COPY_DEST,
                    ));
                    list.ResourceBarrier(&post);
                    true
                } else {
                    false
                }
            } else {
                false
            };
            if !composed {
                let mut pre = Vec::with_capacity(2);
                if state != D3D12_RESOURCE_STATE_COPY_SOURCE {
                    pre.push(transition(texture, state, D3D12_RESOURCE_STATE_COPY_SOURCE));
                }
                match (boxed, p.clear_view.as_ref()) {
                    (Some((_, (x, y))), Some(heap)) => {
                        // Black, then the picture at its own size in the middle.
                        pre.push(transition(
                            &back,
                            D3D12_RESOURCE_STATE_PRESENT,
                            D3D12_RESOURCE_STATE_RENDER_TARGET,
                        ));
                        list.ResourceBarrier(&pre);
                        let view = heap.GetCPUDescriptorHandleForHeapStart();
                        self.device.CreateRenderTargetView(&back, None, view);
                        list.ClearRenderTargetView(view, &[0.0, 0.0, 0.0, 1.0], None);
                        list.ResourceBarrier(&[transition(
                            &back,
                            D3D12_RESOURCE_STATE_RENDER_TARGET,
                            D3D12_RESOURCE_STATE_COPY_DEST,
                        )]);
                        let to = D3D12_TEXTURE_COPY_LOCATION {
                            pResource: std::mem::transmute_copy(&back),
                            Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: 0 },
                        };
                        let from = D3D12_TEXTURE_COPY_LOCATION {
                            pResource: std::mem::transmute_copy(texture),
                            Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: 0 },
                        };
                        list.CopyTextureRegion(&to, x, y, 0, &from, None);
                        static ONCE: std::sync::Once = std::sync::Once::new();
                        ONCE.call_once(|| {
                            tracing::info!(
                                picture = ?(width, height),
                                window = ?(buffer_width, buffer_height),
                                at = ?(x, y),
                                "borderless: the picture at its own size in the middle of the window, black around it"
                            )
                        });
                    }
                    _ => {
                        pre.push(transition(
                            &back,
                            D3D12_RESOURCE_STATE_PRESENT,
                            D3D12_RESOURCE_STATE_COPY_DEST,
                        ));
                        list.ResourceBarrier(&pre);
                        list.CopyResource(&back, texture);
                    }
                }
            }
            #[cfg(feature = "diagnostics")]
            let capture = save
                .then(|| {
                    if composed {
                        list.ResourceBarrier(&[transition(
                            &back,
                            D3D12_RESOURCE_STATE_COPY_DEST,
                            D3D12_RESOURCE_STATE_COPY_SOURCE,
                        )]);
                        let res = crate::capture::read_back(&self.device, list, &back);
                        list.ResourceBarrier(&[transition(
                            &back,
                            D3D12_RESOURCE_STATE_COPY_SOURCE,
                            D3D12_RESOURCE_STATE_COPY_DEST,
                        )]);
                        res
                    } else {
                        crate::capture::read_back(&self.device, list, texture)
                    }
                })
                .flatten();
            #[cfg(feature = "diagnostics")]
            let probe = if slot.is_some() || composed {
                None
            } else {
                crate::capture::probe(&self.device, list, texture)
            };
            #[cfg(feature = "diagnostics")]
            let watched = if composed {
                None
            } else {
                crate::popwatch::take(&self.device, list, texture)
            };
            // The frame recording (F11): what is presented, without the overlay.
            #[cfg(feature = "diagnostics")]
            let recorded = {
                let of = windows::core::Interface::as_raw(texture) as usize;
                if composed {
                    list.ResourceBarrier(&[transition(
                        &back,
                        D3D12_RESOURCE_STATE_COPY_DEST,
                        D3D12_RESOURCE_STATE_COPY_SOURCE,
                    )]);
                    let taken = crate::flashrec::take(&self.device, list, &back, of);
                    list.ResourceBarrier(&[transition(
                        &back,
                        D3D12_RESOURCE_STATE_COPY_SOURCE,
                        D3D12_RESOURCE_STATE_COPY_DEST,
                    )]);
                    taken
                } else {
                    crate::flashrec::take(&self.device, list, texture, of)
                }
            };
            let panel_slot = slot.map_or(0, |i| i + 1);
            let buffer_size = (buffer_width, buffer_height);
            // Frame generation (NVIDIA DLSS-G or AMD FSR): this present's
            // configuration (the picture's rectangle in the buffer, borderless
            // or not, and the title's picture without its UI where it was taken),
            // and whether a frame is generated before it.
            let generated = p.framegen.as_mut().is_some_and(|fg| {
                crate::framegen::presented_picture((width, height), desc.Format);
                let at = boxed.map(|(_, at)| at);
                // Two planes composed (Series S: the title's UI is on a display
                // plane of its own): the base plane is the picture without the
                // UI, back in `state` after the composite. (Not while an HDR
                // picture is tone-mapped: the base is still PQ, the buffer SDR.)
                let base = (two_plane && composed && !plan.tonemap).then_some((texture, state));
                let hudless = fg.hudless(self, copy, (width, height), at, buffer_size, format, base);
                // The scene's viewport in the composited buffer, the one the
                // picture is drawn into it at: the generation rectangle is the
                // same one (`crate::framegen::frame_geometry`).
                let viewport = at.map(|(x, y)| D3D12_VIEWPORT {
                    TopLeftX: x as f32,
                    TopLeftY: y as f32,
                    Width: width as f32,
                    Height: height as f32,
                    MinDepth: 0.0,
                    MaxDepth: 1.0,
                });
                fg.before_present(frame, (width, height), viewport, hudless, || settle_now(WHY_SYNC))
            });
            let dlss_generated = if let Some(dlss_fg) = p.dlss_fg.as_mut() {
                crate::framegen::presented_picture((width, height), desc.Format);
                let at = boxed.map(|(_, at)| at);
                let (x, y) = at.unwrap_or((0, 0));
                let (w, h) = if boxed.is_some() { (width, height) } else { buffer_size };
                // (The base plane as the HUD-less picture, as for FidelityFX above.)
                let base = (two_plane && composed && !plan.tonemap).then_some((texture, state));
                let hudless = dlss_fg.hudless_buffer(self, copy, (width, height), at, buffer_size, format, base);
                let ui_tex = if hudless.is_none() && p.panel.showing() {
                    dlss_fg.overlay_texture(&self.device, buffer_size, format)
                } else {
                    None
                };
                if let Some(ref ui) = ui_tex {
                    copy.keep(ui);
                    let held = crate::framegen::Swap::OVERLAY_STATE;
                    p.panel.draw_onto(self, panel_slot, copy, ui, buffer_size, format, held, true);
                } else {
                    p.panel.draw(self, panel_slot, copy, &back, buffer_size, format);
                }
                dlss_fg.before_present(&copy.list, (x, y, w, h), hudless.as_ref(), ui_tex.as_ref())
            } else {
                match p.framegen.as_mut() {
                    // Generating: the overlay in a texture of its own that FFX
                    // lays over each presented frame, not interpolated.
                    Some(fg) if generated => {
                        let panel = &mut p.panel;
                        let showing = panel.showing();
                        fg.overlay(&self.device, buffer_size, format, showing, |ui| {
                            copy.keep(ui);
                            let held = crate::framegen::Swap::OVERLAY_STATE;
                            panel.draw_onto(self, panel_slot, copy, ui, buffer_size, format, held, true)
                        });
                    }
                    fg => {
                        if let Some(fg) = fg {
                            fg.no_overlay();
                        }
                        p.panel.draw(self, panel_slot, copy, &back, buffer_size, format);
                    }
                }
                false
            };
            #[cfg(not(feature = "diagnostics"))]
            let _ = frame;
            if composed {
                list.ResourceBarrier(&[transition(
                    &back,
                    D3D12_RESOURCE_STATE_COPY_DEST,
                    D3D12_RESOURCE_STATE_PRESENT,
                )]);
            } else {
                let mut post = Vec::with_capacity(2);
                if state != D3D12_RESOURCE_STATE_COPY_SOURCE {
                    post.push(transition(texture, D3D12_RESOURCE_STATE_COPY_SOURCE, state));
                }
                post.push(transition(
                    &back,
                    D3D12_RESOURCE_STATE_COPY_DEST,
                    D3D12_RESOURCE_STATE_PRESENT,
                ));
                list.ResourceBarrier(&post);
            }
            copy.close();
            // Decouple `IDXGISwapChain3::Present` onto `victory-send` when
            // presenting ahead (`slot.is_some()`, no synchronous capture/probe,
            // and neither AMD FidelityFX Frame Generation proxy nor NVIDIA
            // Streamline DLSS-G swap chain, both of which expect same-thread
            // `Present` around their pre/post-present hooks). `victory-send`
            // executes `Present` inline strictly after `copy` + `Signal` and
            // strictly before popping any next-frame submissions, avoiding
            // `send_stage::drain()` and blocking `Present` on `victory-submit`
            // without allowing next-frame lists to cut ahead of `Present` on
            // `host.queue`.
            let deferred_ticket = if can_defer_present(slot.is_some(), p.framegen.is_some(), p.dlss_fg.is_some()) {
                present_stage::reserve(present_stage::Pending {
                    swap_chain: p.swap_chain.clone(),
                    allow_tearing: p.allow_tearing,
                    generated,
                    dlss_generated,
                })
            } else {
                None
            };
            let async_present = deferred_ticket.is_some();
            let flown = match (slot, deferred_ticket) {
                (Some(i), Some(ticket)) => {
                    let flown = self.execute_own_present(copy, ticket);
                    p.ahead[i].1 = flown;
                    flown
                }
                (Some(i), None) => {
                    let flown = self.execute_own(copy);
                    p.ahead[i].1 = flown;
                    flown
                }
                (None, _) => {
                    self.execute(&[copy]);
                    0
                }
            };
            #[cfg(feature = "diagnostics")]
            if let Some(taken) = watched {
                crate::popwatch::sent(taken, flown, frame);
            }
            #[cfg(feature = "diagnostics")]
            if let Some(taken) = recorded {
                crate::flashrec::sent(taken, flown, frame);
            }
            #[cfg(not(feature = "diagnostics"))]
            let _ = flown;
            #[cfg(feature = "diagnostics")]
            crate::capture::complete(frame, capture);
            #[cfg(feature = "diagnostics")]
            crate::replay::record::present(texture, state);
            if async_present {
                return Some(false);
            }
            // AMD Anti-Lag 2 with FSR frame generation: the frame's rendering
            // is sent; mark its end and give FFX's swap chain the SDK context,
            // so it tells the driver which frames it presents are generated.
            if p.framegen.is_some() {
                crate::antilag::before_fg_present(&p.swap_chain);
            }
            let mut showing = crate::timeline::span("the host's Present");
            let (status, finished_at, _) = present_stage::present_now(&p.swap_chain, p.allow_tearing);
            showing.next("the frame meter");
            let presented = finish_present(p, status, finished_at, generated, dlss_generated);
            showing.end();
            if !presented { return None; }
            #[cfg(feature = "diagnostics")]
            return Some(probe.is_some_and(|b| crate::capture::black(&b)));
            #[cfg(not(feature = "diagnostics"))]
            Some(false)
        }
    }

    /// Lets the swap chain, frame generation, and what presents with them go
    /// before Streamline is shut down at process exit
    /// ([`crate::host::release_presenter_for_shutdown`]): DLSS-G is turned off
    /// while its proxied swap chain is still alive, the GPU work submitted is
    /// waited for when `settle` (not when the device was removed), FFX frame
    /// generation is retired while the swap chain still lives, and the presenter
    /// is dropped before `slShutdown` (Streamline's guide asks for the app's
    /// swap chains to be released first). `false` when the presenter's lock
    /// could not be had at once (another thread is presenting; the exit hook
    /// runs before the loader ends the title's threads): nothing is dropped
    /// then.
    pub(super) fn drop_presenter_for_shutdown(&self, settle: bool) -> bool {
        let Ok(mut presenter) = self.presenter.try_lock() else {
            return false;
        };
        let Some(p) = presenter.as_mut() else {
            return true;
        };
        finish_previous(p);
        if let Some(fg) = p.dlss_fg.as_mut() {
            fg.resizing();
        }
        if settle && !crate::host::settle_quietly(WHY_SYNC) {
            tracing::warn!(
                "process exit: GPU work could not be waited for (a thread ended in a submission); letting the presenter go anyway"
            );
        }
        // FSR frame generation retires while the swap chain and its textures
        // are still alive, as at a resize.
        if let Some(fg) = p.framegen.as_mut() {
            fg.resizing();
        }
        *presenter = None;
        true
    }

    pub(super) fn presenter(
        &self,
        width: u32,
        height: u32,
        format: DXGI_FORMAT,
    ) -> windows::core::Result<Presenter> {
        let hwnd = match title_window() {
            Some(hwnd) => hwnd,
            None => window(width, height)?,
        };
        apply_window_icon(hwnd);
        ensure_window_title(hwnd);
        self.log_video_memory("right before the swap chain is made");
        // SAFETY: plain object creation for our window.
        unsafe {
            let factory: IDXGIFactory2 = CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0))?;
            let allow_tearing = factory
                .cast::<IDXGIFactory5>()
                .ok()
                .is_some_and(|f5| {
                    let mut supported: windows::core::BOOL = false.into();
                    f5.CheckFeatureSupport(
                        DXGI_FEATURE_PRESENT_ALLOW_TEARING,
                        (&raw mut supported).cast(),
                        size_of::<windows::core::BOOL>() as u32,
                    )
                    .is_ok()
                        && supported.as_bool()
                });
            let desc = DXGI_SWAP_CHAIN_DESC1 {
                Width: width,
                Height: height,
                Format: format,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                BufferCount: BUFFERS,
                SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
                Flags: if allow_tearing {
                    DXGI_SWAP_CHAIN_FLAG_ALLOW_TEARING.0 as u32
                } else {
                    0
                },
                ..Default::default()
            };
            // Frame generation swap chain: NVIDIA Streamline DLSS-G when active
            // on an NVIDIA GPU, else AMD FFX when loaded, else plain DXGI.
            // (What the swap chain takes of the card is counted in the
            // ledger's line: `crate::ledger::measured`.)
            let made = crate::ledger::measured("the swap chain (and frame generation's)", || {
                if let Some((dlss_fg, swap_chain)) = crate::dlss::DlssSwap::create(&factory, hwnd, &desc, &self.queue) {
                    return Ok::<_, windows::core::Error>((None, Some(dlss_fg), swap_chain));
                }
                Ok::<_, windows::core::Error>(match crate::framegen::Swap::create(&factory, hwnd, &desc, &self.queue) {
                    Some((fg, swap_chain)) => (Some(fg), None, swap_chain),
                    None => {
                        let sc = factory
                            .CreateSwapChainForHwnd(&self.queue, hwnd, &desc, None, None)?
                            .cast::<IDXGISwapChain3>()?;
                        // When DLSS SR is active without DLSS-G, upgrade the swap chain so
                        // Streamline's `presentCommon()` runs every frame.
                        let sc = crate::dlss::upgrade_swap_chain(sc);
                        (None, None, sc)
                    }
                })
            });
            let (framegen, dlss_fg, swap_chain) = made?;
            // (HDR10, `VICTORY_HDR10`: the swap chain's color space is set
            // at each present by `Presenter::hdr`; SDR is left exactly as
            // Windows made it.)
            let _ = factory.MakeWindowAssociation(hwnd, DXGI_MWA_NO_ALT_ENTER);
            let copy = self.new_list()?;
            copy.close();
            tracing::info!(width, height, format = format.0, buffers = BUFFERS, allow_tearing, "presenting to a window");
            self.log_video_memory("right after the swap chain is made");
            Ok(Presenter {
                swap_chain,
                allow_tearing,
                width,
                height,
                format,
                copy,
                ahead: Vec::new(),
                hwnd,
                meter: Meter::new(),
                composer: None,
                panel: panel::Panel::new(),
                clear_view: None,
                framegen,
                dlss_fg,
                hdr: crate::hdr::Output::new(),
            })
        }
    }
}

/// A visible top-level window of this process: the one the title made, if
/// it made one.
pub(super) fn title_window() -> Option<HWND> {
    extern "system" fn visit(hwnd: HWND, found: LPARAM) -> windows::core::BOOL {
        let mut process = 0;
        // SAFETY: a window handle from the enumeration; `found` is ours.
        unsafe {
            GetWindowThreadProcessId(hwnd, Some(&mut process));
            if process == windows::Win32::System::Threading::GetCurrentProcessId()
                && IsWindowVisible(hwnd).as_bool()
            {
                *(found.0 as *mut Option<HWND>) = Some(hwnd);
                return false.into();
            }
        }
        true.into()
    }
    let mut found: Option<HWND> = None;
    // SAFETY: the callback only writes `found`, which outlives the call.
    let _ = unsafe { EnumWindows(Some(visit), LPARAM(&raw mut found as isize)) };
    found
}

/// `state` without the bits the host texture's flags forbid: the console
/// lets the title name states its own resources allow (unordered access on
/// a depth target, whose host copy cannot have both).
pub(crate) fn legal_state(texture: &ID3D12Resource, state: u32) -> u32 {
    // SAFETY: a plain query.
    legal_for(unsafe { texture.GetDesc() }.Flags.0 as u32, state)
}

/// [`legal_state`] for a texture with resource flags `flags`.
pub(crate) fn legal_for(flags: u32, state: u32) -> u32 {
    // (flag, set or clear forbids, state bits): render target, unordered
    // access, depth, denied shader resource.
    const FORBIDDEN: [(u32, bool, u32); 4] = [
        (0x1, false, 0x4),
        (0x4, false, 0x8),
        (0x2, false, 0x10 | 0x20),
        (0x8, true, 0x40 | 0x80),
    ];
    FORBIDDEN
        .iter()
        .filter(|&&(flag, deny, _)| (flags & flag != 0) == deny)
        .fold(state, |s, &(_, _, bits)| s & !bits)
}

#[cfg(test)]
mod present_status_tests {
    use super::{HWND, Meter};
    use windows::Win32::Foundation::{DXGI_STATUS_OCCLUDED, E_FAIL, S_OK};

    #[test]
    fn the_meter_counts_successful_presents_across_a_failure() {
        let mut meter = Meter::new();
        let hwnd = HWND::default();
        assert!(meter.record_present(hwnd, S_OK));
        assert!(!meter.record_present(hwnd, DXGI_STATUS_OCCLUDED));
        assert!(!meter.record_present(hwnd, E_FAIL));
        assert!(!meter.record_present(hwnd, E_FAIL));
        assert!(meter.record_present(hwnd, S_OK));
        assert_eq!(meter.frames, 2);
        assert_eq!(meter.last_present, S_OK);
    }

    #[test]
    fn line_due_at_matches_frame_at_rollover_for_deferred_timestamps() {
        use std::time::{Duration, Instant};
        let mut meter = Meter::new();
        let hwnd = HWND::default();
        // Simulate `Present` completing 5 ms before the 1 s boundary while
        // `finish_previous` runs 10 ms after the 1 s boundary.
        let t0 = Instant::now() - Duration::from_millis(1010);
        meter.since = t0;
        meter.last_frame = t0;
        let finished_before = t0 + Duration::from_millis(995);
        assert!(
            !meter.line_due_at(finished_before),
            "line_due_at must use finished_at, not wall clock now"
        );
        assert!(meter.record_present_at(hwnd, S_OK, finished_before));
        assert_eq!(meter.frames, 1, "frame before 1 s boundary must not roll over");

        let finished_after = t0 + Duration::from_millis(1010);
        assert!(meter.line_due_at(finished_after));
        assert!(meter.record_present_at(hwnd, S_OK, finished_after));
        assert_eq!(meter.frames, 0, "frame at/after 1 s boundary must roll over");
        assert_eq!(meter.since, finished_after);
    }

    #[test]
    fn deferred_present_skips_framegen_proxy_swap_chains() {
        use super::can_defer_present;
        assert!(can_defer_present(true, false, false));
        assert!(!can_defer_present(false, false, false));
        assert!(!can_defer_present(true, true, false));
        assert!(!can_defer_present(true, false, true));
        assert!(!can_defer_present(true, true, true));
    }
}

#[cfg(test)]
mod spike_attribution_tests {
    use super::{FrameSpike, SPIKE_MS, SpikeLog, SpikeOwner, TIMELINE_MAX};

    fn spike(frame_ms: f64, prep_ms: f64, gpu_wait_ms: f64, present_ms: f64) -> FrameSpike {
        FrameSpike::new(7, 100, frame_ms, prep_ms, gpu_wait_ms, present_ms)
    }

    #[test]
    fn the_largest_interval_owns_the_spike() {
        assert_eq!(spike(40.0, 30.0, 5.0, 2.0).owner(), SpikeOwner::Preparation);
        assert_eq!(spike(40.0, 5.0, 30.0, 2.0).owner(), SpikeOwner::GpuWait);
        assert_eq!(spike(40.0, 5.0, 2.0, 30.0).owner(), SpikeOwner::Present);
        assert_eq!(spike(70.0, 5.0, 2.0, 3.0).owner(), SpikeOwner::Unaccounted);
    }

    #[test]
    fn unaccounted_owns_a_low_draw_spike_with_no_gpu_wait() {
        // The proposal.md sample: token 24933, 66.2 ms frame, 10.8 ms of
        // preparation, no GPU wait. The counters leave the rest unaccounted, so
        // the timeline points past them rather than at preparation.
        let spike = FrameSpike::new(24933, 1_131, 66.2, 10.8, 0.0, 0.9);
        assert_eq!(spike.owner(), SpikeOwner::Unaccounted);
        assert!((spike.unaccounted_ms - 54.5).abs() < 1e-9);
    }

    #[test]
    fn overlapping_intervals_leave_no_unaccounted_time() {
        // The counters overlap (a present can wait on the GPU), so together
        // they can exceed the frame; the remainder is clamped, not negative.
        let spike = spike(10.0, 8.0, 4.0, 1.0);
        assert_eq!(spike.unaccounted_ms, 0.0);
        assert_eq!(spike.owner(), SpikeOwner::Preparation);
    }

    #[test]
    fn ties_go_to_the_earlier_interval() {
        // preparation 15 ms and unaccounted 15 ms: preparation wins the tie.
        let spike = spike(30.0, 15.0, 0.0, 0.0);
        assert_eq!(spike.owner(), SpikeOwner::Preparation);
    }

    #[test]
    fn the_timeline_is_oldest_first_and_counts_every_owner() {
        let mut log = SpikeLog::default();
        let spikes = TIMELINE_MAX as u64 + 1;
        for token in 0..spikes {
            log.record(FrameSpike::new(token, 0, 60.0, 60.0, 0.0, 0.0));
        }
        let line = log.line().expect("spikes make a timeline line");
        assert!(line.contains(&format!("{} frames over {:.0} ms", spikes, SPIKE_MS)), "{line}");
        assert!(line.contains("preparation="), "{line}");
        assert!(line.contains(&format!("(oldest {} not listed)", spikes - TIMELINE_MAX as u64)), "{line}");
        let entries: Vec<&str> = line.split("token=").skip(1).collect();
        assert_eq!(entries.len(), TIMELINE_MAX);
        assert!(entries[0].starts_with('1'), "oldest kept is token 1: {}", entries[0]);
        assert!(entries[TIMELINE_MAX - 1].starts_with(&TIMELINE_MAX.to_string()), "{line}");
    }

    #[test]
    fn no_spikes_means_no_timeline_line() {
        assert!(SpikeLog::default().line().is_none());
    }
}
