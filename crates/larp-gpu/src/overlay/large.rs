//! The large performance panel: two translucent bars along the output's top
//! and bottom edges, as the author drew them for VIctory (ported from there:
//! `large/paint.rs`, `large/canvas.rs`, `large/sensors.rs`, `large/cpu.rs`).
//! The frame thread only records frame times; a thread of its own reads the
//! sensors and paints the bars every [`EVERY`].

mod canvas;
mod compact;
mod cpu;
mod paint;
mod sensors;

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use paint::Snapshot;

use super::perf::Size;

/// What the painting thread is given: the figures, larp's own ones, and the size to paint.
type Ask = (Snapshot, compact::Extra, Size);

/// How often the bars are painted anew.
const EVERY: Duration = Duration::from_millis(500);
/// What the graphs cover.
const GRAPH_MS: f64 = 30_000.0;
/// What the percentiles cover.
const MINUTE_MS: f64 = 60_000.0;
/// The session's histogram: a bin each 0.1 ms, up to 250 ms.
const SESS_BINS: usize = 2500;
/// After the panel opens, frames are not counted for this long (the first
/// frames after a load or a switch are not the game's usual ones).
const WARM_MS: f64 = 2000.0;

/// The host's figures of its last second, as f32 bits (NaN before the
/// first): the milliseconds a frame took preparing and on the card.
static CPU_MS: AtomicU32 = AtomicU32::new(u32::MAX);
static GPU_MS: AtomicU32 = AtomicU32::new(u32::MAX);
/// Of the preparing, the milliseconds copying title memory, and those copying back.
static COPY_MS: AtomicU32 = AtomicU32::new(u32::MAX);
static BACK_MS: AtomicU32 = AtomicU32::new(u32::MAX);
/// The milliseconds a frame slept for Reflex, and spent in the swap chain's `Present`.
static SLEEP_MS: AtomicU32 = AtomicU32::new(u32::MAX);
static PRESENT_MS: AtomicU32 = AtomicU32::new(u32::MAX);

/// The host's per-frame times of the second just counted.
pub(crate) fn times(cpu_ms: f64, gpu_ms: f64, copy_ms: f64, back_ms: f64, sleep_ms: f64, present_ms: f64) {
    SLEEP_MS.store((sleep_ms as f32).to_bits(), Ordering::Relaxed);
    PRESENT_MS.store((present_ms as f32).to_bits(), Ordering::Relaxed);
    COPY_MS.store((copy_ms as f32).to_bits(), Ordering::Relaxed);
    BACK_MS.store((back_ms as f32).to_bits(), Ordering::Relaxed);
    CPU_MS.store((cpu_ms as f32).to_bits(), Ordering::Relaxed);
    GPU_MS.store((gpu_ms as f32).to_bits(), Ordering::Relaxed);
}

fn figure(a: &AtomicU32) -> f32 {
    let v = f32::from_bits(a.load(Ordering::Relaxed));
    if v.is_finite() { v } else { 0.0 }
}

/// The output's size the bars were last asked for, as `width << 32 | height`
/// (0: not yet).
static OUTPUT: AtomicU64 = AtomicU64::new(0);

/// The frames recorded while the panel shows.
struct Recorder {
    start: Instant,
    /// The last 30 s of frames: when it ended (ms since `start`), its time,
    /// whether it was a stutter, whether it counts.
    frames: VecDeque<(f64, f32, bool, bool)>,
    /// The last minute's counted frame times, and the session's histogram.
    minute: VecDeque<(f64, f32)>,
    session: Vec<u32>,
    worst: f32,
    /// The draws' and the presents' counts at the last paint, and when.
    counts: (u64, u64, f64, u32),
    draws_sum: (u64, u64),
    last_paint: f64,
    to_paint: Sender<Ask>,
}

static RECORDER: Mutex<Option<Recorder>> = Mutex::new(None);

/// One of the title's frames, `ms` after the last, while the large panel shows.
pub(super) fn frame(ms: f32, presents: u64, busy: f32, size: Size) {
    let mut held = RECORDER.lock().unwrap_or_else(|e| e.into_inner());
    let r = held.get_or_insert_with(|| Recorder {
        start: Instant::now(),
        frames: VecDeque::new(),
        minute: VecDeque::new(),
        session: vec![0; SESS_BINS],
        worst: 0.0,
        counts: (crate::draw::drawn(), presents, 0.0, 0),
        draws_sum: (0, 0),
        last_paint: -1e9,
        to_paint: painter(),
    });
    let now = r.start.elapsed().as_secs_f64() * 1000.0;
    r.counts.3 += 1;
    if ms > 0.0 {
        let counted = now >= WARM_MS;
        let usual = r.usual();
        let red = counted && usual > 0.0 && ms > 2.0 * usual && ms > 25.0;
        r.frames.push_back((now, ms, red, counted));
        while r.frames.front().is_some_and(|f| now - f.0 > GRAPH_MS) {
            r.frames.pop_front();
        }
        if counted {
            r.minute.push_back((now, ms));
            while r.minute.front().is_some_and(|f| now - f.0 > MINUTE_MS) {
                r.minute.pop_front();
            }
            r.session[((ms * 10.0) as usize).min(SESS_BINS - 1)] += 1;
            r.worst = r.worst.max(ms);
        }
    }
    if now - r.last_paint < EVERY.as_secs_f64() * 1000.0 {
        return;
    }
    r.last_paint = now;
    let snapshot = r.snapshot(now, presents, busy);
    let extra = r.extra();
    let _ = r.to_paint.send((snapshot, extra, size));
}

/// F9 changed the panel's size to `size`: the bars go unless it is the large one, and the record
/// with them unless the panel is painted (medium or large).
pub(super) fn sized(size: Size) {
    if !matches!(size, Size::Small | Size::Medium | Size::Large) {
        *RECORDER.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }
    if size != Size::Large {
        super::hide_edges();
    }
}

impl Recorder {
    /// The usual frame time: the median of the last 30 s (0: none yet).
    fn usual(&self) -> f32 {
        let mut v: Vec<f32> = self.frames.iter().filter(|f| f.3).map(|f| f.1).collect();
        if v.len() < 30 {
            return 0.0;
        }
        let mid = v.len() / 2;
        *v.select_nth_unstable_by(mid, f32::total_cmp).1
    }

    /// The frame time `share` of the session's frames are over.
    fn session_over(&self, share: f64) -> f32 {
        let all: u64 = self.session.iter().map(|&n| u64::from(n)).sum();
        if all == 0 {
            return 0.0;
        }
        let mut left = (all as f64 * share).ceil() as u64;
        for (i, &n) in self.session.iter().enumerate().rev() {
            if u64::from(n) >= left {
                return (i as f32 + 0.5) / 10.0;
            }
            left -= u64::from(n);
        }
        0.0
    }

    /// larp's own figures for the medium panel.
    fn extra(&self) -> compact::Extra {
        let mut slowest: Vec<f32> = self.minute.iter().map(|f| f.1).collect();
        slowest.sort_by(|a, b| b.total_cmp(a));
        let low = |share: f32| {
            let k = ((slowest.len() as f32 * share).ceil() as usize).max(1).min(slowest.len());
            if k == 0 { 0.0 } else { 1000.0 / f64::from(slowest[..k].iter().sum::<f32>() / k as f32) }
        };
        let mut e = compact::Extra {
            console: crate::console::current().name().to_owned(),
            ram_model: cpu::memory_modules().to_owned(),
            low01_fps: low(0.001),
            longest_ms: slowest.first().copied().unwrap_or(0.0),
            copied_mb: super::perf::copied(),
            ram_process: crate::host::private_resident(),
            ..Default::default()
        };
        if let Some(g) = crate::host::host().and_then(|h| h.video_memory_groups()) {
            let target = crate::cardmem::figures().map_or(g[0][0], |f| f.target());
            e.vram = Some((g[0][1], target, g[0][0]));
            if g[1][1] >= 1 << 29 {
                e.shared = Some((g[1][1], g[1][0]));
            }
            (e.pools, e.pool_scale) = super::perf::pools(g[0][0], g[0][1]);
        }
        if crate::dlss::on() {
            let (w, h) = output();
            let (sw, sh) = crate::dlss::render_size(w as i32, h as i32);
            e.scene = Some((sw.max(0) as u32, sh.max(0) as u32));
        }
        e.generator = super::perf::generation().1.to_owned();
        e.reflex = Some(crate::reflex::active());
        e.hdr_nits = crate::hdr::hdr_active().then(crate::hdr::paper_white);
        e.gpu_wait_ms = figure(&GPU_MS);
        e.build = env!("LARP_BUILD").to_owned();
        e.rays = crate::rt::pool().is_some();
        e.making = (crate::pipeline::making() as u64, 0);
        e.submit = [figure(&CPU_MS), figure(&COPY_MS), figure(&GPU_MS), figure(&BACK_MS), figure(&SLEEP_MS), figure(&PRESENT_MS)];
        let [made, loaded, making, waiting] = crate::pipeline::host_counts();
        e.pipelines = (made + loaded) as u64;
        if waiting > 0 {
            e.compiling = Some((making as u64, waiting.saturating_sub(making) as u64));
        }
        e
    }

    fn snapshot(&mut self, now: f64, presents: u64, busy: f32) -> Snapshot {
        // Rates over the last paint's while.
        let drawn = crate::draw::drawn();
        let (draws0, presents0, at0, frames) = self.counts;
        let secs = ((now - at0) / 1000.0).max(0.001);
        let draws = if frames > 0 {
            (drawn - draws0) / u64::from(frames)
        } else {
            0
        };
        let screen = (presents - presents0) as f64 / secs;
        let title = f64::from(frames) / secs;
        self.counts = (drawn, presents, now, 0);
        if now >= WARM_MS && draws > 0 {
            self.draws_sum = (self.draws_sum.0 + draws, self.draws_sum.1 + 1);
        }

        let mut minute: Vec<f32> = self.minute.iter().map(|f| f.1).collect();
        minute.sort_by(f32::total_cmp);
        let over = |share: f32| {
            minute
                .get(
                    ((minute.len() as f32 * (1.0 - share)) as usize)
                        .min(minute.len().saturating_sub(1)),
                )
                .copied()
                .unwrap_or(0.0)
        };
        let minute_ms: f32 = minute.iter().sum();
        let counted: Vec<f32> = self.frames.iter().filter(|f| f.3).map(|f| f.1).collect();
        let share_under = |ms: f32| {
            if counted.is_empty() {
                0.0
            } else {
                counted.iter().filter(|&&t| t <= ms).count() as f32 / counted.len() as f32 * 100.0
            }
        };
        let mean = counted.iter().sum::<f32>() / counted.len().max(1) as f32;
        let pacing = (counted.iter().map(|t| (t - mean) * (t - mean)).sum::<f32>()
            / counted.len().max(1) as f32)
            .sqrt();
        let (times, _, amd, streamline) = super::perf::generation();
        let upscaler = match crate::dlss::upscaler() {
            crate::dlss::DLSS => "DLSS".to_owned(),
            crate::dlss::FSR => "FSR".to_owned(),
            _ => larp_core::i18n::text("panel.native").to_owned(),
        };
        let usual = self.usual();
        let shown = if times > 1 { times as u8 } else { 1 };
        let rate30 = paint::rates(
            now,
            usual,
            self.frames
                .iter()
                .map(|&(at, ms, red, c)| (at, ms, red, c, shown)),
        );
        let (w, h) = output();
        let host = crate::host::host();
        let vram = host
            .and_then(|h| h.video_memory_groups())
            .map(|g| (g[0][1], g[0][0]));
        let (gpu_name, dedicated) = host.and_then(|h| h.adapter_name()).unzip();
        let p99 = over(0.01);
        Snapshot {
            fps: title,
            frame_ms: if title > 0.0 { 1000.0 / title } else { 0.0 },
            gpu_ms: f64::from(figure(&GPU_MS)),
            gpu_pct: busy.clamp(0.0, 100.0) as u32,
            submit_ms: f64::from(figure(&CPU_MS)),
            low1_fps: if p99 > 0.0 {
                1000.0 / f64::from(p99)
            } else {
                0.0
            },
            draws,
            draws_avg: self.draws_sum.0 / self.draws_sum.1.max(1),
            skipped: 0,
            width: w,
            height: h,
            gpu_name: gpu_name.unwrap_or_default(),
            vram_local: vram,
            vram_dedicated: dedicated,
            generation: (times, amd),
            // (Through Streamline our presents are the title's: the generated ones are its own.)
            screen_fps: if times > 1 && streamline { title * f64::from(times) } else if times > 1 { screen } else { title },
            cpu_name: String::new(),
            cpu_pct: 0.0,
            cores_pct: Vec::new(),
            sys_ram_used_gb: 0.0,
            sys_ram_total_gb: 0.0,
            fps_avg: if minute_ms > 0.0 {
                minute.len() as f64 * 1000.0 / f64::from(minute_ms)
            } else {
                0.0
            },
            p95_ms: over(0.05),
            p99_ms: p99,
            p999_ms: over(0.001),
            p9999_ms: self.session_over(0.0001),
            stalls: minute.iter().filter(|&&t| t > 100.0).count(),
            dlss: String::new(),
            upscaler,
            hw: sensors::Reading::default(),
            hist30: self.frames.iter().map(|f| f.1).collect(),
            hist30_red: self.frames.iter().map(|f| f.2).collect(),
            hist30_at: self.frames.iter().map(|f| f.0).collect(),
            graph_ms: now,
            hist30_counted: self.frames.iter().map(|f| f.3).collect(),
            rate30,
            counted: !counted.is_empty(),
            on_target: share_under(33.4),
            on_target60: share_under(16.7),
            pacing_ms: pacing,
            worst_session: self.worst,
            session_s: (now / 1000.0) as u64,
        }
    }
}

fn output() -> (u32, u32) {
    match OUTPUT.load(Ordering::Relaxed) {
        0 => (1920, 1080),
        v => ((v >> 32) as u32, v as u32),
    }
}

/// How long the last painting took (µs), for the next one to show.
static LAST_PAINT_MS: AtomicU64 = AtomicU64::new(0);

/// A painted bar: its size and straight-alpha pixels.
type Strip = Arc<(u32, u32, Vec<[u8; 4]>)>;

/// Starts the painting thread; it ends when the recorder (the sender) goes.
fn painter() -> Sender<Ask> {
    let (to, from) = std::sync::mpsc::channel::<Ask>();
    let _ = std::thread::Builder::new()
        .name("larp-perf-large".into())
        .spawn(move || paint_loop(from));
    to
}

fn paint_loop(from: Receiver<Ask>) {
    let mut sensors = sensors::Sensors::default();
    let mut meter = cpu::CpuMeter::default();
    let mut game = cpu::GameMeter::default();
    // The small graphs' last 30 s, a point each painting (500 ms).
    let mut histories: [VecDeque<f32>; 4] = Default::default();
    while let Ok(mut ask) = from.recv() {
        // Only the newest.
        while let Ok(newer) = from.try_recv() {
            ask = newer;
        }
        let (mut s, mut extra, size) = ask;
        let started = Instant::now();
        if RECORDER.lock().unwrap_or_else(|e| e.into_inner()).is_none() {
            continue;
        }
        s.hw = sensors.read();
        meter.sample();
        s.cpu_pct = meter.total_pct;
        s.cores_pct = meter.cores_pct.clone();
        s.cpu_name = cpu::cpu_name().to_owned();
        let (used, total, commit_used, commit_total) = cpu::system_memory();
        s.sys_ram_used_gb = used as f64 / (1u64 << 30) as f64;
        s.sys_ram_total_gb = total as f64 / (1u64 << 30) as f64;
        extra.cpu_game_pct = game.sample();
        extra.ram_free = total.saturating_sub(used);
        extra.commit_left = commit_total.saturating_sub(commit_used);
        let vram_pct = extra.vram.map_or(0.0, |(u, _, b)| u as f32 / b.max(1) as f32 * 100.0);
        let ram_pct = used as f32 / total.max(1) as f32 * 100.0;
        let fps_pct = (if s.generation.0 > 1 { s.screen_fps } else { s.fps } as f32) / 60.0 * 100.0;
        for (h, v) in histories.iter_mut().zip([s.cpu_pct, ram_pct, vram_pct, fps_pct]) {
            h.push_back(v);
            if h.len() > 60 {
                h.pop_front();
            }
        }
        extra.cpu_history = histories[0].iter().copied().collect();
        extra.ram_history = histories[1].iter().copied().collect();
        extra.vram_history = histories[2].iter().copied().collect();
        extra.fps_history = histories[3].iter().copied().collect();
        extra.paint_ms = LAST_PAINT_MS.load(Ordering::Relaxed) as f32 / 1000.0;
        match size {
            Size::Large => {
                let (top, bottom) = strips(&s, &extra);
                if RECORDER.lock().unwrap_or_else(|e| e.into_inner()).is_some() && super::perf::size() == Size::Large {
                    super::show_on_edges(shows(top), shows(bottom));
                }
            }
            _ => {
                let mut canvas = if size == Size::Small { compact::paint_small(&s, &extra, s.height) } else { compact::paint(&s, &extra, s.height) };
                shade(&mut canvas.px, canvas.w, |_| 0.9 * super::panels::opacity());
                let strip = Arc::new((canvas.w, canvas.h, straight(&canvas.px)));
                LAST_PAINT_MS.store(started.elapsed().as_micros() as u64, Ordering::Relaxed);
                if RECORDER.lock().unwrap_or_else(|e| e.into_inner()).is_some() && super::perf::size() == size {
                    super::show_painted_in_corner(shows(strip));
                }
            }
        }
    }
}


/// The settings menu's plum gradient under a premultiplied picture `w` wide, `strength(row)` (0 to 1)
/// at each row.
fn shade(px: &mut [u8], w: u32, strength: impl Fn(usize) -> f32) {
    // The colour chosen in the menu, at the picture's corners (top left, top right, bottom left,
    // bottom right).
    let plum = super::panels::background();
    let rows = px.len() / (w as usize * 4).max(1);
    for (y, row) in px.chunks_exact_mut((w * 4) as usize).enumerate() {
        let s = strength(y).clamp(0.0, 1.0);
        if s <= 0.0 {
            continue;
        }
        let fy = y as f32 / rows.max(2).saturating_sub(1) as f32;
        for (x, p) in row.chunks_exact_mut(4).enumerate() {
            let fx = x as f32 / w.max(2).saturating_sub(1) as f32;
            let a = f32::from(p[3]) / 255.0;
            let under = s * (1.0 - a);
            for i in 0..3 {
                let top = plum[0][i] + (plum[1][i] - plum[0][i]) * fx;
                let bottom = plum[2][i] + (plum[3][i] - plum[2][i]) * fx;
                let plum = top + (bottom - top) * fy;
                p[i] = (f32::from(p[i]) + under * plum).round().min(255.0) as u8;
            }
            p[3] = ((a + under) * 255.0).round() as u8;
        }
    }
}

fn smoothstep(e0: f32, e1: f32, x: f32) -> f32 {
    let t = ((x - e0) / (e1 - e0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Premultiplied RGBA bytes as straight-alpha pixels.
fn straight(px: &[u8]) -> Vec<[u8; 4]> {
    px.chunks_exact(4)
        .map(|p| {
            let a = p[3];
            if a == 0 {
                [0, 0, 0, 0]
            } else {
                let un = |c: u8| ((u32::from(c) * 255 + u32::from(a) / 2) / u32::from(a)).min(255) as u8;
                [un(p[0]), un(p[1]), un(p[2]), a]
            }
        })
        .collect()
}

/// The two bars for `s`, split from the one canvas they are painted on.
fn strips(s: &Snapshot, e: &compact::Extra) -> (Strip, Strip) {
    let mut canvas = paint::paint_overlay(s, e, s.width, s.height);
    // One graph alone takes the bottom bar's whole width: drawn wider and cut to its half; none,
    // and there is no bottom bar.
    let (fps, frames) = (super::panels::shows(super::panels::Part::FpsGraph), super::panels::shows(super::panels::Part::FrameGraph));
    if !(fps && frames) {
        let (top_h, bot_h) = paint::overlay_heights(s.width, s.height);
        let (_, k) = paint::panel_scale(s.width, s.height);
        let w = canvas.w;
        for row in top_h..canvas.h {
            let at = (row * w * 4) as usize;
            canvas.px[at..at + (w * 4) as usize].fill(0);
        }
        if fps || frames {
            let (from, to) = if fps { (20.0f32, 776.0f32) } else { (805.0, 1664.0) };
            let kx = w as f32 / (to - from);
            let full_w = (1672.0 * kx).ceil() as u32;
            let mut bar = canvas::Canvas::new(full_w, bot_h);
            bar.k = k;
            paint::bottom_graphs(&mut bar, s, kx, k, -668.0 * k, true, 1.25 * super::panels::text());
            let x0 = (from * kx) as u32;
            let keep = if fps { (0.0, 770.0) } else { (765.0, 1672.0) };
            let (l, r) = (((keep.0 * kx) as u32).saturating_sub(x0), ((keep.1 * kx) as u32).saturating_sub(x0));
            for row in 0..bot_h {
                for col in l..r.min(w).min(full_w.saturating_sub(x0)) {
                    let src = ((row * full_w + x0 + col) * 4) as usize;
                    let dst = (((top_h + row) * w + col) * 4) as usize;
                    canvas.px[dst..dst + 4].copy_from_slice(&bar.px[src..src + 4]);
                }
            }
        } else {
            canvas.h = top_h;
            canvas.px.truncate((w * top_h * 4) as usize);
        }
    }
    let (top_h, bot_h) = paint::overlay_heights(s.width, s.height);
    let w = canvas.w;
    // As the author's shade: darkest at each bar's outer edge, never under half of that.
    let strength = 0.9 * super::panels::opacity();
    shade(&mut canvas.px, w, |y| {
        let edge = if (y as u32) < top_h {
            1.0 - y as f32 / top_h.max(1) as f32
        } else {
            (y as u32 - top_h) as f32 / bot_h.max(1) as f32
        };
        strength * (0.5 + 0.5 * smoothstep(0.0, 0.6, edge))
    });
    let straight = straight(&canvas.px);
    let split = (w * top_h) as usize;
    let top = Arc::new((w, top_h, straight[..split].to_vec()));
    let bottom = Arc::new((w, canvas.h - top_h, straight[split..].to_vec()));
    (top, bottom)
}

/// A painter for the overlay giving `strip`, if it was painted for that output.
fn shows(strip: Strip) -> super::Painter {
    let painted_for = output();
    Arc::new(move |w, h| {
        OUTPUT.store((u64::from(w) << 32) | u64::from(h), Ordering::Relaxed);
        // (Whether it fits is the overlay's to say, once squeezed as the picture is.)
        ((w, h) == painted_for && strip.1 > 0).then(|| (strip.0, strip.1, strip.2.clone()))
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A made-up snapshot, for pictures of the panel without the game.
    pub(crate) fn sample(w: u32, h: u32) -> Snapshot {
        let mut r = Recorder {
            start: Instant::now(),
            frames: VecDeque::new(),
            minute: VecDeque::new(),
            session: vec![0; SESS_BINS],
            worst: 0.0,
            counts: (0, 0, 0.0, 0),
            draws_sum: (0, 0),
            last_paint: 0.0,
            to_paint: std::sync::mpsc::channel().0,
        };
        let mut at = 0.0;
        let mut i = 0u32;
        while at < 40_000.0 {
            let ms =
                16.0 + ((i % 37) as f32 * 0.17).sin() * 2.0 + if i % 400 == 0 { 40.0 } else { 0.0 };
            at += f64::from(ms);
            let counted = at >= WARM_MS;
            let red = counted && ms > 33.0;
            r.frames.push_back((at, ms, red, counted));
            while r.frames.front().is_some_and(|f| at - f.0 > GRAPH_MS) {
                r.frames.pop_front();
            }
            if counted {
                r.minute.push_back((at, ms));
                r.session[((ms * 10.0) as usize).min(SESS_BINS - 1)] += 1;
                r.worst = r.worst.max(ms);
            }
            i += 1;
        }
        r.counts = (0, 0, at - 500.0, 30);
        OUTPUT.store((u64::from(w) << 32) | u64::from(h), Ordering::Relaxed);
        let mut s = r.snapshot(at, 60, 87.0);
        s.draws = 6400;
        s.draws_avg = 6100;
        s.gpu_ms = 12.4;
        s.submit_ms = 6.1;
        s.gpu_name = "NVIDIA GeForce RTX 4070".into();
        s.vram_local = Some((7 << 30, 11 << 30));
        s.vram_dedicated = Some(12 << 30);
        s.upscaler = "DLSS".into();
        s.cpu_name = "AMD Ryzen 7 5800X3D 8-Core Processor".into();
        s.cpu_pct = 42.0;
        s.cores_pct = (0..16).map(|i| 20.0 + (i * 13 % 70) as f32).collect();
        s.sys_ram_used_gb = 14.2;
        s.sys_ram_total_gb = 32.0;
        s.hw = sensors::Reading {
            temperature: Some(64),
            watts: Some(171),
            mhz: Some(2730),
            reasons: Some(4),
            ..Default::default()
        };
        s
    }

    /// The bars over a grey picture, written where `LARP_PANEL_PICTURES` says.
    #[test]
    fn picture() {
        let Some(dir) = std::env::var_os("LARP_PANEL_PICTURES") else {
            return;
        };
        let (w, h) = (1920, 1080);
        let s = sample(w, h);
        let extra = compact::Extra {
            console: "Xbox Series X".into(),
            ram_model: "2 × 16 GB DDR4-3600 · Corsair CMK32GX4M2D3600C18".into(),
            low01_fps: 24.0,
            longest_ms: 58.0,
            copied_mb: 12.0,
            ram_process: 5 << 30,
            vram: Some((7 << 30, 9 << 30, 11 << 30)),
            shared: Some((1 << 30, 16 << 30)),
            pools: vec![
                ("streamed".into(), 3 << 30, [86, 156, 255]),
                ("textures".into(), 2 << 30, [255, 146, 72]),
                ("copies".into(), 1 << 30, [96, 206, 124]),
                ("the smaller ones".into(), 200 << 20, [136, 140, 150]),
            ],
            pool_scale: 11 << 30,
            pipelines: 18234,
            compiling: Some((3, 41)),
            scene: Some((1280, 720)),
            generator: String::new(),
            reflex: Some(true),
            hdr_nits: None,
            gpu_wait_ms: 3.2,
            cpu_game_pct: 23.0,
            ram_free: 17 << 30,
            commit_left: 40 << 30,
            cpu_history: (0..60).map(|i| 35.0 + (i as f32 * 0.4).sin() * 12.0).collect(),
            ram_history: (0..60).map(|i| 44.0 + (i as f32 * 0.1).sin() * 3.0).collect(),
            vram_history: (0..60).map(|i| 62.0 + (i as f32 * 0.2).sin() * 8.0 + if i > 50 { 20.0 } else { 0.0 }).collect(),
            paint_ms: 2.4,
            build: "2026.12.05 582bb7b".into(),
            rays: false,
            making: (0, 0),
            submit: [6.1, 1.8, 3.2, 0.6, 4.0, 1.1],
            fps_history: (0..60).map(|i| 100.0 - if i % 13 == 5 { 60.0 } else { (i as f32 * 0.7).sin().abs() * 6.0 }).collect(),
        };
        let (top, bottom) = strips(&s, &extra);
        let mut px = vec![[70u8, 80, 90]; (w * h) as usize];
        for (strip, y0) in [(&top, 0), (&bottom, h - bottom.1)] {
            let x0 = (w - strip.0) / 2;
            for y in 0..strip.1 {
                for x in 0..strip.0 {
                    let [r, g, b, a] = strip.2[(y * strip.0 + x) as usize];
                    let d = &mut px[((y0 + y) * w + x0 + x) as usize];
                    let mix = |o: u8, c: u8| {
                        ((u32::from(c) * u32::from(a) + u32::from(o) * (255 - u32::from(a))) / 255)
                            as u8
                    };
                    *d = [mix(d[0], r), mix(d[1], g), mix(d[2], b)];
                }
            }
        }
        let ppm = |name: &str, w: u32, h: u32, px: &[[u8; 3]]| {
            let mut out = format!("P6 {w} {h} 255\n").into_bytes();
            out.extend(px.iter().flatten());
            std::fs::write(std::path::Path::new(&dir).join(name), out).expect("written");
        };
        ppm("grande.ppm", w, h, &px);
        // The medium box over the same grey, in the corner set (top left by default).
        let mut canvas = compact::paint(&s, &extra, h);
        shade(&mut canvas.px, canvas.w, |_| 0.9 * super::super::panels::opacity());
        let boxed = straight(&canvas.px);
        let mut px = vec![[70u8, 80, 90]; (w * h) as usize];
        let (x0, y0) = super::super::panels::place((canvas.w, canvas.h), (w, h), 15);
        for y in 0..canvas.h {
            for x in 0..canvas.w {
                let [r, g, b, a] = boxed[(y * canvas.w + x) as usize];
                let d = &mut px[((y0 + y) * w + x0 + x) as usize];
                let mix = |o: u8, c: u8| ((u32::from(c) * u32::from(a) + u32::from(o) * (255 - u32::from(a))) / 255) as u8;
                *d = [mix(d[0], r), mix(d[1], g), mix(d[2], b)];
            }
        }
        ppm("mediano.ppm", w, h, &px);
        // The small panel, painted, in the same corner.
        let mut canvas = compact::paint_small(&s, &extra, h);
        shade(&mut canvas.px, canvas.w, |_| 0.9 * super::super::panels::opacity());
        let boxed = straight(&canvas.px);
        let mut px = vec![[70u8, 80, 90]; (w * h) as usize];
        let (x0, y0) = super::super::panels::place((canvas.w, canvas.h), (w, h), 15);
        for y in 0..canvas.h {
            for x in 0..canvas.w {
                let [r, g, b, a] = boxed[(y * canvas.w + x) as usize];
                let d = &mut px[((y0 + y) * w + x0 + x) as usize];
                let mix = |o: u8, c: u8| ((u32::from(c) * u32::from(a) + u32::from(o) * (255 - u32::from(a))) / 255) as u8;
                *d = [mix(d[0], r), mix(d[1], g), mix(d[2], b)];
            }
        }
        ppm("pequeno.ppm", w, h, &px);
        // The large panel with fewer columns and one graph: the rest take the room.
        for key in ["panel_large_time", "panel_large_picture", "panel_large_info", "panel_large_cpu", "panel_large_response", "panel_fps_graph"] {
            super::super::panels::set(key, "0");
        }
        let (top, bottom) = strips(&s, &extra);
        let mut px = vec![[70u8, 80, 90]; (w * h) as usize];
        for (strip, y0) in [(&top, 0), (&bottom, h - bottom.1)] {
            let x0 = (w - strip.0) / 2;
            for y in 0..strip.1 {
                for x in 0..strip.0 {
                    let [r, g, b, a] = strip.2[(y * strip.0 + x) as usize];
                    let d = &mut px[((y0 + y) * w + x0 + x) as usize];
                    let mix = |o: u8, c: u8| ((u32::from(c) * u32::from(a) + u32::from(o) * (255 - u32::from(a))) / 255) as u8;
                    *d = [mix(d[0], r), mix(d[1], g), mix(d[2], b)];
                }
            }
        }
        ppm("grande-menos-columnas.ppm", w, h, &px);
        // The medium panel at 60 %.
        super::super::panels::set("panel_scale", "60");
        let mut canvas = compact::paint(&s, &extra, h);
        shade(&mut canvas.px, canvas.w, |_| 0.9 * super::super::panels::opacity());
        let boxed = straight(&canvas.px);
        let mut px = vec![[70u8, 80, 90]; (w * h) as usize];
        for y in 0..canvas.h.min(h - 15) {
            for x in 0..canvas.w {
                let [r, g, b, a] = boxed[(y * canvas.w + x) as usize];
                let d = &mut px[((15 + y) * w + 15 + x) as usize];
                let mix = |o: u8, c: u8| ((u32::from(c) * u32::from(a) + u32::from(o) * (255 - u32::from(a))) / 255) as u8;
                *d = [mix(d[0], r), mix(d[1], g), mix(d[2], b)];
            }
        }
        ppm("mediano-60.ppm", w, h, &px);
        super::super::panels::set("panel_scale", "100");
        for key in ["panel_large_time", "panel_large_picture", "panel_large_info", "panel_large_cpu", "panel_large_response", "panel_fps_graph"] {
            super::super::panels::set(key, "1");
        }
    }

    /// The three panels at other screens' sizes, written where `LARP_PANEL_PICTURES` says.
    #[test]
    fn resolutions() {
        let Some(dir) = std::env::var_os("LARP_PANEL_PICTURES") else { return };
        for (w, h) in [(1280u32, 720u32), (2560, 1440), (3840, 2160), (2560, 1600)] {
            let s = sample(w, h);
            let extra = compact::Extra {
                console: "Xbox Series X".into(),
                ram_model: "2 × 16 GB DDR4-3600 · Corsair CMK32GX4M2D3600C18".into(),
                low01_fps: 24.0,
                longest_ms: 58.0,
                copied_mb: 12.0,
                ram_process: 5 << 30,
                vram: Some((7 << 30, 9 << 30, 11 << 30)),
                shared: Some((1 << 30, 16 << 30)),
                pools: vec![
                    ("streamed".into(), 3 << 30, [86, 156, 255]),
                    ("textures".into(), 2 << 30, [255, 146, 72]),
                    ("copies".into(), 1 << 30, [96, 206, 124]),
                    ("the smaller ones".into(), 200 << 20, [136, 140, 150]),
                ],
                pool_scale: 11 << 30,
                pipelines: 18234,
                compiling: Some((3, 41)),
                scene: Some((1280, 720)),
                generator: String::new(),
                reflex: Some(true),
                hdr_nits: None,
                gpu_wait_ms: 3.2,
                cpu_game_pct: 23.0,
                ram_free: 17 << 30,
                commit_left: 40 << 30,
                cpu_history: (0..60).map(|i| 35.0 + (i as f32 * 0.4).sin() * 12.0).collect(),
                ram_history: (0..60).map(|i| 44.0 + (i as f32 * 0.1).sin() * 3.0).collect(),
                vram_history: (0..60).map(|i| 62.0 + (i as f32 * 0.2).sin() * 8.0 + if i > 50 { 20.0 } else { 0.0 }).collect(),
                paint_ms: 2.4,
                build: "2026.12.05 582bb7b".into(),
                rays: false,
                making: (0, 0),
                submit: [6.1, 1.8, 3.2, 0.6, 4.0, 1.1],
                fps_history: (0..60).map(|i| 100.0 - if i % 13 == 5 { 60.0 } else { (i as f32 * 0.7).sin().abs() * 6.0 }).collect(),
            };
            let grey = vec![[70u8, 80, 90]; (w * h) as usize];
            let write = |name: &str, px: &[[u8; 3]]| {
                let mut out = format!("P6 {w} {h} 255
").into_bytes();
                out.extend(px.iter().flatten());
                std::fs::write(std::path::Path::new(&dir).join(format!("res-{w}x{h}-{name}.ppm")), out).expect("written");
            };
            let over = |px: &mut Vec<[u8; 3]>, strip: &(u32, u32, Vec<[u8; 4]>), x0: u32, y0: u32| {
                for y in 0..strip.1.min(h.saturating_sub(y0)) {
                    for x in 0..strip.0.min(w.saturating_sub(x0)) {
                        let [r, g, b, a] = strip.2[(y * strip.0 + x) as usize];
                        let d = &mut px[((y0 + y) * w + x0 + x) as usize];
                        let mix = |o: u8, c: u8| ((u32::from(c) * u32::from(a) + u32::from(o) * (255 - u32::from(a))) / 255) as u8;
                        *d = [mix(d[0], r), mix(d[1], g), mix(d[2], b)];
                    }
                }
            };
            let (top, bottom) = strips(&s, &extra);
            let mut px = grey.clone();
            over(&mut px, &top, (w - top.0) / 2, 0);
            over(&mut px, &bottom, (w - bottom.0) / 2, h - bottom.1);
            write("grande", &px);
            let mut canvas = compact::paint(&s, &extra, h);
            shade(&mut canvas.px, canvas.w, |_| 0.9 * super::super::panels::opacity());
            let mut px = grey.clone();
            let m = (14 * h).div_ceil(941);
            over(&mut px, &(canvas.w, canvas.h, straight(&canvas.px)), m, m);
            write("mediano", &px);
            let mut small = compact::paint_small(&s, &extra, h);
            shade(&mut small.px, small.w, |_| 0.9 * super::super::panels::opacity());
            let mut px = grey.clone();
            over(&mut px, &(small.w, small.h, straight(&small.px)), m, m);
            write("pequeno", &px);
        }
    }
}
