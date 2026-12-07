//! The performance panels (small and medium), painted: the frame thread only records frame times
//! ([`frame`]); a thread of its own reads the sensors and paints the panel twice a second (GDI,
//! Windows' own fonts) into a picture the overlay blends over the output. The drawing is the
//! author's own, ported from his panels for VIctory and Darner (`painted/*`).

mod canvas;
mod cpu;
mod medium;
mod paint;
mod sensors;
mod small;

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use paint::Snapshot;

use super::perf::Size;

/// What the painting thread is given: the figures, larp's own ones, and the size to paint.
type Ask = (Recorder, Rates, f64, f32, Size);

/// The rates over the last painting's while: the draws a frame makes, the title's frames and the
/// presents a second.
#[derive(Default)]
struct Rates {
    draws: u64,
    title: f64,
    screen: f64,
}

/// How often the bars are painted anew.
const EVERY: Duration = Duration::from_millis(500);
/// What the graphs cover.
const GRAPH_MS: f64 = 30_000.0;
/// What the percentiles cover.
const MINUTE_MS: f64 = 60_000.0;
/// The bins of the session's histogram ([`FINE_BINS`] and [`COARSE_BINS`]).
const SESS_BINS: usize = FINE_BINS + COARSE_BINS;
/// Up to 250 ms a bin each 0.1 ms, then a bin each 10 ms up to 5 s (a longer frame is in the
/// last): a pause of a second is not read as one of 250 ms.
const FINE_BINS: usize = 2500;
const COARSE_BINS: usize = 475;

/// The histogram's bin of a frame time.
fn bin_of(ms: f32) -> usize {
    if ms < 250.0 {
        (ms.max(0.0) * 10.0) as usize
    } else {
        (FINE_BINS + ((ms - 250.0) / 10.0) as usize).min(SESS_BINS - 1)
    }
}

/// The frame time in the middle of a bin.
fn bin_ms(bin: usize) -> f32 {
    if bin < FINE_BINS {
        (bin as f32 + 0.5) / 10.0
    } else {
        250.0 + ((bin - FINE_BINS) as f32 + 0.5) * 10.0
    }
}
/// After the panel opens, frames are not counted for this long (the first
/// frames after a load or a switch are not the game's usual ones).
const WARM_MS: f64 = 2000.0;
/// The shortest while a rate is figured over.
const MIN_RATE_MS: f64 = 100.0;
/// The fewest frames of the last minute for its lows to be shown (fewer, the slowest is the worst
/// frame, not a low; `perf::frame_lows` waits for as many).
const LOWS_LEAST: usize = 100;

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
/// The draws and dispatches a frame dropped in the second just counted, as f32 bits.
static DROPPED: AtomicU32 = AtomicU32::new(u32::MAX);

/// A counted frame's time added to the session's (all, at 30 fps or better, at 60 or better): its
/// real length, however long (the histogram keeps a long pause as one of its last bin).
fn add_time(t: [f64; 3], ms: f32) -> [f64; 3] {
    let ms = f64::from(ms);
    [t[0] + ms, t[1] + if ms <= 33.4 { ms } else { 0.0 }, t[2] + if ms <= 16.7 { ms } else { 0.0 }]
}

/// `part` of `all`, in percent (0 before there is any).
fn share_of(part: f64, all: f64) -> f32 {
    if all > 0.0 { (part / all * 100.0) as f32 } else { 0.0 }
}

/// The draws and the frames of an interval added to the run's (the average is over frames).
fn add_draws(sum: (u64, u64), draws: u64, frames: u32) -> (u64, u64) {
    (sum.0 + draws, sum.1 + u64::from(frames))
}

/// The draws and dispatches the host dropped a frame, of the second just counted.
pub(crate) fn dropped(per_frame: f64) {
    DROPPED.store((per_frame as f32).to_bits(), Ordering::Relaxed);
}

/// The host's per-frame times of the second just counted.
pub(crate) fn times(
    cpu_ms: f64,
    gpu_ms: f64,
    copy_ms: f64,
    back_ms: f64,
    sleep_ms: f64,
    present_ms: f64,
) {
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

/// The frames frame generation shows for each of the title's (1: none), as the painting last saw it.
static SHOWN: AtomicU32 = AtomicU32::new(1);

/// Whether our own presents are the generated frames' too (not through Streamline, which presents
/// them itself): the frames shown for a title's frame are then those our presents counted.
static OWN_PRESENTS: AtomicBool = AtomicBool::new(false);

/// The usual frame time (the median of the last 30 s), as f32 bits: figured by the painting thread
/// at each painting, read by the presents to mark a stutter.
static USUAL: AtomicU32 = AtomicU32::new(0);

/// The frames frame generation showed for a title's frame: the `presented` since the last one
/// where our presents are the generated ones too (never over the `configured` multiplier, nor
/// under one), the multiplier otherwise.
fn frames_shown(configured: u32, own_presents: bool, presented: u64) -> u32 {
    let configured = configured.max(1);
    if configured > 1 && own_presents {
        (presented.min(u64::from(configured)) as u32).max(1)
    } else {
        configured
    }
}

/// The frames recorded while the panel shows.
struct Recorder {
    start: Instant,
    /// The last 30 s of frames: when it ended (ms since `start`), its time,
    /// whether it was a stutter, whether it counts, and the frames frame generation showed for it
    /// (kept with it: a change of the multiplier is not applied to the frames before).
    frames: VecDeque<(f64, f32, bool, bool, u8)>,
    /// The last minute's counted frame times, and the session's histogram.
    minute: VecDeque<(f64, f32)>,
    session: Vec<u32>,
    worst: f32,
    /// The session's stutters (the frames the graph marks).
    stalls: usize,
    /// The session's time in frames, ms: all of it, at 30 fps or better and at 60 or better.
    time_ms: [f64; 3],
    /// The draws' and the presents' counts at the last paint, and when.
    counts: (u64, u64, f64, u32),
    /// The presents' count at the last frame.
    last_presents: u64,
    draws_sum: (u64, u64),
    last_paint: f64,
    /// When the last frame was noted.
    last_frame: Option<Instant>,
    /// Where the figures are sent to be painted (none in the copy the painting thread is given).
    to_paint: Option<Sender<Ask>>,
}

static RECORDER: Mutex<Option<Recorder>> = Mutex::new(None);

/// One of the title's frames, `ms` after the last, while the large panel shows.
pub(super) fn frame(presents: u64, busy: f32, size: Size) {
    let mut held = RECORDER.lock().unwrap_or_else(|e| e.into_inner());
    // The size is read again under the lock that hiding the panel takes: a present that read it
    // before F9 turned the panel off must not make a record (and a thread) anew.
    if super::perf::size() != size {
        return;
    }
    let r = held.get_or_insert_with(|| {
        USUAL.store(0, Ordering::Relaxed);
        SHOWN.store(1, Ordering::Relaxed);
        OWN_PRESENTS.store(false, Ordering::Relaxed);
        Recorder {
            start: Instant::now(),
            frames: VecDeque::new(),
            minute: VecDeque::new(),
            session: vec![0; SESS_BINS],
            worst: 0.0,
            stalls: 0,
            time_ms: [0.0; 3],
            counts: (crate::draw::drawn(), presents, 0.0, 0),
            last_presents: presents,
            draws_sum: (0, 0),
            last_paint: -1e9,
            last_frame: None,
            to_paint: Some(painter()),
        }
    });
    let at = Instant::now();
    let now = at.duration_since(r.start).as_secs_f64() * 1000.0;
    let since_presents = std::mem::replace(&mut r.last_presents, presents);
    // (The time since the last frame: none at the first.)
    let ms = r
        .last_frame
        .replace(at)
        .map_or(0.0, |last| at.duration_since(last).as_secs_f32() * 1000.0);
    r.counts.3 += 1;
    if ms > 0.0 {
        let counted = now >= WARM_MS;
        let usual = f32::from_bits(USUAL.load(Ordering::Relaxed));
        let red = counted && usual > 0.0 && ms > 2.0 * usual && ms > 25.0;
        // The frames shown for this one: the presents counted since the last frame where ours are
        // the generated ones too (a generated frame dropped late is not counted as shown); the
        // multiplier otherwise.
        let shown = frames_shown(
            SHOWN.load(Ordering::Relaxed),
            OWN_PRESENTS.load(Ordering::Relaxed),
            presents.saturating_sub(since_presents),
        );
        r.frames.push_back((now, ms, red, counted, shown as u8));
        while r.frames.front().is_some_and(|f| now - f.0 > GRAPH_MS) {
            r.frames.pop_front();
        }
        if counted {
            r.minute.push_back((now, ms));
            while r.minute.front().is_some_and(|f| now - f.0 > MINUTE_MS) {
                r.minute.pop_front();
            }
            r.session[bin_of(ms)] += 1;
            r.worst = r.worst.max(ms);
            r.stalls += usize::from(red);
            r.time_ms = add_time(r.time_ms, ms);
        }
    }
    // (Not at the first frames: a rate over a few milliseconds is not one.)
    if now - r.last_paint < EVERY.as_secs_f64() * 1000.0 || now - r.counts.2 < MIN_RATE_MS {
        return;
    }
    r.last_paint = now;
    // Only the counts and a copy of the record here; the percentiles, the sorts and the system's
    // queries are the painting thread's.
    let rates = r.rates(now, presents);
    // The large panel with none of its parts shown: nothing to figure (no copy, no sort, no
    // query), and its bars taken away (under the record's lock, as the painting thread does).
    if size == Size::Large && !large_shows_any() {
        super::show_on_edges(None, None);
        return;
    }
    let frozen = r.frozen();
    if let Some(to) = &r.to_paint {
        let _ = to.send((frozen, rates, now, busy, size));
    }
}

/// F9 or the menu changed the panel's size to `size`: the record goes when the panel is off, and
/// the bars along the edges unless it is the large one.
pub(super) fn sized(size: Size) {
    // Under the record's lock, with the painting thread's showing a panel: what it paints for the
    // size left is not shown after this.
    let mut held = RECORDER.lock().unwrap_or_else(|e| e.into_inner());
    if size == Size::Off {
        *held = None;
    }
    if matches!(size, Size::Off | Size::Large) {
        super::hide_corner();
    }
    if size != Size::Large {
        super::hide_edges();
    }
}

impl Recorder {
    /// A copy of the record to figure from, without the way to the painting thread.
    fn frozen(&self) -> Recorder {
        Recorder {
            start: self.start,
            frames: self.frames.clone(),
            minute: self.minute.clone(),
            session: self.session.clone(),
            worst: self.worst,
            stalls: self.stalls,
            time_ms: self.time_ms,
            counts: self.counts,
            last_presents: self.last_presents,
            draws_sum: self.draws_sum,
            last_paint: self.last_paint,
            last_frame: self.last_frame,
            to_paint: None,
        }
    }

    /// The rates since the last painting (and the counts begun anew).
    fn rates(&mut self, now: f64, presents: u64) -> Rates {
        let drawn = crate::draw::drawn();
        let (draws0, presents0, at0, frames) = self.counts;
        let secs = ((now - at0) / 1000.0).max(0.001);
        let total = drawn.saturating_sub(draws0);
        let draws = if frames > 0 { total / u64::from(frames) } else { 0 };
        self.counts = (drawn, presents, now, 0);
        // The average is over the frames, not over the intervals: the draws and the frames of
        // every interval are added, and divided when shown (an interval with few frames counts
        // for few).
        if now >= WARM_MS && frames > 0 {
            self.draws_sum = add_draws(self.draws_sum, total, frames);
        }
        Rates {
            draws,
            title: f64::from(frames) / secs,
            screen: (presents - presents0) as f64 / secs,
        }
    }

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
                return bin_ms(i);
            }
            left -= u64::from(n);
        }
        0.0
    }

    /// larp's own figures for the medium panel.
    fn extra(&self, groups: Option<[[u64; 4]; 2]>) -> medium::Extra {
        let mut slowest: Vec<f32> = self.minute.iter().map(|f| f.1).collect();
        slowest.sort_by(|a, b| b.total_cmp(a));
        let low = |share: f32| {
            let k = ((slowest.len() as f32 * share).ceil() as usize)
                .max(1)
                .min(slowest.len());
            if k == 0 {
                0.0
            } else {
                1000.0 / f64::from(slowest[..k].iter().sum::<f32>() / k as f32)
            }
        };
        let mut e = medium::Extra {
            console: crate::console::current().name().to_owned(),
            ram_model: cpu::memory_modules().to_owned(),
            low01_fps: low(0.001),
            longest_ms: slowest.first().copied().unwrap_or(0.0),
            copied_mb: super::perf::copied(),
            ram_process: crate::host::private_bytes(),
            ..Default::default()
        };
        if let Some(g) = groups {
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
        e.submit = [
            figure(&CPU_MS),
            figure(&COPY_MS),
            figure(&GPU_MS),
            figure(&BACK_MS),
            figure(&SLEEP_MS),
            figure(&PRESENT_MS),
        ];
        let [made, loaded, making, waiting] = crate::pipeline::host_counts();
        e.pipelines = (made + loaded) as u64;
        if waiting > 0 {
            e.compiling = Some((making as u64, waiting.saturating_sub(making) as u64));
        }
        e
    }

    /// What the small panel is drawn from: the rate, the frame time, the 1 % low and the rate
    /// frame generation shows, with none of the queries (card, memory) the others need.
    fn small_snapshot(&self, rates: &Rates) -> Snapshot {
        // The 1 % low (a copy and a sort of the minute) only where the detail shows it.
        let detail = super::panels::shows(super::panels::Part::SmallDetail);
        // (The mean of the slowest hundredth, as the medium panel and main's text panel give it;
        // from 100 frames on.)
        let lows = if detail { super::perf::frame_lows(self.minute.iter().map(|f| f.1)) } else { None };
        let counted = self.minute.len() >= LOWS_LEAST;
        let (times, _, amd, streamline) = super::perf::generation();
        SHOWN.store(if times > 1 { times } else { 1 }, Ordering::Relaxed);
        OWN_PRESENTS.store(times > 1 && !streamline, Ordering::Relaxed);
        let Rates { title, screen, .. } = *rates;
        Snapshot {
            fps: title,
            frame_ms: if title > 0.0 { 1000.0 / title } else { 0.0 },
            low1_fps: lows.map_or(0.0, |[ms, _, _]| 1000.0 / f64::from(ms)),
            generation: (times, amd),
            // (Through Streamline our presents are the title's: the generated ones are its own.)
            screen_fps: if times > 1 && streamline {
                title * f64::from(times)
            } else if times > 1 {
                screen
            } else {
                title
            },
            counted,
            height: output().1,
            ..Default::default()
        }
    }

    fn snapshot(&self, now: f64, rates: &Rates, busy: f32, groups: Option<[[u64; 4]; 2]>) -> Snapshot {
        let Rates { draws, title, screen } = *rates;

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
        // The mean of the slowest `share` of the minute's frames (the medium panel's 0.1 % low is
        // that, and the large one's must be the same figure).
        let mean_over = |share: f32| {
            let k = ((minute.len() as f32 * share).ceil() as usize).max(1).min(minute.len());
            if k == 0 { 0.0 } else { minute[minute.len() - k..].iter().sum::<f32>() / k as f32 }
        };
        let minute_ms: f32 = minute.iter().sum();
        let counted: Vec<f32> = self.frames.iter().filter(|f| f.3).map(|f| f.1).collect();
        let mean = counted.iter().sum::<f32>() / counted.len().max(1) as f32;
        let pacing = (counted.iter().map(|t| (t - mean) * (t - mean)).sum::<f32>()
            / counted.len().max(1) as f32)
            .sqrt();
        let (times, _, amd, streamline) = super::perf::generation();
        let upscaler = match crate::dlss::upscaler() {
            crate::dlss::DLSS => "DLSS".to_owned(),
            crate::dlss::FSR => "FSR".to_owned(),
            crate::dlss::DITTO => "DittoSR".to_owned(),
            _ => larp_core::i18n::text("panel.native").to_owned(),
        };
        let usual = self.usual();
        USUAL.store(usual.to_bits(), Ordering::Relaxed);
        // (The stutters are marked as each frame is noted, against the usual time then: the graph
        // and the counter show the same ones.)
        // (Read by the frames from now on; each one keeps the number it was noted with.)
        SHOWN.store(if times > 1 { times } else { 1 }, Ordering::Relaxed);
        OWN_PRESENTS.store(times > 1 && !streamline, Ordering::Relaxed);
        let rate30 = paint::rates(
            now,
            usual,
            self.frames
                .iter()
                .copied(),
        );
        let (w, h) = output();
        let host = crate::host::host();
        let vram = groups.map(|g| (g[0][1], g[0][0]));
        let (gpu_name, dedicated) = host.and_then(|h| h.adapter_name()).unzip();
        let p99 = over(0.01);
        Snapshot {
            fps: title,
            frame_ms: if title > 0.0 { 1000.0 / title } else { 0.0 },
            gpu_ms: f64::from(figure(&GPU_MS)),
            gpu_pct: if busy.is_finite() { busy.clamp(0.0, 100.0) as u32 } else { 0 },
            gpu_known: busy.is_finite(),
            submit_ms: f64::from(figure(&CPU_MS)),
            sleep_ms: f64::from(figure(&SLEEP_MS)),
            present_ms: f64::from(figure(&PRESENT_MS)),
            low1_fps: if p99 > 0.0 {
                1000.0 / f64::from(p99)
            } else {
                0.0
            },
            draws,
            draws_avg: self.draws_sum.0 / self.draws_sum.1.max(1),
            skipped: figure(&DROPPED).round() as u64,
            width: w,
            height: h,
            gpu_name: gpu_name.unwrap_or_default(),
            vram_local: vram,
            vram_dedicated: dedicated,
            generation: (times, amd),
            // (Through Streamline our presents are the title's: the generated ones are its own.)
            screen_fps: if times > 1 && streamline {
                title * f64::from(times)
            } else if times > 1 {
                screen
            } else {
                title
            },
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
            p999_ms: mean_over(0.001),
            p9999_ms: self.session_over(0.0001),
            // (The graph's own rule, the frames it marks: more than twice the usual time and over
            // 25 ms, over the session, as the part's heading says.)
            stalls: self.stalls,
            dlss: String::new(),
            upscaler,
            hw: sensors::Reading::default(),
            hist30: self.frames.iter().map(|f| f.1).collect(),
            hist30_red: self.frames.iter().map(|f| f.2).collect(),
            hist30_at: self.frames.iter().map(|f| f.0).collect(),
            graph_ms: now,
            hist30_counted: self.frames.iter().map(|f| f.3).collect(),
            rate30,
            counted: minute.len() >= LOWS_LEAST,
            on_target: share_of(self.time_ms[1], self.time_ms[0]),
            on_target60: share_of(self.time_ms[2], self.time_ms[0]),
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
type Strip = Arc<(u32, u32, Arc<Vec<[u8; 4]>>)>;

/// Starts the painting thread; it ends when the recorder (the sender) goes.
fn painter() -> Sender<Ask> {
    let (to, from) = std::sync::mpsc::channel::<Ask>();
    let _ = std::thread::Builder::new()
        .name("larp-perf-panel".into())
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
        let (frozen, rates, now, busy, size) = ask;
        let started = Instant::now();
        if RECORDER.lock().unwrap_or_else(|e| e.into_inner()).is_none() {
            continue;
        }
        // The card's memory asked once for the figures and the extras.
        // (None for the small panel, and for the medium one with the parts that show it hidden.)
        let wants_memory = match size {
            Size::Small | Size::Off => false,
            Size::Medium => [
                super::panels::Part::System,
                super::panels::Part::Pools,
                super::panels::Part::MiniGraphs,
            ]
            .into_iter()
            .any(super::panels::shows),
            // (The card's column shows it, and the response's "limited by" can name it.)
            Size::Large => [super::panels::Part::LargeGpu, super::panels::Part::LargeResponse]
                .into_iter()
                .any(super::panels::shows),
        };
        let groups = if wants_memory { crate::host::host().and_then(|h| h.video_memory_groups()) } else { None };
        let mut s = if size == Size::Small {
            frozen.small_snapshot(&rates)
        } else {
            frozen.snapshot(now, &rates, busy, groups)
        };
        let mut extra = medium::Extra::default();
        // (The small panel shows the rate alone: none of the sensors and queries of the others.)
        if size != Size::Small {
            extra = frozen.extra(groups);
        }
        // The processor's and the memory's figures only where a part that shows them does (the
        // medium panel with those parts hidden asks for none); the others keep them.
        let system = match size {
            Size::Small | Size::Off => false,
            Size::Medium => [
                super::panels::Part::System,
                super::panels::Part::Hardware,
                super::panels::Part::MiniGraphs,
            ]
            .into_iter()
            .any(super::panels::shows),
            // (The large panel's sensors are those of its card and processor columns.)
            Size::Large => [super::panels::Part::LargeGpu, super::panels::Part::LargeCpu]
                .into_iter()
                .any(super::panels::shows),
        };
        if system {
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
            let vram_pct = extra
                .vram
                .map_or(0.0, |(u, _, b)| u as f32 / b.max(1) as f32 * 100.0);
            let ram_pct = used as f32 / total.max(1) as f32 * 100.0;
            let fps_pct = (if s.generation.0 > 1 {
                s.screen_fps
            } else {
                s.fps
            } as f32)
                / 60.0
                * 100.0;
            for (h, v) in histories
                .iter_mut()
                .zip([s.cpu_pct, ram_pct, vram_pct, fps_pct])
            {
                h.push_back(v);
                if h.len() > 60 {
                    h.pop_front();
                }
            }
            extra.cpu_history = histories[0].iter().copied().collect();
            extra.ram_history = histories[1].iter().copied().collect();
            extra.vram_history = histories[2].iter().copied().collect();
            extra.fps_history = histories[3].iter().copied().collect();
        } else {
            // (Samples from before a pause are not drawn beside the new ones.)
            histories.iter_mut().for_each(VecDeque::clear);
        }
        extra.paint_ms = LAST_PAINT_MS.load(Ordering::Relaxed) as f32 / 1000.0;
        match size {
            Size::Large => {
                let Some((top, bottom)) = strips(&s, &extra) else {
                    continue;
                };
                // The painters made (and their bars squeezed) before the record's lock: each of the
                // title's frames takes that lock, and would wait for the squeeze.
                let (top, bottom) = (top.map(shows), bottom.map(shows));
                // Under the record's lock, which a change of size takes: a bar made as the panel
                // is hidden is not shown after.
                let held = RECORDER.lock().unwrap_or_else(|e| e.into_inner());
                if held.is_some() && super::perf::size() == Size::Large {
                    super::show_on_edges(top, bottom);
                }
            }
            _ => {
                let mut canvas = if size == Size::Small {
                    small::paint(&s, s.height)
                } else {
                    medium::paint(&s, &extra, s.height)
                };
                shade(&mut canvas.px, canvas.w, |_| 0.9 * super::panels::opacity());
                let strip = Arc::new((canvas.w, canvas.h, Arc::new(straight(&canvas.px))));
                LAST_PAINT_MS.store(started.elapsed().as_micros() as u64, Ordering::Relaxed);
                // (As above: squeezed before the lock.)
                let painter = shows(strip);
                let held = RECORDER.lock().unwrap_or_else(|e| e.into_inner());
                if held.is_some() && super::perf::size() == size {
                    super::show_painted_in_corner(painter);
                }
            }
        }
    }
}

/// The background's colour gradient under a premultiplied picture `w` wide, `strength(row)` (0 to
/// 1) at each row.
fn shade(px: &mut [u8], w: u32, strength: impl Fn(usize) -> f32) {
    // The colour chosen in the menu, at the picture's corners (top left, top right, bottom left,
    // bottom right).
    let plum = super::panels::background();
    let rows = px.len() / (w as usize * 4).max(1);
    let wide = w.max(2).saturating_sub(1) as f32;
    // (Each column's top and bottom colours once for the picture, not again at every pixel; a
    // pixel the picture covers whole has nothing under it and is left as it is.)
    let columns: Vec<([f32; 3], [f32; 3])> = (0..w)
        .map(|x| {
            let fx = x as f32 / wide;
            (
                std::array::from_fn(|i| plum[0][i] + (plum[1][i] - plum[0][i]) * fx),
                std::array::from_fn(|i| plum[2][i] + (plum[3][i] - plum[2][i]) * fx),
            )
        })
        .collect();
    for (y, row) in px.chunks_exact_mut((w * 4) as usize).enumerate() {
        let s = strength(y).clamp(0.0, 1.0);
        if s <= 0.0 {
            continue;
        }
        let fy = y as f32 / rows.max(2).saturating_sub(1) as f32;
        for (p, (top, bottom)) in row.chunks_exact_mut(4).zip(&columns) {
            if p[3] == 255 {
                continue;
            }
            let a = f32::from(p[3]) / 255.0;
            let under = s * (1.0 - a);
            // (Rounded by adding a half: `round` is a call at each channel, and these are never
            // below 0.)
            for i in 0..3 {
                let plum = top[i] + (bottom[i] - top[i]) * fy;
                p[i] = (f32::from(p[i]) + under * plum + 0.5).min(255.0) as u8;
            }
            p[3] = ((a + under) * 255.0 + 0.5) as u8;
        }
    }
}

fn smoothstep(e0: f32, e1: f32, x: f32) -> f32 {
    let t = ((x - e0) / (e1 - e0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Premultiplied RGBA bytes as straight-alpha pixels.
fn straight(px: &[u8]) -> Vec<[u8; 4]> {
    // (Without a division at each pixel: what 255 / a is, once for each alpha; an opaque pixel
    // is as it is.)
    static UNDO: std::sync::OnceLock<[u32; 256]> = std::sync::OnceLock::new();
    let undo = UNDO.get_or_init(|| std::array::from_fn(|a| if a == 0 { 0 } else { (255u32 << 16).div_ceil(a as u32) }));
    px.chunks_exact(4)
        .map(|p| match p[3] {
            0 => [0, 0, 0, 0],
            255 => [p[0], p[1], p[2], 255],
            a => {
                let k = undo[usize::from(a)];
                let un = |c: u8| ((u32::from(c) * k + (1 << 15)) >> 16).min(255) as u8;
                [un(p[0]), un(p[1]), un(p[2]), a]
            }
        })
        .collect()
}

/// The two bars for `s`, split from the one canvas they are painted on.
///
/// None when the menu's scale changed while it was painted (the next painting is made at the new
/// one).
fn strips(s: &Snapshot, e: &medium::Extra) -> Option<(Option<Strip>, Option<Strip>)> {
    use super::panels::Part;
    // With none of the columns and neither graph shown there is nothing to paint (nor a canvas to
    // make for it): no bar, and the last ones painted must not stay.
    if !large_shows_any() {
        return Some((None, None));
    }
    let mut canvas = paint::paint_overlay(s, e, s.width, s.height);
    // One read of the scale for what follows, as the bars were painted at it.
    let menu = super::panels::scale();
    let (top_h, bot_h) = paint::overlay_heights_at(s.width, s.height, menu);
    if top_h + bot_h != canvas.h {
        return None;
    }
    // One graph alone takes the bottom bar's whole width: drawn wider and cut to its half; none,
    // and there is no bottom bar.
    let (fps, frames) = (
        super::panels::shows(super::panels::Part::FpsGraph),
        super::panels::shows(super::panels::Part::FrameGraph),
    );
    if !(fps && frames) {
        let (_, k) = paint::panel_scale_at(s.width, s.height, menu);
        let w = canvas.w;
        for row in top_h..canvas.h {
            let at = (row * w * 4) as usize;
            canvas.px[at..at + (w * 4) as usize].fill(0);
        }
        if fps || frames {
            let (from, to) = if fps {
                (20.0f32, 776.0f32)
            } else {
                (805.0, 1664.0)
            };
            let kx = w as f32 / (to - from);
            let full_w = (1672.0 * kx).ceil() as u32;
            let mut bar = canvas::Canvas::new(full_w, bot_h);
            bar.k = k;
            paint::bottom_graphs(&mut bar, s, kx, k, -668.0 * k, true, 1.25);
            let x0 = (from * kx) as u32;
            let keep = if fps { (0.0, 770.0) } else { (765.0, 1672.0) };
            let (l, r) = (
                ((keep.0 * kx) as u32).saturating_sub(x0),
                ((keep.1 * kx) as u32).saturating_sub(x0),
            );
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
    let mut straight = straight(&canvas.px);
    let split = (w * top_h) as usize;
    let bottom_h = canvas.h - top_h;
    let bottom = Arc::new((w, bottom_h, Arc::new(straight.split_off(split))));
    let top = Arc::new((w, top_h, Arc::new(straight)));
    // (A bar of no height is a bar not shown: the last one painted must not stay.)
    // (The same for the top bar with none of its columns shown.)
    let columns = [
        Part::LargeFps,
        Part::LargeTime,
        Part::LargeInfo,
        Part::LargePicture,
        Part::LargeGpu,
        Part::LargeCpu,
        Part::LargeResponse,
    ]
    .into_iter()
    .any(super::panels::shows);
    Some(((top_h > 0 && columns).then_some(top), (bottom_h > 0).then_some(bottom)))
}

/// Whether any part of the large panel shows (a column or a graph).
fn large_shows_any() -> bool {
    use super::panels::Part;
    [
        Part::LargeFps,
        Part::LargeTime,
        Part::LargeInfo,
        Part::LargePicture,
        Part::LargeGpu,
        Part::LargeCpu,
        Part::LargeResponse,
        Part::FpsGraph,
        Part::FrameGraph,
    ]
    .into_iter()
    .any(super::panels::shows)
}

/// A painter for the overlay giving `strip`, if it was painted for that output.
fn shows(strip: Strip) -> super::Painter {
    let painted_for = output();
    // (Squeezed here, on the painting thread: the present takes it as it is.)
    let strip = if strip.1 > 0 { Arc::new(super::squeezed(strip.0, strip.1, strip.2.clone(), painted_for)) } else { strip };
    Arc::new(move |w, h| {
        OUTPUT.store((u64::from(w) << 32) | u64::from(h), Ordering::Relaxed);
        // (Whether it fits is the overlay's to say, once squeezed as the picture is.)
        ((w, h) == painted_for && strip.1 > 0).then(|| (strip.0, strip.1, strip.2.clone()))
    })
}

#[cfg(test)]
pub(crate) mod tests {
    #[test]
    fn a_dropped_generated_frame_is_not_counted_as_shown() {
        assert_eq!(super::frames_shown(3, true, 3), 3);
        assert_eq!(super::frames_shown(3, true, 2), 2);
        assert_eq!(super::frames_shown(3, true, 0), 1);
        assert_eq!(super::frames_shown(3, true, 9), 3);
        // (Through Streamline our presents are the title's: the multiplier stands.)
        assert_eq!(super::frames_shown(3, false, 1), 3);
        assert_eq!(super::frames_shown(1, true, 4), 1);
    }

    use super::*;

    /// A made-up snapshot, for pictures of the panel without the game.
    pub(crate) fn sample(w: u32, h: u32) -> Snapshot {
        let mut r = Recorder {
            start: Instant::now(),
            frames: VecDeque::new(),
            minute: VecDeque::new(),
            session: vec![0; SESS_BINS],
            worst: 0.0,
            stalls: 0,
            time_ms: [0.0; 3],
            counts: (0, 0, 0.0, 0),
            last_presents: 0,
            draws_sum: (0, 0),
            last_paint: 0.0,
            last_frame: None,
            to_paint: None,
        };
        let mut at = 0.0;
        let mut i = 0u32;
        while at < 40_000.0 {
            let ms =
                16.0 + ((i % 37) as f32 * 0.17).sin() * 2.0 + if i % 400 == 0 { 40.0 } else { 0.0 };
            at += f64::from(ms);
            let counted = at >= WARM_MS;
            let red = counted && ms > 33.0;
            r.frames.push_back((at, ms, red, counted, 1));
            while r.frames.front().is_some_and(|f| at - f.0 > GRAPH_MS) {
                r.frames.pop_front();
            }
            if counted {
                r.minute.push_back((at, ms));
                r.session[bin_of(ms)] += 1;
                r.worst = r.worst.max(ms);
            }
            i += 1;
        }
        r.counts = (0, 0, at - 500.0, 30);
        OUTPUT.store((u64::from(w) << 32) | u64::from(h), Ordering::Relaxed);
        let rates = r.rates(at, 60);
        let mut s = r.snapshot(at, &rates, 87.0, None);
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
            cpu_ghz: Some(4.5),
            temperature: Some(64),
            watts: Some(171),
            mhz: Some(2730),
            reasons: Some(4),
            ..Default::default()
        };
        s
    }

    /// Figures for the panels' pictures (made up, not read from a run).
    pub(crate) fn sample_extra() -> medium::Extra {
        medium::Extra {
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
            cpu_history: (0..60)
                .map(|i| 35.0 + (i as f32 * 0.4).sin() * 12.0)
                .collect(),
            ram_history: (0..60)
                .map(|i| 44.0 + (i as f32 * 0.1).sin() * 3.0)
                .collect(),
            vram_history: (0..60)
                .map(|i| 62.0 + (i as f32 * 0.2).sin() * 8.0 + if i > 50 { 20.0 } else { 0.0 })
                .collect(),
            paint_ms: 2.4,
            build: "2026.12.05 582bb7b".into(),
            rays: false,
            making: (0, 0),
            submit: [6.1, 1.8, 3.2, 0.6, 4.0, 1.1],
            fps_history: (0..60)
                .map(|i| {
                    100.0
                        - if i % 13 == 5 {
                            60.0
                        } else {
                            (i as f32 * 0.7).sin().abs() * 6.0
                        }
                })
                .collect(),
        }
    }

    /// A recorder with `frames` counted frames in its last minute, as 10 ms ones.
    fn recorder_with(frames: usize) -> Recorder {
        Recorder {
            start: Instant::now(),
            frames: VecDeque::new(),
            minute: (0..frames).map(|i| (i as f64, 10.0)).collect(),
            session: vec![0; SESS_BINS],
            worst: 0.0,
            stalls: 0,
            time_ms: [0.0; 3],
            counts: (0, 0, 0.0, 0),
            last_presents: 0,
            draws_sum: (0, 0),
            last_paint: -1e9,
            last_frame: None,
            to_paint: None,
        }
    }

    /// A long pause is told apart in the session's histogram (it was all "250 ms or more").
    #[test]
    fn long_frames_have_their_own_bins() {
        assert_eq!(bin_of(0.0), 0);
        assert_eq!(bin_of(16.7), 167);
        assert_ne!(bin_of(250.0), bin_of(1000.0));
        assert_ne!(bin_of(1000.0), bin_of(4000.0));
        assert_eq!(bin_of(60_000.0), SESS_BINS - 1);
        for ms in [3.0f32, 16.7, 249.0, 300.0, 1000.0, 4000.0] {
            assert!((bin_ms(bin_of(ms)) - ms).abs() <= if ms < 250.0 { 0.1 } else { 10.0 }, "{ms}");
        }
    }

    /// The 1 % low is shown from 100 frames and includes the whole slow tail.
    #[test]
    fn low_needs_enough_frames() {
        assert!(!recorder_with(0).snapshot(1000.0, &Rates::default(), 0.0, None).counted);
        assert!(!recorder_with(1).snapshot(1000.0, &Rates::default(), 0.0, None).counted);
        assert!(!recorder_with(LOWS_LEAST - 1).snapshot(1000.0, &Rates::default(), 0.0, None).counted);
        assert!(recorder_with(LOWS_LEAST).snapshot(1000.0, &Rates::default(), 0.0, None).counted);
    }

    /// The medium panel's full height does not depend on the figures it is made from (they come
    /// and go and grow over a run, and the box's size must not follow them).
    #[test]
    fn medium_full_height_does_not_follow_the_figures() {
        let (w, h) = (1280u32, 721u32);
        let s = sample(w, h);
        let k = 1.0;
        let tall = |e: &medium::Extra| {
            super::super::panels::with_all(|| medium::paint_at(&s, &medium::full_extra(e), k)).h
        };
        let mut few = sample_extra();
        few.vram = None;
        few.shared = None;
        few.scene = None;
        few.compiling = None;
        few.generator.clear();
        few.pools.truncate(2);
        few.fps_history.truncate(1);
        few.cpu_history.clear();
        assert_eq!(tall(&few), tall(&sample_extra()));
    }

    /// The draws' average weighs each interval by its frames: 30 frames of 100 draws and 10 of
    /// 300 average 150, not 200.
    #[test]
    fn average_draws_is_over_the_frames() {
        let sum = add_draws(add_draws((0, 0), 3000, 30), 3000, 10);
        assert_eq!(sum.0 / sum.1.max(1), 150);
    }

    /// The time at 60 fps or better is a share of the time, not of the frames, and a long pause
    /// counts for all its length: 100 frames of 10 ms and 100 of 40 ms spend 1 s of 5 s at 60 fps
    /// or better; 1000 of 10 ms and one of 10 s, 10 s of 20 s.
    #[test]
    fn time_on_target_weighs_the_frames_by_their_length() {
        let mut t = [0.0; 3];
        for _ in 0..100 {
            t = add_time(t, 10.0);
            t = add_time(t, 40.0);
        }
        assert!((share_of(t[2], t[0]) - 20.0).abs() < 0.01);
        assert!((share_of(t[1], t[0]) - 20.0).abs() < 0.01);
        let mut t = [0.0; 3];
        for _ in 0..1000 {
            t = add_time(t, 10.0);
        }
        t = add_time(t, 10_000.0);
        assert!((share_of(t[2], t[0]) - 50.0).abs() < 0.01);
        assert_eq!(share_of(0.0, 0.0), 0.0);
    }

    /// The faster shade and straight give what the plain ones gave (within one step).
    #[test]
    fn shade_and_straight_are_as_before() {
        fn plain_straight(px: &[u8]) -> Vec<[u8; 4]> {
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
        let mut px = Vec::new();
        for a in 0..=255u8 {
            for c in (0..=a).step_by(3) {
                px.extend([c, a / 2, a, a]);
            }
        }
        for (x, y) in straight(&px).iter().zip(plain_straight(&px)) {
            for i in 0..4 {
                assert!(x[i].abs_diff(y[i]) <= 1, "{x:?} {y:?}");
            }
        }
        // An opaque pixel keeps its colour; a clear one takes the shade's.
        let mut px = vec![10u8, 20, 30, 255, 0, 0, 0, 0];
        shade(&mut px, 2, |_| 0.5);
        assert_eq!(&px[..4], &[10, 20, 30, 255]);
        assert_eq!(px[7], 128);
    }

    /// The small panel keeps its width while the figures move.
    #[test]
    fn small_width_stays_while_figures_move() {
        let at = |fps: f64, ms: f64, low: f64| {
            let s = Snapshot {
                fps,
                frame_ms: ms,
                low1_fps: low,
                generation: (2, false),
                screen_fps: fps * 2.0,
                counted: true,
                height: 1440,
                ..Default::default()
            };
            small::paint(&s, 1440).w
        };
        let base = at(60.0, 16.7, 55.0);
        for (fps, ms, low) in [
            (59.0, 17.0, 48.0),
            (61.0, 16.4, 60.0),
            (88.0, 11.4, 70.0),
            (9.0, 9.5, 9.0),
        ] {
            assert_eq!(at(fps, ms, low), base, "{fps} fps, {ms} ms, 1 % {low}");
        }
    }

    /// The small and the medium panel over a grey picture, at several screens' sizes, written
    /// where `LARP_PANEL_PICTURES` says (nothing is written without it).
    #[test]
    fn pictures() {
        let Some(dir) = std::env::var_os("LARP_PANEL_PICTURES") else {
            return;
        };
        for (w, h) in [
            (1280u32, 720u32),
            (1920, 1080),
            (2560, 1440),
            (3840, 2160),
            (2560, 1600),
        ] {
            let s = sample(w, h);
            let extra = sample_extra();
            for (name, mut canvas) in [
                ("small", small::paint(&s, h)),
                ("medium", medium::paint(&s, &extra, h)),
            ] {
                shade(&mut canvas.px, canvas.w, |_| {
                    0.9 * super::super::panels::opacity()
                });
                let shown = straight(&canvas.px);
                let mut px = vec![[70u8, 80, 90]; (w * h) as usize];
                let (x0, y0) = super::super::panels::place(
                    (canvas.w, canvas.h),
                    (w, h),
                    (14 * h).div_ceil(941),
                );
                for y in 0..canvas.h.min(h.saturating_sub(y0)) {
                    for x in 0..canvas.w.min(w.saturating_sub(x0)) {
                        let [r, g, b, a] = shown[(y * canvas.w + x) as usize];
                        let d = &mut px[((y0 + y) * w + x0 + x) as usize];
                        let mix = |o: u8, c: u8| {
                            ((u32::from(c) * u32::from(a) + u32::from(o) * (255 - u32::from(a)))
                                / 255) as u8
                        };
                        *d = [mix(d[0], r), mix(d[1], g), mix(d[2], b)];
                    }
                }
                let mut out = format!(
                    "P6 {w} {h} 255
"
                )
                .into_bytes();
                out.extend(px.iter().flatten());
                std::fs::write(
                    std::path::Path::new(&dir).join(format!("{name}-{w}x{h}.ppm")),
                    out,
                )
                .expect("written");
            }
        }
    }
}
