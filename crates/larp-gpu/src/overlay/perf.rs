//! The performance panel, in the output's top left corner
//! ([`super::show_in_corner`]): the title's frame rate and frame time over
//! the last second (with the rate frame generation presents at, while it
//! runs, in brackets after the title's) and a graph of the last frames'
//! times, the same pair
//! for the slowest hundredth and thousandth of the last minute's frames and
//! for its longest frame, how busy the card is and what a frame copies, the
//! process's and the card's memory (the card's as use / the limit of the
//! kept textures / budget), what of the card's memory each of the layer's
//! pools holds (`crate::hostmem`), and the host pipelines made and being
//! made. F9 (`larp_hle`'s gameinput) goes through its sizes: small (one
//! line: the rate, the frame time and the 1 % low), medium (all the above,
//! with graphs of the last 30 s of frame rate and frame time), large, and
//! off. Shown from the start with `LARP_PERF_OVERLAY` (`mini`, `1` or
//! `medium`, `large`). The settings menu, in the middle, shows beside it.
//!
//! Hidden, a present reads one atomic here. Shown, each of the title's
//! frames at the host's present notes its time ([`frame`]), and four times a
//! second the panel is made anew from counts kept elsewhere: atomics, the
//! frame line's per-second figures ([`second`]) and the system's memory
//! queries; no lock of the submission path is taken.

use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

/// The panel's size: off, small, medium or large.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Size {
    Off = 0,
    Small = 1,
    Medium = 2,
    Large = 3,
}

impl Size {
    pub fn of(n: u32) -> Size {
        match n % 4 {
            1 => Size::Small,
            2 => Size::Medium,
            3 => Size::Large,
            _ => Size::Off,
        }
    }
}

/// Presses of F9 so far (the size is this modulo 4, [`Size::of`]), with the
/// environment's start size; [`UNREAD`] until the environment was read.
static TOGGLES: AtomicU32 = AtomicU32::new(UNREAD);
const UNREAD: u32 = u32::MAX;

/// [`TOGGLES`], read from the environment the first time.
fn toggles() -> u32 {
    let t = TOGGLES.load(Ordering::Acquire);
    if t != UNREAD {
        return t;
    }
    let start = match std::env::var("LARP_PERF_OVERLAY").unwrap_or_default().trim().to_ascii_lowercase().as_str() {
        "" | "0" | "off" => Size::Off,
        "mini" | "small" => Size::Small,
        "large" | "big" => Size::Large,
        _ => Size::Medium,
    };
    let _ = TOGGLES.compare_exchange(UNREAD, start as u32, Ordering::AcqRel, Ordering::Acquire);
    TOGGLES.load(Ordering::Acquire)
}

/// The panel's size now.
pub fn size() -> Size {
    Size::of(toggles())
}

/// Whether F9 is held, as last seen.
static HELD: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// F9 seen held or not (by the title's input or by [`poll_key`]): a press shows the next size.
pub fn key(held: bool) {
    if HELD.swap(held, Ordering::AcqRel) != held && held {
        toggle();
    }
}

/// F9 read at each frame while the game's window has the focus: the title does not poll its
/// input at every moment (at the start, while it loads), and a press then was lost.
fn poll_key() {
    use windows::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;
    use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};
    let mut pid = 0u32;
    // SAFETY: plain queries of the foreground window and the key's state.
    let ours = unsafe {
        let window = GetForegroundWindow();
        !window.is_invalid() && GetWindowThreadProcessId(window, Some(&mut pid)) != 0 && pid == std::process::id()
    };
    if ours {
        // SAFETY: as above.
        key(unsafe { GetAsyncKeyState(0x78) } as u16 & 0x8000 != 0);
    }
}

/// The next size: small, medium, large, off, and small again.
pub fn toggle() {
    toggles();
    // Under the sampler's lock, so that a panel being made as it is hidden
    // is not shown after.
    let _sampler = sampler::lock();
    let now = Size::of(TOGGLES.fetch_add(1, Ordering::AcqRel).wrapping_add(1));
    if matches!(now, Size::Off | Size::Large) {
        super::hide_corner();
    }
    super::large::sized(now);
}

/// Shows the panel at `size` from now on (the settings menu): as F9 would after enough presses.
pub fn set_size(size: Size) {
    let t = toggles();
    let _sampler = sampler::lock();
    let ahead = (size as u32 + 4 - t % 4) % 4;
    if ahead == 0 {
        return;
    }
    TOGGLES.store(t + ahead, Ordering::Release);
    if matches!(size, Size::Off | Size::Large) {
        super::hide_corner();
    }
    super::large::sized(size);
}

/// Sessions of the panel so far: one more each time it shows after being
/// off, so that its history starts anew then but not from size to size.
fn session(t: u32) -> u32 {
    // Each round of four presses is one session; the start size counts
    // as the first round's.
    t / 4
}

/// Swap chain presents so far, on either path (the title's frames, and
/// frame generation's own with them).
static PRESENTS: AtomicU64 = AtomicU64::new(0);

/// A swap chain present was made.
pub(crate) fn presented() {
    PRESENTS.fetch_add(1, Ordering::Relaxed);
}

/// The frame line's figures of its last second, as f32 bits (NaN before
/// the first): the card's busy share in percent, and the megabytes of title
/// memory a frame copied.
static BUSY: AtomicU32 = AtomicU32::new(u32::MAX);
static COPIED: AtomicU32 = AtomicU32::new(u32::MAX);

/// The frame line's figures of the second just counted (`host`'s meter).
pub(crate) fn second(busy_percent: f64, copied_mb: f64) {
    BUSY.store((busy_percent as f32).to_bits(), Ordering::Relaxed);
    COPIED.store((copied_mb as f32).to_bits(), Ordering::Relaxed);
}

/// The host's per-frame times of its last second (the large panel's).
pub(crate) fn times(cpu_ms: f64, gpu_ms: f64, copy_ms: f64, back_ms: f64, sleep_ms: f64, present_ms: f64) {
    super::large::times(cpu_ms, gpu_ms, copy_ms, back_ms, sleep_ms, present_ms);
}

/// Megabytes of title memory a frame copied in the frame line's last second (0 before it).
pub(super) fn copied() -> f32 {
    let v = f32::from_bits(COPIED.load(Ordering::Relaxed));
    if v.is_finite() { v } else { 0.0 }
}

/// Frame generation now: frames shown for each of the title's (0: off), its name, whether it is
/// AMD's (one added to each), and whether Streamline presents the generated frames (our presents
/// then count only the title's).
pub(super) fn generation() -> (u32, &'static str, bool, bool) {
    if crate::slfg::live() {
        let n = crate::slfg::shown_per_frame();
        return if n > 1 { (n, "DLSS", false, true) } else { (0, "", false, true) };
    }
    match crate::dlssfg::running() {
        Some(g) => (crate::dlssfg::generated_each() + 1, g.name(), matches!(g, crate::dlssfg::Generator::Fsr | crate::dlssfg::Generator::Ditto), false),
        None => (0, "", false, false),
    }
}

pub(crate) use sampler::{frame, pools};

mod sampler {
    use std::collections::VecDeque;
    use std::sync::{Mutex, MutexGuard};
    use std::time::{Duration, Instant};

    use super::super::{Band, Panel, Row, Span, Tone};
    use crate::hostmem::{Place, Pool};
    use super::{BUSY, COPIED, Ordering, PRESENTS, Size, TOGGLES, session, toggles};

    /// The panel's width in characters. The graph has a bar for each three
    /// pixels of it before scaling ([`GRAPH`] frames).
    const COLUMNS: u16 = 30;
    const GRAPH: usize = COLUMNS as usize * 4;
    /// How often the panel is made anew.
    const REFRESH: Duration = Duration::from_millis(250);
    /// The frames the rate and the time are of: the last second's.
    const RATE_OVER_MS: f32 = 1000.0;
    /// The frames the lows and the longest frame are of: the last minute's.
    const LOWS_OVER_MS: f32 = 60_000.0;
    /// The lows have a figure from this many frames on.
    const LOWS_LEAST: usize = 100;
    /// The samples of the presents' count the presented rate is over (the
    /// last second's, at [`REFRESH`]).
    const PRESENT_SAMPLES: usize = 5;
    /// What the medium panel's graphs cover: the last 30 s, a bar for each
    /// [`REFRESH`].
    const GRAPH_OVER_MS: f32 = 30_000.0;
    const HISTORY: usize = (GRAPH_OVER_MS as u64 / REFRESH.as_millis() as u64) as usize;

    /// What the panel is made from, kept while it shows.
    pub(super) struct Sampler {
        /// The [`session`] it was started in: shown again, it starts anew.
        session: u32,
        last: Instant,
        /// The last frames' times, milliseconds, oldest first.
        times: VecDeque<f32>,
        /// The times of the last [`LOWS_OVER_MS`] of frames, oldest first,
        /// and their sum.
        minute: VecDeque<f32>,
        minute_ms: f32,
        refreshed: Option<Instant>,
        /// The presents' count at the last refreshes, oldest first.
        presents: VecDeque<(Instant, u64)>,
        /// The medium panel's graphs, a sample each [`REFRESH`], oldest
        /// first: the rate of the frames of that while, and its longest
        /// frame.
        rates: VecDeque<f32>,
        peaks: VecDeque<f32>,
        /// Frames since the last refresh: count, time and the longest.
        since: (u32, f32, f32),
    }

    static SAMPLER: Mutex<Option<Sampler>> = Mutex::new(None);

    pub(super) fn lock() -> MutexGuard<'static, Option<Sampler>> {
        SAMPLER.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// One of the title's frames reached the host's present (on either
    /// path).
    pub(crate) fn frame() {
        super::poll_key();
        if Size::of(toggles()) == Size::Off {
            return;
        }
        let mut held = lock();
        let t = TOGGLES.load(Ordering::Acquire);
        let size = Size::of(t);
        if size == Size::Off {
            return;
        }
        let now = Instant::now();
        if held.as_ref().is_none_or(|s| s.session != session(t)) {
            *held = Some(Sampler {
                session: session(t),
                last: now,
                times: VecDeque::with_capacity(GRAPH + 1),
                minute: VecDeque::new(),
                minute_ms: 0.0,
                refreshed: None,
                presents: VecDeque::with_capacity(PRESENT_SAMPLES + 1),
                rates: VecDeque::with_capacity(HISTORY + 1),
                peaks: VecDeque::with_capacity(HISTORY + 1),
                since: (0, 0.0, 0.0),
            });
        }
        let s = held.as_mut().expect("made above");
        if matches!(size, Size::Small | Size::Medium | Size::Large) {
            let ms = if s.refreshed.is_some() { now.duration_since(s.last).as_secs_f32() * 1000.0 } else { 0.0 };
            (s.last, s.refreshed) = (now, Some(now));
            let busy = f32::from_bits(BUSY.load(Ordering::Relaxed));
            super::super::large::frame(ms, PRESENTS.load(Ordering::Relaxed), if busy.is_finite() { busy } else { 0.0 }, size);
            return;
        }
        if s.refreshed.is_some() {
            let ms = now.duration_since(s.last).as_secs_f32() * 1000.0;
            s.times.push_back(ms);
            if s.times.len() > GRAPH {
                s.times.pop_front();
            }
            s.minute.push_back(ms);
            s.minute_ms += ms;
            while s.minute.len() > 1 && s.minute_ms - s.minute[0] >= LOWS_OVER_MS {
                s.minute_ms -= s.minute.pop_front().unwrap_or(0.0);
            }
            s.since = (s.since.0 + 1, s.since.1 + ms, s.since.2.max(ms));
        }
        s.last = now;
        if s.refreshed.is_some_and(|at| now.duration_since(at) < REFRESH) {
            return;
        }
        s.refreshed = Some(now);
        s.presents.push_back((now, PRESENTS.load(Ordering::Relaxed)));
        if s.presents.len() > PRESENT_SAMPLES {
            s.presents.pop_front();
        }
        let (n, ms, peak) = std::mem::replace(&mut s.since, (0, 0.0, 0.0));
        if n > 0 {
            s.rates.push_back(n as f32 * 1000.0 / ms.max(0.001));
            s.peaks.push_back(peak);
            if s.rates.len() > HISTORY {
                s.rates.pop_front();
                s.peaks.pop_front();
            }
        }
        let panel = match size {
            Size::Small => s.small(),
            _ => s.panel(true),
        };
        super::super::show_in_corner(panel);
    }

    /// The `share`th quantile of `v` (none if it is empty).
    fn quantile(v: &VecDeque<f32>, share: f32) -> Option<f32> {
        let mut sorted: Vec<f32> = v.iter().copied().collect();
        sorted.sort_by(f32::total_cmp);
        let i = ((sorted.len() as f32 - 1.0) * share).round().max(0.0) as usize;
        sorted.get(i).copied()
    }

    /// `v`'s last [`GRAPH`] samples as bars (the newest against the right),
    /// each its height on a scale of `top`, and its tone.
    fn bars(v: &VecDeque<f32>, top: f32, tone: impl Fn(f32) -> Tone) -> Vec<(u8, Tone)> {
        v.iter()
            .skip(v.len().saturating_sub(GRAPH))
            .map(|&x| ((x / top * 255.0).clamp(1.0, 255.0) as u8, tone(x)))
            .collect()
    }

    fn span(column: u16, text: impl Into<String>, tone: Tone) -> Span {
        Span {
            column,
            text: text.into(),
            tone,
        }
    }

    /// A span that ends at the panel's right edge.
    fn right(text: impl Into<String>, tone: Tone) -> Span {
        let text = text.into();
        span(COLUMNS.saturating_sub(larp_core::i18n::display_width(&text) as u16), text, tone)
    }

    /// A row of a label at the left and its value at the right.
    fn line(label: &str, value: impl Into<String>, tone: Tone) -> Row {
        Row {
            band: Band::Plain,
            spans: vec![span(0, label, Tone::Dim), right(value, tone)],
        }
    }

    /// A frame time as the rate it makes and itself, in the columns every
    /// such row shares: "<rate> fps  <time> ms", the time with a decimal
    /// under 100 ms.
    fn rate_and_time(ms: f32) -> String {
        let time = if ms < 99.95 { format!("{ms:.1}") } else { format!("{ms:.0}") };
        format!("{:>3.0} fps {time:>6} ms", 1000.0 / ms.max(0.001))
    }

    fn gb(bytes: u64) -> f64 {
        bytes as f64 / f64::from(1u32 << 30)
    }

    /// A size as the pools' rows give it: GB with a decimal from 1 GB on,
    /// else MB.
    fn size(bytes: u64) -> String {
        if bytes >= 1 << 30 { format!("{:.1} GB", gb(bytes)) } else { format!("{} MB", bytes >> 20) }
    }

    /// A pool's colour, distinct from the others' on the panel's dark
    /// ground.
    fn colour(pool: Pool) -> [u8; 3] {
        match pool {
            Pool::Streamed => [86, 156, 255],
            Pool::Textures => [255, 146, 72],
            Pool::Copies => [96, 206, 124],
            Pool::FedHeap => [236, 206, 76],
            Pool::Geometry => [184, 124, 255],
            Pool::RayTracing => [255, 98, 124],
            Pool::Bind => [80, 214, 214],
            Pool::FrameGen => [244, 124, 206],
            Pool::Sharpen => [140, 232, 176],
            Pool::Upload => [168, 196, 92],
            Pool::ReadBack => [204, 164, 126],
            Pool::Diagnostics => [164, 164, 196],
            Pool::AliasPool => [226, 232, 120],
        }
    }

    /// The rate frame generation presents at, in the head.
    const GENERATED: [u8; 3] = [132, 204, 148];

    /// The free space of the layer's heaps, what is under [`ROW_LEAST`]
    /// together, and the card's memory no pool names.
    const FREE: [u8; 3] = [112, 132, 162];
    const OTHER: [u8; 3] = [136, 140, 150];
    const UNNAMED: [u8; 3] = [84, 92, 110];

    /// A pool with less than this on the card has no row of its own.
    const ROW_LEAST: u64 = 64 << 20;

    /// The card's memory by the layer's pools, under the `VRAM` row: a bar
    /// of the pools and the free space of the layer's heaps stacked,
    /// largest first, and the memory no pool names after them, on a scale
    /// whose whole width is the larger of `budget` and `used` (or of what
    /// the pools hold), with a mark at the budget; then, largest first, a
    /// row for each of these of [`ROW_LEAST`] or more, its name in its
    /// colour and its size, with a bar of its share of the same scale
    /// under it; the smaller ones, whatever they are, in one row.
    fn memory(rows: &mut Vec<Row>, budget: u64, used: u64) {
        let a = crate::hostmem::now();
        let mut parts: Vec<(&str, u64, [u8; 3])> =
            a.largest(Place::Card).into_iter().map(|(p, bytes)| (p.name(), bytes, colour(p))).collect();
        if a.free[Place::Card as usize] > 0 {
            parts.push((larp_core::i18n::text("perf.heaps_free"), a.free[Place::Card as usize], FREE));
        }
        parts.sort_by_key(|&(_, bytes, _)| std::cmp::Reverse(bytes));
        let named = a.total(Place::Card);
        let unnamed = used.saturating_sub(named);
        let scale = budget.max(used).max(named).max(1);
        let share = |bytes: u64| (u128::from(bytes) * u128::from(u16::MAX) / u128::from(scale)) as u16;
        let meter = |parts: Vec<(u16, [u8; 3])>, mark: Option<u16>, thick: u8| Row {
            band: Band::Meter { parts, mark, thick },
            spans: Vec::new(),
        };
        let stacked = parts.iter().map(|&(_, bytes, c)| (share(bytes), c)).chain([(share(unnamed), UNNAMED)]).collect();
        rows.push(meter(stacked, Some(share(budget)), 4));
        if unnamed > 0 {
            let at = parts.iter().position(|p| p.1 < unnamed).unwrap_or(parts.len());
            parts.insert(at, (larp_core::i18n::text("perf.unnamed_vram"), unnamed, UNNAMED));
        }
        let small: u64 = parts.iter().filter(|p| p.1 < ROW_LEAST).map(|p| p.1).sum();
        parts.retain(|p| p.1 >= ROW_LEAST);
        if small > 0 {
            parts.push((larp_core::i18n::text("perf.smaller_pools"), small, OTHER));
        }
        for (name, bytes, c) in parts {
            // The remainder's name in the panel's dim tone: its colour is
            // dimmer, as its bar's place is.
            let tone = if c == UNNAMED { Tone::Dim } else { Tone::Rgb(c) };
            let spans = vec![span(0, name, tone), right(size(bytes), Tone::Text)];
            rows.push(Row { band: Band::Plain, spans });
            rows.push(meter(vec![(share(bytes), c)], None, 2));
        }
    }

    /// The card's memory by the layer's pools for the medium panel, largest first, as
    /// [`memory`] lists them (name, bytes, colour), and the scale of their bars.
    pub(crate) fn pools(budget: u64, used: u64) -> (Vec<(String, u64, [u8; 3])>, u64) {
        let a = crate::hostmem::now();
        let mut parts: Vec<(String, u64, [u8; 3])> =
            a.largest(Place::Card).into_iter().map(|(p, bytes)| (p.name().to_owned(), bytes, colour(p))).collect();
        if a.free[Place::Card as usize] > 0 {
            parts.push((larp_core::i18n::text("perf.heaps_free").to_owned(), a.free[Place::Card as usize], FREE));
        }
        let named = a.total(Place::Card);
        let unnamed = used.saturating_sub(named);
        if unnamed > 0 {
            parts.push((larp_core::i18n::text("perf.unnamed_vram").to_owned(), unnamed, UNNAMED));
        }
        parts.sort_by_key(|p| std::cmp::Reverse(p.1));
        let small: u64 = parts.iter().filter(|p| p.1 < ROW_LEAST).map(|p| p.1).sum();
        parts.retain(|p| p.1 >= ROW_LEAST);
        if small > 0 {
            parts.push((larp_core::i18n::text("perf.smaller_pools").to_owned(), small, OTHER));
        }
        (parts, budget.max(used).max(named).max(1))
    }

    impl Sampler {
        /// The last second's frames: their count and time.
        fn second(&self) -> (u32, f32) {
            let (mut n, mut sum) = (0u32, 0.0f32);
            for &ms in self.times.iter().rev() {
                if sum >= RATE_OVER_MS {
                    break;
                }
                (n, sum) = (n + 1, sum + ms);
            }
            (n, sum)
        }

        /// The rate frame generation shows at, over the last second.
        fn shown(&self) -> Option<f64> {
            let (times, _, _, streamline) = super::generation();
            if streamline {
                // (Streamline presents the generated frames itself: the title's rate times them.)
                let (n, sum) = self.second();
                return (times > 1 && n > 0).then(|| f64::from(n) * 1000.0 / f64::from(sum) * f64::from(times));
            }
            match (self.presents.front(), self.presents.back()) {
                (Some(&(t0, c0)), Some(&(t1, c1))) if crate::dlssfg::generated_each() > 0 && t1 > t0 => {
                    Some((c1 - c0) as f64 / t1.duration_since(t0).as_secs_f64())
                }
                _ => None,
            }
        }

        /// The small panel: one line of the rate (and the rate shown with
        /// frame generation), the frame time and the last minute's 1 % low.
        fn small(&self) -> Panel {
            // "<rate> fps", then with frame generation "FG <shown>" in its colour, then the
            // frame time and the 1 % low unless hidden.
            let (n, sum) = self.second();
            let mut spans = Vec::new();
            let mut at = 0u16;
            let mut push = |spans: &mut Vec<Span>, text: String, tone: Tone| {
                let width = larp_core::i18n::display_width(&text) as u16;
                spans.push(span(at, text, tone));
                at += width + 2;
            };
            let rate = if n > 0 { format!("{:.0} fps", n as f32 * 1000.0 / sum) } else { "- fps".to_owned() };
            push(&mut spans, rate, Tone::Value);
            if let Some(shown) = self.shown() {
                push(&mut spans, format!("FG {shown:.0}"), Tone::Rgb(GENERATED));
            }
            if super::super::panels::shows(super::super::panels::Part::SmallDetail) {
                if n > 0 {
                    push(&mut spans, format!("{:.1} ms", sum / n as f32), Tone::Value);
                }
                if self.minute.len() >= LOWS_LEAST {
                    let mut slowest: Vec<f32> = self.minute.iter().copied().collect();
                    slowest.sort_by(|a, b| b.total_cmp(a));
                    let k = ((slowest.len() as f32 * 0.01).ceil() as usize).max(1);
                    let low = slowest[..k].iter().sum::<f32>() / k as f32;
                    push(&mut spans, format!("1%: {:.0}", 1000.0 / low.max(0.001)), Tone::Value);
                }
            }
            let columns = at.saturating_sub(2).max(1);
            Panel { columns, rows: vec![Row { band: Band::Plain, spans }] }
        }

        /// The medium panel's graphs of the last 30 s: the frame rate, each
        /// dip under three quarters of the usual rate marked; and the
        /// longest frame of each while, on a scale that follows the usual
        /// frame (so that one spike does not move it), each stutter (over
        /// twice the usual frame and 25 ms) marked.
        fn graphs(&self, rows: &mut Vec<Row>) {
            let (Some(usual_rate), Some(usual_peak)) = (quantile(&self.rates, 0.5), quantile(&self.peaks, 0.5)) else {
                return;
            };
            let rate_top = (quantile(&self.rates, 0.95).unwrap_or(usual_rate) * 1.2).max(30.0);
            let (lowest, highest) = self.rates.iter().fold((f32::MAX, 0.0f32), |(a, b), &r| (a.min(r), b.max(r)));
            rows.push(line("fps · 30 s", format!("{lowest:.0}-{highest:.0}"), Tone::Dim));
            rows.push(Row {
                band: Band::Bars(bars(&self.rates, rate_top, |r| if r < 0.75 * usual_rate { Tone::Fixed } else { Tone::Value })),
                spans: Vec::new(),
            });
            let ms_top = (usual_peak * 2.5).clamp(1000.0 / 30.0, 100.0);
            let stutters = self.peaks.iter().filter(|&&ms| ms > 2.0 * usual_peak && ms > 25.0).count();
            let longest = self.peaks.iter().copied().fold(0.0f32, f32::max);
            rows.push(line("ms · 30 s", format!("{stutters} >25 ms  max {longest:.0}"), Tone::Dim));
            rows.push(Row {
                band: Band::Bars(bars(&self.peaks, ms_top, |ms| {
                    if ms > 2.0 * usual_peak && ms > 25.0 { Tone::Fixed } else { Tone::Value }
                })),
                spans: Vec::new(),
            });
        }

        fn panel(&self, graphs: bool) -> Panel {
            // The title's frames: the last second's rate, large, and its
            // frame time; after the rate, in brackets, what the swap chain
            // was given while frame generation runs.
            let each = crate::dlssfg::generated_each();
            let shown = match (self.presents.front(), self.presents.back()) {
                (Some(&(t0, c0)), Some(&(t1, c1))) if each > 0 && t1 > t0 => {
                    Some((c1 - c0) as f64 / t1.duration_since(t0).as_secs_f64())
                }
                _ => None,
            };
            let (mut n, mut sum) = (0u32, 0.0f32);
            for &ms in self.times.iter().rev() {
                if sum >= RATE_OVER_MS {
                    break;
                }
                (n, sum) = (n + 1, sum + ms);
            }
            let longest = self.times.iter().copied().fold(0.0f32, f32::max);
            let mut head = Vec::new();
            if n > 0 {
                let rate = format!("{:.0}", n as f32 * 1000.0 / sum);
                let mut after = rate.chars().count() as u16 * 2 + 1;
                head.push(span(0, rate, Tone::Heading));
                if let Some(shown) = shown {
                    let shown = format!("({shown:.0})");
                    let width = shown.chars().count() as u16;
                    head.push(span(after, shown, Tone::Rgb(GENERATED)));
                    after += width + 1;
                }
                head.push(span(after, "fps", Tone::Dim));
                head.push(right(format!("{:.1} ms", sum / n as f32), Tone::Value));
            } else {
                head.push(span(0, "-", Tone::Dim));
                head.push(span(3, "fps", Tone::Dim));
            }
            let mut rows = vec![Row { band: Band::Head, spans: head }];
            // The frames' times, a bar each, the top of the graph the
            // longest (at least 33.3 ms, a frame at 30 fps); one more than
            // half again as long as the median is a hitch.
            let mut sorted: Vec<f32> = self.times.iter().copied().collect();
            sorted.sort_by(f32::total_cmp);
            let median = sorted.get(sorted.len() / 2).copied().unwrap_or(0.0);
            let top = longest.max(1000.0 / 30.0);
            let bars = self
                .times
                .iter()
                .map(|&ms| {
                    let tone = if ms > 1.5 * median { Tone::Fixed } else { Tone::Value };
                    ((ms / top * 255.0).clamp(0.0, 255.0) as u8, tone)
                })
                .collect();
            rows.push(Row {
                band: Band::Bars(bars),
                spans: Vec::new(),
            });
            // The last minute's frames: the slowest hundredth and the
            // slowest thousandth of them, each as the mean of those
            // frames' times (at least one frame), and the longest.
            let mut slowest: Vec<f32> = self.minute.iter().copied().collect();
            slowest.sort_by(|a, b| b.total_cmp(a));
            let low = |share: f32| {
                let k = ((slowest.len() as f32 * share).ceil() as usize).max(1);
                slowest[..k].iter().sum::<f32>() / k as f32
            };
            if slowest.len() >= LOWS_LEAST {
                rows.push(line(larp_core::i18n::text("perf.1pct_low"), rate_and_time(low(0.01)), Tone::Value));
                rows.push(line(larp_core::i18n::text("perf.01pct_low"), rate_and_time(low(0.001)), Tone::Value));
                rows.push(line(larp_core::i18n::text("perf.longest"), rate_and_time(slowest[0]), Tone::Dim));
            } else {
                for key in ["perf.1pct_low", "perf.01pct_low", "perf.longest"] {
                    rows.push(line(larp_core::i18n::text(key), "-", Tone::Dim));
                }
            }
            // The card's last second, from the frame line.
            let [busy, copied] = [&BUSY, &COPIED].map(|v| f32::from_bits(v.load(Ordering::Relaxed)));
            if !busy.is_nan() {
                rows.push(line("GPU", format!("{busy:.0}%  {copied:.0} MB/frame"), Tone::Value));
            }
            // Memory: the process's private memory in the PC's physical
            // memory (`crate::host::private_resident`); the card's own memory in
            // use, the target the layer aims to stay under
            // (`crate::cardmem`) and the budget, then that memory by the
            // layer's pools ([`memory`]); and the PC's memory shared with
            // the card once it is used.
            rows.push(line("RAM", format!("{:.1} GB", gb(crate::host::private_resident())), Tone::Value));
            if let Some(g) = crate::host::host().and_then(|h| h.video_memory_groups()) {
                let over = |group: [u64; 4]| if group[1] > group[0] { Tone::Fixed } else { Tone::Value };
                let target = crate::cardmem::figures().map_or(g[0][0], |f| f.target());
                rows.push(line("VRAM", format!("{:.1} / {:.1} / {:.1} GB", gb(g[0][1]), gb(target), gb(g[0][0])), over(g[0])));
                memory(&mut rows, g[0][0], g[0][1]);
                if g[1][1] >= 1 << 29 {
                    rows.push(line(
                        larp_core::i18n::text("perf.shared"),
                        format!("{:.1} / {:.1} GB", gb(g[1][1]), gb(g[1][0])),
                        over(g[1]),
                    ));
                }
            }
            // Host pipelines made and loaded so far; and, while any is being
            // made, those being made now and those queued behind them (the
            // queue's count holds both).
            let [made, loaded, making, waiting] = crate::pipeline::host_counts();
            rows.push(line(larp_core::i18n::text("perf.pipelines"), format!("{}", made + loaded), Tone::Value));
            if waiting > 0 {
                let queued = waiting.saturating_sub(making);
                rows.push(line(
                    larp_core::i18n::text("perf.compiling"),
                    larp_core::i18n::format("perf.compiling_detail", &[&making, &queued]),
                    Tone::Fixed,
                ));
            }
            if graphs {
                self.graphs(&mut rows);
            }
            Panel { columns: COLUMNS, rows }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        /// The small and the medium panel from made-up frames, written where
        /// `LARP_PANEL_PICTURES` says.
        #[test]
        fn pictures() {
            let Some(dir) = std::env::var_os("LARP_PANEL_PICTURES") else {
                return;
            };
            let now = Instant::now();
            let mut s = Sampler {
                session: 0,
                last: now,
                times: VecDeque::new(),
                minute: VecDeque::new(),
                minute_ms: 0.0,
                refreshed: Some(now),
                presents: VecDeque::from([(now - Duration::from_secs(1), 0), (now, 60)]),
                rates: VecDeque::new(),
                peaks: VecDeque::new(),
                since: (0, 0.0, 0.0),
            };
            for i in 0..4000u32 {
                let ms = 16.0
                    + ((i % 37) as f32 * 0.17).sin() * 2.0
                    + if i % 400 == 0 { 40.0 } else { 0.0 };
                s.times.push_back(ms);
                if s.times.len() > GRAPH {
                    s.times.pop_front();
                }
                s.minute.push_back(ms);
                s.minute_ms += ms;
            }
            for i in 0..HISTORY {
                s.rates
                    .push_back(60.0 - (i % 9) as f32 - if i % 40 == 7 { 25.0 } else { 0.0 });
                s.peaks
                    .push_back(17.5 + (i % 5) as f32 + if i % 40 == 7 { 40.0 } else { 0.0 });
            }
            for (name, panel) in [("pequeno-texto", s.small())] {
                let p = super::super::super::raster(&panel, super::super::super::Look::corner(1.5));
                let mut out = format!(
                    "P6 {} {} 255
",
                    p.width, p.height
                )
                .into_bytes();
                out.extend(p.pixels.iter().flatten());
                std::fs::write(std::path::Path::new(&dir).join(format!("{name}.ppm")), out)
                    .expect("written");
            }
        }
    }
}
