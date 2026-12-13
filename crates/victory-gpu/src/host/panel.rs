//! The presenter's overlay ([`crate::overlay`]): the run's numbers taken a
//! few times a second from the counters of the frame-rate line, memory,
//! textures, translators and pipelines ([`Panel::frame`], after a present),
//! and the HUD and menu built with egui and drawn onto the swap chain's
//! buffer before the next present ([`Panel::draw`]). With neither shown a
//! frame looks at two flags and records nothing. With only the HUD shown,
//! egui runs when the numbers change (four times a second); its meshes are
//! drawn again on the frames between.

use std::collections::VecDeque;
use std::sync::OnceLock;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use egui::epaint::ClippedPrimitive;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;

use super::{Host, HostList, transition};
use crate::overlay::paint::Painter;
use crate::overlay::ui::{self, Action, MenuState, Stats, Translators};
use crate::overlay::{self as overlay, input};

/// How often the numbers are taken.
const EVERY: Duration = Duration::from_millis(250);

/// The version and build the F3 HUD names (`build.rs`): the product's version
/// (`apps/victory`) and the commits since its last tag with the commit
/// (`68-g985d218a`, empty at the tag).
pub(crate) const VERSION: &str = env!("VICTORY_VERSION");
pub(crate) const BUILD: &str = env!("VICTORY_BUILD");

/// The F3 HUD's identity labels: the build and the console the title runs as,
/// then the card and the CPU. A part that is unknown is left out, and a line
/// with nothing left is empty. Short enough for the HUD's width (the build
/// line is `v0.6.0 (68-g985d218a) · Series X`). Pure: the strings, not the
/// HUD.
pub(crate) fn identity_lines(version: &str, build: &str, console: &str, card: &str, cpu: &str) -> [String; 3] {
    let mut title = if version.trim().is_empty() { "ReVIctory".to_owned() } else { format!("v{}", version.trim()) };
    if !build.trim().is_empty() {
        title.push_str(&format!(" ({})", build.trim()));
    }
    if !console.trim().is_empty() {
        title.push_str(&format!(" · {}", console.trim()));
    }
    let hardware = |label: &str, name: &str| {
        let name = name.trim();
        if name.is_empty() { String::new() } else { format!("{label}  {name}") }
    };
    [title, hardware("GPU", card), hardware("CPU", cpu)]
}

/// Asks the title to shut down as its own window's close menu does: a
/// `WM_SYSCOMMAND` with `SC_CLOSE` on our window, which `lifecycle` turns
/// into the title's own shutdown — its saves and the pipeline cache — and
/// ends the process with the run's exit code (the launcher starts the game
/// again when that is [`victory_core::restart::AGAIN`]).
fn close_title_window() {
    use windows_sys::Win32::UI::WindowsAndMessaging::{PostMessageW, SC_CLOSE, WM_SYSCOMMAND};
    let window = crate::overlay::input::window();
    if window.is_null() {
        return;
    }
    // SAFETY: a message posted to our own window; no memory is passed.
    unsafe { PostMessageW(window, WM_SYSCOMMAND, SC_CLOSE as usize, 0) };
}

/// Private committed bytes of the current process.
/// This process's `(working_set_bytes, private_commit_bytes)`.
fn process_memory() -> (u64, u64) {
    use windows_sys::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    let mut c = PROCESS_MEMORY_COUNTERS { cb: size_of::<PROCESS_MEMORY_COUNTERS>() as u32, ..Default::default() };
    // SAFETY: our own process and a sized structure.
    unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut c, c.cb) };
    (c.WorkingSetSize as u64, c.PagefileUsage as u64)
}

/// CPU brand name from CPUID (`0x80000002..=0x80000004`), trimmed.
fn cpu_name() -> &'static str {
    static NAME: OnceLock<String> = OnceLock::new();
    NAME.get_or_init(|| {
        #[cfg(target_arch = "x86_64")]
        {
            let mut raw = [0u8; 48];
            for (i, leaf) in (0x8000_0002u32..=0x8000_0004).enumerate() {
                let r = std::arch::x86_64::__cpuid(leaf);
                raw[i * 16..i * 16 + 4].copy_from_slice(&r.eax.to_le_bytes());
                raw[i * 16 + 4..i * 16 + 8].copy_from_slice(&r.ebx.to_le_bytes());
                raw[i * 16 + 8..i * 16 + 12].copy_from_slice(&r.ecx.to_le_bytes());
                raw[i * 16 + 12..i * 16 + 16].copy_from_slice(&r.edx.to_le_bytes());
            }
            let s = String::from_utf8_lossy(&raw);
            let clean = s
                .trim_matches(|c: char| c == '\0' || c.is_whitespace())
                .replace("8-Core Processor", "")
                .replace("16-Core Processor", "")
                .replace("12-Core Processor", "")
                .replace("6-Core Processor", "")
                .replace("Processor", "");
            clean.split_whitespace().collect::<Vec<_>>().join(" ")
        }
        #[cfg(not(target_arch = "x86_64"))]
        {
            "CPU".to_owned()
        }
    })
}

/// Name and dedicated capacity of the adapter.
fn gpu_info(host: &Host) -> (String, Option<u64>) {
    static INFO: OnceLock<(String, Option<u64>)> = OnceLock::new();
    INFO.get_or_init(|| {
        let Some(adapter) = host.adapter.as_ref() else {
            return ("GPU".to_owned(), None);
        };
        // SAFETY: plain DXGI descriptor query.
        let Ok(desc) = (unsafe { adapter.GetDesc1() }) else {
            return ("GPU".to_owned(), None);
        };
        let end = desc.Description.iter().position(|&c| c == 0).unwrap_or(desc.Description.len());
        let name = String::from_utf16_lossy(&desc.Description[..end]).trim().to_owned();
        (if name.is_empty() { "GPU".to_owned() } else { name }, Some(desc.DedicatedVideoMemory as u64))
    })
    .clone()
}

/// System RAM: `(total_phys, avail_phys, used_commit, total_commit)` in bytes.
fn system_memory() -> (u64, u64, u64, u64) {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    // SAFETY: plain sized query.
    let mut m: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
    m.dwLength = size_of::<MEMORYSTATUSEX>() as u32;
    // SAFETY: as above.
    if unsafe { GlobalMemoryStatusEx(&mut m) } == 0 {
        return (0, 0, 0, 0);
    }
    (
        m.ullTotalPhys,
        m.ullAvailPhys,
        m.ullTotalPageFile.saturating_sub(m.ullAvailPageFile),
        m.ullTotalPageFile,
    )
}

/// Per-logical-CPU utilization tracker via `NtQuerySystemInformation(8)`.
#[derive(Default)]
struct CpuMeter {
    prev: Vec<(i64, i64)>,
    /// The game process's busy time (kernel + user, 100 ns).
    prev_proc: Option<i64>,
    total_pct: f32,
    /// The game process's share of the processor (percent).
    proc_pct: f32,
    cores_pct: Vec<f32>,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct SysProcPerfInfo {
    idle: i64,
    kernel: i64,
    user: i64,
    dpc: i64,
    interrupt: i64,
    interrupt_count: u32,
    _pad: u32,
}

impl CpuMeter {
    fn sample(&mut self) {
        use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleA, GetProcAddress};
        type NtQuery = unsafe extern "system" fn(u32, *mut u8, u32, *mut u32) -> i32;
        static FN: OnceLock<Option<NtQuery>> = OnceLock::new();
        // SAFETY: a function of ntdll by its name, of that signature.
        let query = *FN.get_or_init(|| unsafe {
            let ntdll = GetModuleHandleA(c"ntdll.dll".as_ptr().cast());
            if ntdll.is_null() {
                return None;
            }
            let p = GetProcAddress(ntdll, c"NtQuerySystemInformation".as_ptr().cast())?;
            Some(std::mem::transmute::<unsafe extern "system" fn() -> isize, NtQuery>(p))
        });
        let Some(query) = query else { return };
        let n = std::thread::available_parallelism().map_or(8, |n| n.get()).min(64);
        let mut buf = vec![SysProcPerfInfo::default(); n];
        let mut ret = 0u32;
        // SystemProcessorPerformanceInformation = 8.
        // SAFETY: a buffer of the size given.
        let status =
            unsafe { query(8, buf.as_mut_ptr().cast(), (buf.len() * size_of::<SysProcPerfInfo>()) as u32, &mut ret) };
        if status < 0 {
            return;
        }
        let count = (ret as usize / size_of::<SysProcPerfInfo>()).min(buf.len());
        if count == 0 {
            return;
        }
        let now: Vec<(i64, i64)> = buf[..count].iter().map(|p| (p.idle, p.kernel + p.user)).collect();
        let mut total_span = 0i64;
        if self.prev.len() == count {
            self.cores_pct.clear();
            let mut sum = 0.0f32;
            for (&before, &after) in self.prev.iter().zip(&now) {
                let busy = busy_pct(before, after);
                self.cores_pct.push(busy);
                sum += busy;
                total_span = total_span.saturating_add((after.1 - before.1).max(0));
            }
            self.total_pct = sum / count as f32;
        }
        self.prev = now;
        // The game's own share of total processor capacity across all logical
        // CPUs (`GetProcessTimes` kernel + user 100 ns ticks over `total_span`).
        use windows_sys::Win32::Foundation::FILETIME;
        use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};
        // SAFETY: four plain FILETIMEs, filled by the call.
        let mut times: [FILETIME; 4] = unsafe { std::mem::zeroed() };
        // SAFETY: our own process and sized outputs.
        let got = unsafe { GetProcessTimes(GetCurrentProcess(), &mut times[0], &mut times[1], &mut times[2], &mut times[3]) };
        if got != 0 {
            let ticks = |t: FILETIME| (i64::from(t.dwHighDateTime) << 32) | i64::from(t.dwLowDateTime);
            let busy = ticks(times[2]) + ticks(times[3]);
            if let Some(before_busy) = self.prev_proc
                && total_span > 0
            {
                let delta = (busy - before_busy).clamp(0, total_span);
                self.proc_pct = (delta as f32 * 100.0 / total_span as f32).clamp(0.0, 100.0);
            }
            self.prev_proc = Some(busy);
        }
    }
}

/// The counters read for it. They grow, or go back to 0 with the
/// frame-rate line (right behind a look of ours).
#[derive(Clone, Copy, Default)]
struct Counters([u64; COUNTERS]);

const COUNTERS: usize = 7;

impl Counters {
    fn now() -> Counters {
        use super::{CARD_CLOCK_US, PREPARING};
        let get = |a: &std::sync::atomic::AtomicU64| a.load(Ordering::Relaxed);
        #[cfg(feature = "diagnostics")]
        let record_ns = crate::copystat::peek(crate::copystat::C::RecordNs);
        #[cfg(not(feature = "diagnostics"))]
        let record_ns = 0;
        Counters([
            super::worked(),
            get(&CARD_CLOCK_US[0]),
            get(&PREPARING[0]),
            get(&PREPARING[2]),
            crate::draw::dropped_now(),
            crate::draw::drawn(),
            record_ns,
        ])
    }

    /// What came since `before`, per frame.
    fn since(self, before: Counters, frames: f64) -> [f64; COUNTERS] {
        let mut out = [0.0; COUNTERS];
        for (i, out) in out.iter_mut().enumerate() {
            let (was, is) = (before.0[i], self.0[i]);
            *out = if is >= was { is - was } else { is } as f64 / frames;
        }
        out
    }

    /// Monotonic saturating delta from `before` (avoids wrap spikes from concurrent adjustments).
    fn delta_saturating(self, before: Counters) -> [u64; COUNTERS] {
        let mut out = [0; COUNTERS];
        for (i, out) in out.iter_mut().enumerate() {
            *out = self.0[i].saturating_sub(before.0[i]);
        }
        out
    }
}

/// The share of frame times at or under which `q` of them are (0..1).
fn quantile(history: &VecDeque<(f32, f32)>, since: f32, q: f64) -> Option<f64> {
    let mut times: Vec<f32> = history.iter().filter(|(t, _)| *t >= since).map(|h| h.1).collect();
    if times.is_empty() {
        return None;
    }
    times.sort_by(f32::total_cmp);
    let at = ((times.len() as f64 * q) as usize).min(times.len() - 1);
    Some(f64::from(times[at]))
}

/// Tracks a background pipeline compilation burst for the top-center progress
/// banner so it starts cleanly at `0 / N`, glides smoothly to `100%`, and fades
/// out once compilation finishes. Fast pre-warmed cache loads (where pipelines
/// stream out of the library / driver cache in milliseconds with zero fresh
/// compiles) stay hidden so the banner only appears when shaders are actually
/// compiling.
struct CompileBannerState {
    active: bool,
    in_burst: bool,
    batch_start_done: u64,
    batch_start_fresh: u64,
    last_done: u64,
    last_done_at: Instant,
    last_total: u64,
    display_frac: f32,
    finished_at: Option<Instant>,
    last_sample: Instant,
    snapshot: Option<ui::PipelineBanner>,
}

impl CompileBannerState {
    /// How long `waiting > 0` must stall without completing a cached load
    /// before we treat the in-flight pipeline as a real driver compile and
    /// surface the banner.
    const STALL_TRIGGER: Duration = Duration::from_millis(200);

    fn new(now: Instant) -> Self {
        Self {
            active: false,
            in_burst: false,
            batch_start_done: 0,
            batch_start_fresh: 0,
            last_done: 0,
            last_done_at: now,
            last_total: 0,
            display_frac: 0.0,
            finished_at: None,
            last_sample: now,
            snapshot: None,
        }
    }

    fn update(&mut self, now: Instant, began: Instant, enabled: bool) -> Option<ui::PipelineBanner> {
        let (waiting, _total_queued, total_done) = crate::pipeline::compile_progress();
        let fresh = crate::pipeline::fresh_compile_count();
        self.update_with(now, began, enabled, waiting, total_done, fresh)
    }

    fn update_with(
        &mut self,
        now: Instant,
        began: Instant,
        enabled: bool,
        waiting: u64,
        total_done: u64,
        fresh: u64,
    ) -> Option<ui::PipelineBanner> {
        let dt = now.saturating_duration_since(self.last_sample).as_secs_f32().clamp(0.0, 0.25);
        self.last_sample = now;
        if !enabled {
            self.active = false;
            self.in_burst = false;
            self.finished_at = None;
            self.snapshot = None;
            return None;
        }
        if waiting > 0 {
            if !self.in_burst {
                self.in_burst = true;
                self.batch_start_fresh = fresh;
                self.last_done = total_done;
                self.last_done_at = now;
            } else if total_done != self.last_done {
                self.last_done = total_done;
                self.last_done_at = now;
            }
            if !self.active {
                let fresh_in_burst = fresh.saturating_sub(self.batch_start_fresh);
                let stalled = now.saturating_duration_since(self.last_done_at) >= Self::STALL_TRIGGER;
                if fresh_in_burst == 0 && !stalled {
                    self.snapshot = None;
                    return None;
                }
                self.active = true;
                // Exclude earlier fast cached loads from the displayed batch
                // count so a single un-warmed shader after 2,500 cached loads
                // shows `0 / 1` instead of `2500 / 2501`.
                self.batch_start_done = total_done.saturating_sub(fresh_in_burst);
                self.display_frac = 0.0;
            }
            self.finished_at = None;
            let done = total_done.saturating_sub(self.batch_start_done);
            let total = (done + waiting).max(1);
            self.last_total = total;
            let target = (done as f32 / total as f32).clamp(0.0, 1.0);
            let blend = 1.0 - (-dt * 12.0).exp();
            self.display_frac += (target - self.display_frac) * blend;
            let banner = ui::PipelineBanner {
                done,
                total,
                remaining: waiting,
                frac: self.display_frac.clamp(0.0, 1.0),
                alpha: 1.0,
                anim_t: now.saturating_duration_since(began).as_secs_f32(),
            };
            self.snapshot = Some(banner);
            return self.snapshot;
        }
        self.in_burst = false;
        if !self.active {
            self.snapshot = None;
            return None;
        }
        let finished_at = *self.finished_at.get_or_insert(now);
        let since_done = now.saturating_duration_since(finished_at).as_secs_f32();
        // Hold at 100% ("PIPELINES READY") for 0.45s, then fade out over 0.45s.
        const HOLD_SECS: f32 = 0.45;
        const FADE_SECS: f32 = 0.45;
        if since_done >= HOLD_SECS + FADE_SECS {
            self.active = false;
            self.finished_at = None;
            self.display_frac = 0.0;
            self.snapshot = None;
            return None;
        }
        let alpha = if since_done <= HOLD_SECS {
            1.0
        } else {
            (1.0 - (since_done - HOLD_SECS) / FADE_SECS).clamp(0.0, 1.0)
        };
        let total = total_done.saturating_sub(self.batch_start_done).max(self.last_total).max(1);
        self.display_frac = 1.0;
        let banner = ui::PipelineBanner {
            done: total,
            total,
            remaining: 0,
            frac: 1.0,
            alpha,
            anim_t: now.saturating_duration_since(began).as_secs_f32(),
        };
        self.snapshot = Some(banner);
        self.snapshot
    }
}

static LOG_HITCHES: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub(crate) fn log_hitches_on() -> bool {
    LOG_HITCHES.load(std::sync::atomic::Ordering::Relaxed)
}

#[derive(Clone, Copy)]
pub(super) struct PresentSnapshot {
    finished_at: Instant,
    frame: u64,
    present_us: u64,
    counters: Counters,
    extra: [u64; 33],
    pso_waiting: u64,
}

impl PresentSnapshot {
    fn capture(finished_at: Instant, frame: u64, elapsed_us: u64) -> Self {
        let counters = Counters::now();
        let (mapped_us, resident_us, behind_us) = super::hitch_counters_us();
        let (thin_late_n, thin_late_us) = crate::list::thin::peek().map_or((0, 0), |(_, l)| (l[0], l[1]));
        let evicted = crate::vram::evicted_now();
        let (pso_waiting, pso_queued, pso_done) = crate::pipeline::compile_progress();
        let phases = super::prep_phase_us();
        let [vp_ns, _, vp_alias_n, vp_here_n, vp_fail_n] = crate::watch::vp_stats_peek();
        let present_us_total = super::present::present_us_total();
        let [waitable_ns, send_prep_ns, send_exec_ns, present_wait_ns] = super::send_stage::hitch_counters_ns();
        let [stood_empty_us, stood_lists_us, stood_fence_us, stood_value_us, stood_other_us] =
            crate::queue::behind_stood_totals_us();
        let soft_guard_us = super::refresh::soft_guard_us_total();
        let reserve_wait_ns = super::present_stage::reserve_wait_ns_total();
        let [soft_fault_n, soft_fault_ns, guard_fault_n, guard_fault_ns] = crate::watch::fault_stats_peek();
        let extra = [
            mapped_us, resident_us, behind_us, thin_late_us, evicted, pso_done,
            phases[0], phases[1], phases[2], phases[3], phases[4],
            vp_ns, vp_alias_n, vp_here_n, present_us_total,
            waitable_ns, send_prep_ns, send_exec_ns,
            stood_empty_us, stood_lists_us, pso_queued,
            thin_late_n, soft_guard_us, present_wait_ns, vp_fail_n,
            reserve_wait_ns,
            soft_fault_n, soft_fault_ns, guard_fault_n, guard_fault_ns,
            stood_fence_us, stood_value_us, stood_other_us,
        ];
        Self {
            finished_at,
            frame,
            present_us: elapsed_us,
            counters,
            extra,
            pso_waiting,
        }
    }
}

pub(super) fn capture_present_snapshot(finished_at: Instant, frame: u64, elapsed_us: u64) -> Option<PresentSnapshot> {
    log_hitches_on().then(|| PresentSnapshot::capture(finished_at, frame, elapsed_us))
}

/// The panel of a presenter.
pub(super) struct Panel {
    log_hitches: bool,
    hitch_threshold: Duration,
    previous_present: Option<PresentSnapshot>,
    began: Instant,
    since: Instant,
    frames: u32,
    last: Instant,
    worst: f64,
    before: Counters,
    history: VecDeque<(f32, f32)>,
    cpu: CpuMeter,
    last_size: (u32, u32),
    stats: Stats,
    /// The numbers changed since egui last ran.
    fresh: bool,
    /// Frames since the frame-rate line (its counters went back to 0 then).
    line_frames: u32,
    ctx: Option<egui::Context>,
    painter: Option<Painter>,
    failed: bool,
    /// The last frame's meshes, at that scale and for that size.
    primitives: Vec<ClippedPrimitive>,
    drawn_for: (f32, (u32, u32), bool, bool, bool, bool, bool, bool, bool, Option<u32>),
    boot_logo_since: Option<Instant>,
    speedo_seq: u64,
    speedo_metric: bool,
    modmenu_seq: u64,
    menu: MenuState,
    actions: Vec<Action>,
    /// Frame generation's rates, from the presenter (`crate::framegen`).
    generation: Option<ui::Generation>,
    /// The frame recording's mark drawn (`crate::flashrec`).
    mark: Option<String>,
    /// Live top-center pipeline compilation progress banner state.
    compile_banner: CompileBannerState,
    /// The runtime's file reads at the last sample.
    file_reads: Option<crate::overlay::feed::FileReads>,
    /// Cached immutable draw snapshot for deferred-present HUD rendering.
    cached_overlay: Option<((DXGI_FORMAT, (u32, u32), f32), std::sync::Arc<crate::overlay::paint::DeferredOverlay>)>,
    /// egui texture updates deferred from `try_deferred_overlay` when a 250 ms
    /// refresh unexpectedly allocates/frees a font atlas texture.
    pending_textures: Option<egui::TexturesDelta>,
}

/// What the frame recording's mark says now (diagnostics builds).
fn rec_mark() -> Option<String> {
    #[cfg(feature = "diagnostics")]
    return crate::flashrec::mark();
    #[cfg(not(feature = "diagnostics"))]
    None
}

impl Panel {
    /// Frame generation's rates now (`None` without its swap chain).
    pub(super) fn set_generation(&mut self, generation: Option<ui::Generation>) {
        if self.generation != generation {
            self.generation = generation;
            self.stats.generation = generation;
            self.fresh = true;
        }
    }

    /// Whether anything of the overlay is to be drawn this frame (nothing
    /// shown, the last meshes go).
    pub(super) fn showing(&mut self) -> bool {
        let banner_on = self
            .compile_banner
            .update(Instant::now(), self.began, overlay::pipeline_banner_enabled())
            .is_some();
        let shown = overlay::menu_open()
            || overlay::picker::is_open()
            || overlay::modmenu::is_open()
            || overlay::hud_shown()
            || overlay::speedo_shown()
            || overlay::boot_logo_shown()
            || banner_on
            || overlay::achievement_shown()
            || rec_mark().is_some();
        if !shown {
            self.primitives.clear();
            self.cached_overlay = None;
            self.boot_logo_since = None;
        }
        shown
    }

    pub(super) fn new() -> Panel {
        let now = Instant::now();
        let log_hitches = crate::switch::on("VICTORY_PANEL_LOG");
        if log_hitches {
            LOG_HITCHES.store(true, std::sync::atomic::Ordering::Relaxed);
        }
        Panel {
            began: now,
            since: now,
            frames: 0,
            last: now,
            log_hitches,
            hitch_threshold: Duration::from_millis(
                std::env::var("VICTORY_PANEL_LOG_MS")
                    .ok()
                    .and_then(|v| v.trim().parse::<u64>().ok())
                    .unwrap_or(150)
                    .max(1),
            ),
            previous_present: None,
            worst: 0.0,
            before: Counters::default(),
            history: VecDeque::new(),
            cpu: CpuMeter::default(),
            last_size: (0, 0),
            stats: Stats::default(),
            fresh: false,
            line_frames: 0,
            ctx: None,
            painter: None,
            failed: false,
            primitives: Vec::new(),
            drawn_for: (0.0, (0, 0), false, false, false, false, false, false, false, None),
            boot_logo_since: None,
            speedo_seq: 0,
            speedo_metric: false,
            modmenu_seq: 0,
            menu: MenuState::default(),
            actions: Vec::new(),
            generation: None,
            mark: None,
            compile_banner: CompileBannerState::new(now),
            file_reads: None,
            cached_overlay: None,
            pending_textures: None,
        }
    }

    fn seconds(&self, at: Instant) -> f32 {
        at.saturating_duration_since(self.began).as_secs_f32()
    }

    /// A frame was presented at `now`; `line`: the counters go back to 0 right
    /// behind this call.
    pub(super) fn frame(&mut self, line: bool, now: Instant) {
        input::poll();
        self.line_frames += 1;
        let line_frames = self.line_frames;
        if line {
            self.line_frames = 0;
        }
        if !overlay::hud_shown() && !overlay::menu_open() && rec_mark().is_none() {
            self.frames = 0;
            return;
        }
        let t = self.seconds(now);
        if line && let Some((stats, late)) = crate::list::thin::peek() {
            let frames = f64::from(line_frames.max(1));
            let per = |v: u64| v as f64 / frames;
            self.stats.translators = Some(Translators {
                calls: per(stats[0]),
                ms: per(stats[1]) / 1e3,
                lists: per(stats[2]),
                abandoned: per(stats[3]),
                late_lists: per(late[0]),
                late_ms: per(late[1]) / 1e3,
                latest_ms: late[2] as f64 / 1e3,
            });
        }
        let since_last = now.saturating_duration_since(self.last);
        if self.frames == 0 && since_last > 2 * EVERY {
            (self.since, self.last, self.worst, self.before) = (now, now, 0.0, Counters::now());
            self.cpu.sample();
        } else {
            let ms = since_last.as_secs_f64() * 1e3;
            self.history.push_back((t, ms as f32));
            while self.history.front().is_some_and(|h| t - h.0 > ui::GRAPH_SECONDS + 1.0) {
                self.history.pop_front();
            }
            self.worst = self.worst.max(ms);
            self.last = now;
        }
        self.frames += 1;
        let elapsed = now.saturating_duration_since(self.since);
        if elapsed < EVERY && !(line && elapsed * 2 >= EVERY) {
            return;
        }
        let Some(host) = super::host() else { return };
        self.sample(host, now, elapsed);
    }

    /// Logs a `SLOW_PRESENT` hitch when `VICTORY_PANEL_LOG=1` using the snapshot
    /// captured at `finished_at` on `victory-present` (zero cost when disabled).
    pub(super) fn log_present_done(
        &mut self,
        frame: u64,
        finished_at: Instant,
        elapsed_us: u64,
        snapshot: Option<PresentSnapshot>,
    ) {
        if !self.log_hitches {
            return;
        }
        let cur = snapshot.unwrap_or_else(|| PresentSnapshot::capture(finished_at, frame, elapsed_us));
        if input::performance_mark() {
            tracing::info!(target: "victory_gpu::perf", frame = cur.frame, "PLAYER_MARK");
        }
        if let Some(prev) = self.previous_present.replace(cur)
            && cur.finished_at.saturating_duration_since(prev.finished_at) >= self.hitch_threshold
        {
            let delta = cur.counters.delta_saturating(prev.counters);
            let d = |i: usize| {
                let (was, is) = (prev.extra[i], cur.extra[i]);
                if is >= was { is - was } else { is }
            };
            tracing::info!(
                target: "victory_gpu::perf",
                frame = cur.frame,
                interval_ms = format_args!(
                    "{:.1}",
                    cur.finished_at.saturating_duration_since(prev.finished_at).as_secs_f64() * 1e3
                ),
                submit_work_ms = format_args!("{:.1}", delta[0] as f64 / 1e3),
                ask_ms = format_args!("{:.1}", d(6) as f64 / 1e3),
                front_ms = format_args!("{:.1}", d(7) as f64 / 1e3),
                soft_guard_ms = format_args!("{:.1}", d(22) as f64 / 1e3),
                steps_ms = format_args!("{:.1}", d(8) as f64 / 1e3),
                card_ms = format_args!("{:.1}", d(9) as f64 / 1e3),
                heaps_ms = format_args!("{:.1}", d(10) as f64 / 1e3),
                vp_ms = format_args!("{:.1}", d(11) as f64 / 1e6),
                vp_alias_n = d(12),
                vp_here_n = d(13),
                vp_fail_n = d(24),
                gpu_idle_ms = format_args!("{:.1}", delta[1] as f64 / 1e3),
                behind_us_ms = format_args!("{:.1}", d(2) as f64 / 1e3),
                present_ms = format_args!("{:.1}", cur.present_us as f64 / 1e3),
                present_wait_ms = format_args!("{:.1}", d(23) as f64 / 1e6),
                present_reserve_ms = format_args!("{:.1}", d(25) as f64 / 1e6),
                waitable_ms = format_args!("{:.1}", d(15) as f64 / 1e6),
                send_prep_ms = format_args!("{:.1}", d(16) as f64 / 1e6),
                send_exec_ms = format_args!("{:.1}", d(17) as f64 / 1e6),
                stood_empty_ms = format_args!("{:.1}", d(18) as f64 / 1e3),
                stood_lists_ms = format_args!("{:.1}", d(19) as f64 / 1e3),
                stood_fence_ms = format_args!("{:.1}", d(30) as f64 / 1e3),
                stood_value_ms = format_args!("{:.1}", d(31) as f64 / 1e3),
                stood_other_ms = format_args!("{:.1}", d(32) as f64 / 1e3),
                buf_copy_ms = format_args!("{:.1}", delta[2] as f64 / 1e3),
                tex_ms = format_args!("{:.1}", delta[3] as f64 / 1e3),
                thin_late_n = d(21),
                thin_late_ms = format_args!("{:.1}", d(3) as f64 / 1e3),
                mapped_ms = format_args!("{:.1}", d(0) as f64 / 1e3),
                resident_ms = format_args!("{:.1}", d(1) as f64 / 1e3),
                evicted = d(4),
                pso_q = d(20),
                pso_w = cur.pso_waiting,
                pso_done = d(5),
                soft_fault_n = d(26),
                soft_fault_ms = format_args!("{:.1}", d(27) as f64 / 1e6),
                guard_fault_n = d(28),
                guard_fault_ms = format_args!("{:.1}", d(29) as f64 / 1e6),
                dropped_draws = delta[4],
                "SLOW_PRESENT"
            );
        }
    }

    /// Takes the numbers: `elapsed` since the last time, over `self.frames`.
    fn sample(&mut self, host: &Host, now: Instant, elapsed: Duration) {
        self.cpu.sample();
        let frames = f64::from(self.frames.max(1));
        let counters = Counters::now();
        let c = counters.since(self.before, frames);
        self.before = counters;
        let ms = elapsed.as_secs_f64() * 1e3 / frames;
        let idle = (c[1] / 1e3).min(ms);
        let card_ms = (ms - idle).max(0.0);
        let t = self.seconds(now);
        let p90 = quantile(&self.history, t - ui::GRAPH_SECONDS, 0.9).unwrap_or(ms);
        let p99 = quantile(&self.history, t - ui::GRAPH_SECONDS, 0.99).unwrap_or(ms);

        let [local, shared] = host.sample_video_memory();
        let all_tex = crate::resource::HOST_TEXTURES[1].load(Ordering::Relaxed);
        let filled_tex = crate::resource::KINDS[1].load(Ordering::Relaxed);
        let rt_bytes = all_tex.saturating_sub(filled_tex);
        let pool_bytes = crate::pool::memory()[0] << 20;
        let tex_bytes = filled_tex.max(pool_bytes) + crate::tiles::given_total();
        let [buf_bytes, bvh_bytes] = crate::shadow::vram_breakdown();
        let known = rt_bytes + tex_bytes + buf_bytes + bvh_bytes;
        let (ram_used, commit) = process_memory();
        let (ram_total, ram_free, commit_used, commit_total) = system_memory();
        let (gpu_name, dedicated) = gpu_info(host);
        let (counts, paths) = crate::pipeline::library_counts();
        let made = [counts[0], counts[1], counts[2]];
        let (interval, title_interval) = crate::frame::intervals();
        let load = |a: &std::sync::atomic::AtomicU64| a.load(Ordering::Relaxed);
        let file_io = crate::overlay::feed::file_reads().map(|r| {
            let last = self.file_reads.replace(r).unwrap_or(r);
            let seconds = elapsed.as_secs_f64().max(1e-3);
            ui::FileIo {
                active: r.busy_ns.saturating_sub(last.busy_ns) as f64 / 1e9 / seconds,
                queued: r.queued,
                mb_per_s: r.bytes.saturating_sub(last.bytes) as f64 / seconds / 1e6,
            }
        });

        let s = &mut self.stats;
        s.file_io = file_io;
        s.fps = 1e3 / ms.max(0.001);
        s.frame_ms = ms;
        s.p90_ms = p90;
        s.low1_fps = 1e3 / p99.max(0.001);
        s.max_ms = self.worst;
        s.card_ms = card_ms;
        s.card_busy = (card_ms / ms.max(0.001) * 100.0).clamp(0.0, 100.0);
        s.submit_ms = c[0] / 1e3;
        s.copies_ms = c[2] / 1e3;
        s.textures_ms = c[3] / 1e3;
        s.dropped = c[4].round() as u64;
        s.draws = c[5].round() as u64;
        s.record_ms = cfg!(feature = "diagnostics").then_some(c[6] / 1e6);
        s.size = self.last_size;
        s.gpu_name = gpu_name;
        s.cpu_name = cpu_name().to_owned();
        s.cpu_pct = self.cpu.total_pct;
        s.cpu_game_pct = self.cpu.proc_pct;
        s.cores_pct.clone_from(&self.cpu.cores_pct);
        s.vram_local = local.map(|v| (v.CurrentUsage, v.Budget));
        s.vram_reserved = local.map(|v| v.CurrentReservation);
        s.vram_dedicated = dedicated;
        s.vram_shared = shared.map(|v| v.CurrentUsage);
        s.vram_parts = [rt_bytes, tex_bytes, buf_bytes, bvh_bytes];
        s.vram_other = local.map(|v| v.CurrentUsage.saturating_sub(known));
        s.vram_others = local.and_then(|v| {
            let sample = crate::others::last()?;
            let total = sample.all.saturating_sub(v.CurrentUsage);
            let top: Vec<(String, u64)> = sample.largest.into_iter().filter(|&(_, b)| b >= (16 << 20)).take(3).collect();
            Some((total, top))
        });
        s.commit = commit;
        (s.ram_used, s.ram_total, s.ram_free, s.commit_used, s.commit_total) =
            (ram_used, ram_total, ram_free, commit_used, commit_total);
        s.texture_queue = crate::draw::HEAP_TEXTURES_QUEUE.each_ref().map(load);
        s.texture_uploads = (load(&crate::draw::HEAP_TEXTURES), load(&crate::draw::HEAP_TEXTURE_BYTES));
        s.pipelines_making = crate::pipeline::making();
        s.pipelines = made;
        s.pipeline_paths = paths;
        s.shader_cache = crate::shader_cache::counts();
        s.interval_ms = interval.map(|d| d.as_secs_f64() * 1e3);
        s.title_interval_ms = title_interval.map(|d| d.as_secs_f64() * 1e3);
        s.history.clone_from(&self.history);
        s.now = t;
        self.fresh = true;
        (self.since, self.frames, self.worst) = (now, 0, 0.0);
    }

    /// The window's messages since the last frame as egui's events, for a
    /// screen `points` large.
    fn events(points: egui::Vec2) -> (Vec<egui::Event>, egui::Modifiers) {
        use input::Raw;
        let mut modifiers = egui::Modifiers::default();
        let mut events = Vec::new();
        for (raw, mods) in input::take() {
            modifiers = egui::Modifiers {
                alt: mods.alt,
                ctrl: mods.ctrl,
                shift: mods.shift,
                mac_cmd: false,
                command: mods.ctrl,
            };
            let at = |[x, y]: [f32; 2]| egui::pos2(x * points.x, y * points.y);
            events.push(match raw {
                Raw::Moved(p) => egui::Event::PointerMoved(at(p)),
                Raw::Button { at: p, button, pressed } => egui::Event::PointerButton {
                    pos: at(p),
                    button: match button {
                        0 => egui::PointerButton::Primary,
                        1 => egui::PointerButton::Secondary,
                        _ => egui::PointerButton::Middle,
                    },
                    pressed,
                    modifiers,
                },
                Raw::Wheel([x, y]) => egui::Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Line,
                    delta: egui::vec2(x, y),
                    modifiers,
                },
                Raw::Key { vk, pressed, repeat } => {
                    let Some(key) = input::key(vk) else { continue };
                    egui::Event::Key { key, physical_key: None, pressed, repeat, modifiers }
                }
                Raw::Text(text) => egui::Event::Text(text),
                Raw::Gone => egui::Event::PointerGone,
            });
        }
        (events, modifiers)
    }

    /// Runs egui for this frame (with the menu open, every frame; the HUD
    /// alone, when its numbers changed) and records its texture changes.
    #[allow(clippy::too_many_arguments)]
    fn run(
        &mut self,
        host: &Host,
        list: &HostList,
        size: (u32, u32),
        pixels_per_point: f32,
        menu: bool,
        picker: bool,
        modmenu: bool,
        hud: bool,
        speedo: bool,
        speedo_metric: bool,
        boot_welcome: Option<f32>,
        toast: bool,
    ) {
        let ctx = self.ctx.get_or_insert_with(|| {
            let ctx = egui::Context::default();
            ui::apply_style(&ctx);
            ctx
        });
        let interactive = menu || picker;
        let points = egui::vec2(size.0 as f32 / pixels_per_point, size.1 as f32 / pixels_per_point);
        let (events, modifiers) =
            if interactive { Self::events(points) } else { (Vec::new(), egui::Modifiers::default()) };
        let mut raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, points)),
            time: Some(self.began.elapsed().as_secs_f64()),
            modifiers,
            events,
            focused: true,
            max_texture_side: Some(8192),
            ..Default::default()
        };
        raw.viewports.entry(egui::ViewportId::ROOT).or_default().native_pixels_per_point = Some(pixels_per_point);
        let stats = &self.stats;
        let state = &mut self.menu;
        let actions = &mut self.actions;
        let mark = self.mark.as_deref();
        let banner = self.compile_banner.snapshot;
        let ambient_on = crate::ambient::on();
        let mut closed = false;
        let output = ctx.run(raw, |ctx| {
            if let Some(elapsed) = boot_welcome {
                ui::boot_welcome(ctx, elapsed);
            }
            if hud {
                ui::hud(ctx, stats);
            }
            if let Some(ref b) = banner {
                ui::pipeline_compile_banner(ctx, b, hud);
            }
            if speedo {
                let telemetry = overlay::feed::vehicle_telemetry();
                if telemetry.in_vehicle {
                    ui::vehicle_speedo(ctx, &telemetry, speedo_metric);
                }
            }
            if let Some(text) = mark {
                ui::rec_mark(ctx, text);
            }
            if toast {
                ui::achievement_toast(ctx);
            }
            if modmenu && !menu && !picker {
                overlay::modmenu::draw(ctx, stats);
            }
            if menu && !picker && !ui::menu(ctx, stats, state, ambient_on, actions) {
                closed = true;
            }
            if picker {
                overlay::picker::draw(ctx);
            }
        });
        if closed {
            overlay::set_menu(false);
        }
        ui::set_wants_keyboard(interactive && ctx.wants_keyboard_input());
        input::set_cursor(match output.platform_output.cursor_icon {
            egui::CursorIcon::Text => input::Cursor::Text,
            egui::CursorIcon::PointingHand => input::Cursor::Hand,
            egui::CursorIcon::ResizeHorizontal | egui::CursorIcon::ResizeColumn => input::Cursor::SizeWe,
            egui::CursorIcon::ResizeVertical | egui::CursorIcon::ResizeRow => input::Cursor::SizeNs,
            egui::CursorIcon::ResizeNwSe => input::Cursor::SizeNwSe,
            egui::CursorIcon::Grab | egui::CursorIcon::Grabbing | egui::CursorIcon::Move => input::Cursor::SizeAll,
            _ => input::Cursor::Arrow,
        });
        self.primitives = ctx.tessellate(output.shapes, output.pixels_per_point);
        self.cached_overlay = None;
        if let Some(painter) = self.painter.as_mut() {
            painter.set_textures(host, list, &output.textures_delta);
            painter.free_textures(list, &output.textures_delta);
        }
        self.fresh = false;
    }

    /// Returns `Some(overlay)` when this frame can use the deferred present path
    /// on `victory-send` (`Some(None)` if nothing is drawn, `Some(Some(arc))` if
    /// an immutable HUD/speedo overlay snapshot is ready). Returns `None` when
    /// interactive UI, animations, or pending font-atlas texture uploads require
    /// the synchronous `draw_onto` path.
    pub(super) fn try_deferred_overlay(
        &mut self,
        host: &Host,
        (width, height): (u32, u32),
        format: DXGI_FORMAT,
    ) -> Option<Option<std::sync::Arc<crate::overlay::paint::DeferredOverlay>>> {
        self.last_size = (width, height);
        if !self.showing() || self.failed {
            return Some(None);
        }
        let (menu, picker, modmenu, hud, speedo) = (
            overlay::menu_open(),
            overlay::picker::is_open(),
            overlay::modmenu::is_open(),
            overlay::hud_shown(),
            overlay::speedo_shown(),
        );
        let toast = overlay::achievement_shown()
            && !picker
            && (!menu || crate::achieve::toast_is_preview());
        let boot_logo = overlay::boot_logo_shown();
        let banner_visible = self.compile_banner.snapshot.is_some();
        let mark = rec_mark();
        if menu
            || picker
            || modmenu
            || toast
            || boot_logo
            || banner_visible
            || mark.is_some()
            || self.painter.is_none()
            || self.pending_textures.is_some()
            || !self.actions.is_empty()
        {
            return None;
        }
        let pixels_per_point = overlay::pixels_per_point(height, crate::live::OVERLAY_SCALE.get());
        let drawn_for = (
            pixels_per_point,
            (width, height),
            menu,
            picker,
            modmenu,
            hud,
            speedo,
            boot_logo,
            banner_visible,
            None,
        );
        let speedo_seq = if speedo { overlay::feed::vehicle_telemetry_seq() } else { 0 };
        let speedo_metric = overlay::speedo_metric();
        let speedo_dirty = speedo && (speedo_seq != self.speedo_seq || speedo_metric != self.speedo_metric);
        let need_run = self.fresh
            || speedo_dirty
            || self.primitives.is_empty()
            || self.drawn_for != drawn_for
            || self.mark != mark;
        if need_run {
            let ctx = self.ctx.get_or_insert_with(|| {
                let ctx = egui::Context::default();
                ui::apply_style(&ctx);
                ctx
            });
            let points = egui::vec2(width as f32 / pixels_per_point, height as f32 / pixels_per_point);
            let mut raw = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, points)),
                time: Some(self.began.elapsed().as_secs_f64()),
                modifiers: egui::Modifiers::default(),
                events: Vec::new(),
                focused: true,
                max_texture_side: Some(8192),
                ..Default::default()
            };
            raw.viewports.entry(egui::ViewportId::ROOT).or_default().native_pixels_per_point = Some(pixels_per_point);
            let stats = &self.stats;
            let output = ctx.run(raw, |ctx| {
                if hud {
                    ui::hud(ctx, stats);
                }
                if speedo {
                    let telemetry = overlay::feed::vehicle_telemetry();
                    if telemetry.in_vehicle {
                        ui::vehicle_speedo(ctx, &telemetry, speedo_metric);
                    }
                }
            });
            self.mark = mark;
            self.speedo_seq = speedo_seq;
            self.speedo_metric = speedo_metric;
            self.drawn_for = drawn_for;
            self.primitives = ctx.tessellate(output.shapes, output.pixels_per_point);
            self.fresh = false;
            self.cached_overlay = None;
            if !output.textures_delta.set.is_empty() || !output.textures_delta.free.is_empty() {
                // Rare glyph/texture atlas change: hand off to the slow path
                // for this single frame without dropping `textures_delta`.
                self.pending_textures = Some(output.textures_delta);
                return None;
            }
        }
        let key = (format, (width, height), pixels_per_point);
        if let Some((cached_key, ov)) = &self.cached_overlay
            && *cached_key == key
        {
            return Some(Some(ov.clone()));
        }
        let painter = self.painter.as_mut()?;
        match painter.build_deferred(host, format, (width, height), pixels_per_point, &self.primitives) {
            Ok(Some(ov)) => {
                let ov = std::sync::Arc::new(ov);
                self.cached_overlay = Some((key, ov.clone()));
                Some(Some(ov))
            }
            Ok(None) => Some(None),
            Err(e) => {
                tracing::warn!(error = %e, "overlay: deferred snapshot failed; falling back");
                None
            }
        }
    }

    /// Records the overlay onto `back`, a buffer of the swap chain of that
    /// size and format in the state to be copied into (and left in it), in
    /// `list`, presenter slot `slot`'s.
    pub(super) fn draw(
        &mut self,
        host: &Host,
        slot: usize,
        list: &HostList,
        back: &ID3D12Resource,
        size: (u32, u32),
        format: DXGI_FORMAT,
    ) {
        self.draw_onto(host, slot, list, back, size, format, D3D12_RESOURCE_STATE_COPY_DEST, false);
    }

    /// Records the overlay onto `target` (of that size and format, in state
    /// `held`, and left in it), cleared to transparent first if `clear` (a
    /// texture of its own: FSR frame generation lays it over each presented
    /// frame). Whether anything was drawn.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn draw_onto(
        &mut self,
        host: &Host,
        slot: usize,
        list: &HostList,
        target: &ID3D12Resource,
        (width, height): (u32, u32),
        format: DXGI_FORMAT,
        held: D3D12_RESOURCE_STATES,
        clear: bool,
    ) -> bool {
        let back = target;
        self.last_size = (width, height);
        let (menu, picker, modmenu, hud, speedo) = (
            overlay::menu_open(),
            overlay::picker::is_open(),
            overlay::modmenu::is_open(),
            overlay::hud_shown(),
            overlay::speedo_shown(),
        );
        // Gameplay toasts defer while the F1 menu or Account Picker is open;
        // explicit preview toasts triggered from the Achievements tab render
        // right away so the player can test both styles and sounds live.
        let toast = overlay::achievement_shown()
            && !picker
            && (!menu || crate::achieve::toast_is_preview());
        let toast_id = if toast { crate::achieve::active_toast_id() } else { None };
        let boot_logo = overlay::boot_logo_shown();
        if boot_logo {
            self.boot_logo_since.get_or_insert_with(Instant::now);
        } else {
            self.boot_logo_since = None;
        }
        let boot_elapsed = self.boot_logo_since.map_or(0.0, |t| t.elapsed().as_secs_f32());
        let boot_animating = boot_logo && boot_elapsed < ui::BOOT_WELCOME_FADE_S + 0.05;
        if !self.showing() {
            return false;
        }
        if self.failed {
            return false;
        }
        // Not the title's: the frame recorder leaves it out.
        #[cfg(feature = "diagnostics")]
        let _ours = crate::replay::record::unrecorded();
        if self.painter.is_none() {
            match Painter::new(&host.device) {
                Ok(painter) => self.painter = Some(painter),
                Err(e) => {
                    tracing::warn!(error = %e, "overlay: no painter; the HUD and menu are not shown");
                    self.failed = true;
                    return false;
                }
            }
        }
        let pixels_per_point = overlay::pixels_per_point(height, crate::live::OVERLAY_SCALE.get());
        let banner_visible = self.compile_banner.snapshot.is_some();
        let drawn_for = (
            pixels_per_point,
            (width, height),
            menu,
            picker,
            modmenu,
            hud,
            speedo,
            boot_logo,
            banner_visible,
            toast_id,
        );
        let speedo_seq = if speedo { overlay::feed::vehicle_telemetry_seq() } else { 0 };
        let speedo_metric = overlay::speedo_metric();
        let speedo_dirty = speedo && (speedo_seq != self.speedo_seq || speedo_metric != self.speedo_metric);
        let modmenu_seq = if modmenu { overlay::modmenu::dirty_seq() } else { 0 };
        let modmenu_dirty = modmenu && modmenu_seq != self.modmenu_seq;
        let mark = rec_mark();
        let marked = self.mark != mark;
        if menu
            || picker
            || self.fresh
            || speedo_dirty
            || modmenu_dirty
            || boot_animating
            || banner_visible
            || toast
            || self.primitives.is_empty()
            || self.drawn_for != drawn_for
            || marked
        {
            self.mark = mark;
            self.speedo_seq = speedo_seq;
            self.speedo_metric = speedo_metric;
            self.modmenu_seq = modmenu_seq;
            self.run(
                host,
                list,
                (width, height),
                pixels_per_point,
                menu,
                picker,
                modmenu,
                hud,
                speedo,
                speedo_metric,
                boot_logo.then_some(boot_elapsed),
                toast,
            );
            self.drawn_for = drawn_for;
        }
        if let (Some(painter), Some(delta)) = (self.painter.as_mut(), self.pending_textures.take()) {
            painter.set_textures(host, list, &delta);
            painter.free_textures(list, &delta);
        }
        for action in std::mem::take(&mut self.actions) {
            self.act(host, action);
        }
        let Some(painter) = self.painter.as_mut() else { return false };
        let l = &list.list;
        // SAFETY: an open list; the target is in `held` and goes back to it.
        unsafe {
            l.ResourceBarrier(&[transition(back, held, D3D12_RESOURCE_STATE_RENDER_TARGET)]);
            if clear {
                l.ClearRenderTargetView(host.rtv(Some(back), None), &[0.0; 4], None);
            }
        }
        if let Err(e) =
            painter.paint(host, slot, list, back, format, (width, height), pixels_per_point, &self.primitives)
        {
            tracing::warn!(error = %e, "overlay: not drawn; the HUD and menu are off for this run");
            self.failed = true;
        }
        // SAFETY: as above.
        unsafe {
            l.ResourceBarrier(&[transition(back, D3D12_RESOURCE_STATE_RENDER_TARGET, held)]);
        }
        !self.failed
    }

    /// Does what the menu asked for.
    fn act(&self, host: &Host, action: Action) {
        match action {
            Action::Quit => {
                crate::overlay::playtime::checkpoint();
                close_title_window();
            }
            Action::Restart => {
                crate::overlay::playtime::checkpoint();
                victory_core::restart::request();
                close_title_window();
            }
            Action::DumpCounters => {
                let s = &self.stats;
                let t = s.translators.unwrap_or_default();
                tracing::info!(
                    "menu: counters now: {:.1} fps, {:.1} ms a frame (p90 {:.1}, worst {:.0}); card busy {:.0}% ({:.1} ms), submit thread {:.1} ms, \
                     copies {:.1} ms, textures {:.1} ms; translators {:.0} calls in {:.1} ms, {:.1} lists late by {:.1} ms (latest {:.1}); \
                     video memory {:?} (used, budget), our commit {:.1} GiB, game RAM {:.1}/{:.1} GiB; texture queue {:?}; pipelines being made {}, \
                     made/loaded/early {:?}, shader cache hits/misses {:?}",
                    s.fps,
                    s.frame_ms,
                    s.p90_ms,
                    s.max_ms,
                    s.card_busy,
                    s.card_ms,
                    s.submit_ms,
                    s.copies_ms,
                    s.textures_ms,
                    t.calls,
                    t.ms,
                    t.late_lists,
                    t.late_ms,
                    t.latest_ms,
                    s.vram_local,
                    ui::gib(s.commit),
                    ui::gib(s.ram_used),
                    ui::gib(s.ram_total),
                    s.texture_queue,
                    s.pipelines_making,
                    s.pipelines,
                    s.shader_cache,
                );
            }
            Action::LogVideoMemory => host.log_video_memory("asked from the overlay's menu"),
            Action::SavePipelines => {
                tracing::info!("menu: saving the pipeline library");
                crate::pipeline::save_pipeline_cache();
            }
            Action::Record => {
                let Some(folder) = std::env::var_os("VICTORY_RECORD").filter(|v| !v.is_empty()) else {
                    return;
                };
                let go = std::path::Path::new(&folder).join("go");
                let written = std::fs::create_dir_all(&folder).and_then(|()| std::fs::write(&go, b""));
                match written {
                    Ok(()) => tracing::info!(file = %go.display(), "menu: the frame recorder's trigger written"),
                    Err(e) => tracing::warn!(error = %e, file = %go.display(), "menu: the frame recorder's trigger not written"),
                }
            }
        }
    }
}

/// How busy a core was between two reads of its (idle, kernel + user)
/// counters, in percent. A core's counters can step back between two
/// reads (seen on a Ryzen 7 7700): that reads as idle rather than making
/// `clamp(0, negative)` panic on the submitting thread.
fn busy_pct((pi, pt): (i64, i64), (ni, nt): (i64, i64)) -> f32 {
    let span = nt - pt;
    if span <= 0 {
        return 0.0;
    }
    let di = (ni - pi).clamp(0, span) as f32;
    ((1.0 - di / span as f32) * 100.0).clamp(0.0, 100.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counters_that_went_back_to_nothing_count_from_there() {
        let (mut a, mut b) = (Counters::default(), Counters::default());
        (a.0[0], b.0[0]) = (10, 30);
        (a.0[1], b.0[1]) = (50, 20);
        let c = b.since(a, 10.0);
        assert_eq!((c[0], c[1]), (2.0, 2.0));
    }

    #[test]
    fn quantiles_of_the_recent_frames() {
        let history: VecDeque<(f32, f32)> = (0..100).map(|i| (i as f32, i as f32 + 1.0)).collect();
        assert_eq!(quantile(&history, 0.0, 0.9), Some(91.0));
        assert_eq!(quantile(&history, 90.0, 0.0), Some(91.0));
        assert_eq!(quantile(&history, 200.0, 0.5), None);
    }

    #[test]
    fn busy_is_the_share_of_time_not_idle() {
        assert_eq!(busy_pct((0, 0), (25, 100)), 75.0);
        assert_eq!(busy_pct((0, 0), (100, 100)), 0.0);
    }

    #[test]
    fn counters_that_step_back_do_not_panic() {
        assert_eq!(busy_pct((10, 156_250), (10, 0)), 0.0);
        assert_eq!(busy_pct((500, 1_000), (400, 900)), 0.0);
        assert_eq!(busy_pct((500, 1_000), (400, 1_100)), 100.0);
    }

    /// The F3 HUD's identity: version, build, console, card and CPU, in the
    /// order the panel shows them.
    #[test]
    fn the_f3_identity_names_the_build_the_console_and_the_hardware() {
        assert!(!VERSION.is_empty(), "the product's version");
        assert_eq!(
            identity_lines("0.6.0", "68-g985d218a", "Series X", "AMD Radeon RX 9070 XT", "AMD Ryzen 7 9800X3D"),
            [
                "v0.6.0 (68-g985d218a) · Series X".to_owned(),
                "GPU  AMD Radeon RX 9070 XT".to_owned(),
                "CPU  AMD Ryzen 7 9800X3D".to_owned(),
            ]
        );
    }

    /// A part the build does not know is left out, not shown as an empty
    /// label or a doubled separator.
    #[test]
    fn unknown_identity_parts_are_left_out() {
        assert_eq!(identity_lines("", "", "", "", ""), ["ReVIctory".to_owned(), String::new(), String::new()]);
        assert_eq!(
            identity_lines("0.6.0", "", "Series S", "RX 9070 XT", ""),
            ["v0.6.0 · Series S".to_owned(), "GPU  RX 9070 XT".to_owned(), String::new()]
        );
    }

    #[test]
    fn compile_banner_stays_hidden_for_fast_cached_loads() {
        let t0 = Instant::now();
        let mut banner = CompileBannerState::new(t0);
        // 2,500 pre-warmed PSOs streaming from cache in 10 ms increments with 0 fresh compiles.
        for i in 0..25u64 {
            let t = t0 + Duration::from_millis(i * 10);
            let done = i * 100;
            let waiting = 2500 - done;
            assert!(banner.update_with(t, t0, true, waiting, done, 0).is_none());
        }
        assert!(banner.update_with(t0 + Duration::from_millis(260), t0, true, 0, 2500, 0).is_none());
    }

    #[test]
    fn compile_banner_shows_only_real_compiles_after_cached_loads() {
        let t0 = Instant::now();
        let mut banner = CompileBannerState::new(t0);
        // Fast cached loads advance rapidly without showing the banner.
        assert!(banner.update_with(t0, t0, true, 1000, 0, 0).is_none());
        assert!(banner.update_with(t0 + Duration::from_millis(50), t0, true, 1, 999, 0).is_none());
        // Last pipeline stalls >= 200 ms compiling fresh -> banner surfaces at 0 / 1 (not 999 / 1000).
        let shown = banner
            .update_with(t0 + Duration::from_millis(260), t0, true, 1, 999, 0)
            .expect("stalled compile shows banner");
        assert_eq!((shown.done, shown.total, shown.remaining), (0, 1, 1));
        // Finishes -> holds at 1 / 1 ready.
        let done = banner
            .update_with(t0 + Duration::from_millis(900), t0, true, 0, 1000, 1)
            .expect("finished banner holds");
        assert_eq!((done.done, done.total, done.remaining), (1, 1, 0));
    }
}
