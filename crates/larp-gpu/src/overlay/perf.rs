//! The performance panels: F9 (`larp_hle`'s gameinput) goes through its sizes, small (one line in
//! a corner of the output: the frame rate, the frame time and the 1 % low), medium (in the corner:
//! the frame rate and its lows, the picture, the card, the processor and the memory, graphs of the
//! last 30 s), large (a bar along the top of the output and one along the bottom) and off. Shown
//! from the start with `LARP_PERF_OVERLAY` (`mini` or `small`, `1` or `medium`, `large` or `big`;
//! off with `0`, `off` or nothing). The settings menu, in the middle, shows beside it.
//!
//! Hidden, a present reads one atomic here (and, at most every 50 ms, F9: [`poll_key`]). Shown, each of
//! the title's frames at the host's present is noted by [`super::painted`], which paints the panel on
//! a thread of its own from counts kept elsewhere: atomics, the frame line's per-second figures
//! ([`second`]) and the system's queries.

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

/// Whether a panel shows (F9 on): the host's timings kept only for the panels are taken then.
pub(crate) fn on() -> bool {
    size() != Size::Off
}

/// Whether F9 is held, as last seen.
static HELD: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// F9 seen held or not (by the title's input or by [`poll_key`]): a press shows the next size.
pub fn key(held: bool) {
    seen(held, "input");
}

/// The least time between two presses: the title's input and [`poll_key`] read the key apart, and
/// one press seen by one as held and by the other as let go between must not count twice.
const PRESS_APART_MS: u64 = 250;

/// [`key`], saying who saw it.
fn seen(held: bool, by: &str) {
    if HELD.swap(held, Ordering::AcqRel) == held || !held {
        return;
    }
    static LAST: AtomicU64 = AtomicU64::new(0);
    let now = since_start_ms();
    let last = LAST.load(Ordering::Relaxed);
    if last != 0 && now.saturating_sub(last) < PRESS_APART_MS {
        tracing::debug!("panel: F9 seen again by the {by} {} ms after the last press; not counted", now - last);
        return;
    }
    LAST.store(now, Ordering::Relaxed);
    toggle();
    tracing::debug!("panel: F9 (seen by the {by}) -> {:?}", size());
}

/// Milliseconds since the first call (never 0).
fn since_start_ms() -> u64 {
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    START.get_or_init(std::time::Instant::now).elapsed().as_millis() as u64 + 1
}

/// Starts, once, a small thread reading F9 every [`POLL_EVERY_MS`] while the game's window has the
/// focus: the title does not poll its input at every moment (at the start, while it loads its
/// pipelines), and its presents may then be far apart too, so a press read only there was lost.
/// (A press is held for longer than that; the queries are two system calls.)
fn poll_key() {
    static STARTED: std::sync::Once = std::sync::Once::new();
    STARTED.call_once(|| {
        let _ = std::thread::Builder::new().name("larp-panel-key".into()).spawn(|| loop {
            std::thread::sleep(std::time::Duration::from_millis(POLL_EVERY_MS));
            read_key();
        });
    });
}

/// F9 read once, if the game's window has the focus.
fn read_key() {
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
        seen(unsafe { GetAsyncKeyState(0x78) } as u16 & 0x8000 != 0, "poll");
    }
}

/// The time between two readings of F9 by [`poll_key`].
const POLL_EVERY_MS: u64 = 50;

/// The next size: small, medium, large, off, and small again.
pub fn toggle() {
    toggles();
    let now = Size::of(TOGGLES.fetch_add(1, Ordering::AcqRel).wrapping_add(1));
    if matches!(now, Size::Off | Size::Large) {
        super::hide_corner();
    }
    super::painted::sized(now);
}

/// Shows the panel at `size` from now on (the settings menu): as F9 would after enough presses.
pub fn set_size(size: Size) {
    let t = toggles();
    let ahead = (size as u32 + 4 - t % 4) % 4;
    if ahead == 0 {
        return;
    }
    TOGGLES.store(t + ahead, Ordering::Release);
    if matches!(size, Size::Off | Size::Large) {
        super::hide_corner();
    }
    super::painted::sized(size);
}

/// Swap chain presents so far, on either path (the title's frames, and
/// frame generation's own with them).
static PRESENTS: AtomicU64 = AtomicU64::new(0);

/// A swap chain present was made.
pub(crate) fn presented() {
    PRESENTS.fetch_add(1, Ordering::Relaxed);
}

/// The frame line's figures of its last second, as f32 bits (NaN before
/// the first): the card's busy share in percent (NaN too while it is not
/// known), and the megabytes of title memory a frame copied.
static BUSY: AtomicU32 = AtomicU32::new(u32::MAX);
static COPIED: AtomicU32 = AtomicU32::new(u32::MAX);

/// The frame line's figures of the second just counted (`host`'s meter).
pub(crate) fn second(busy_percent: Option<f64>, copied_mb: f64) {
    BUSY.store(
        (busy_percent.unwrap_or(f64::NAN) as f32).to_bits(),
        Ordering::Relaxed,
    );
    COPIED.store((copied_mb as f32).to_bits(), Ordering::Relaxed);
}

/// The host's per-frame times of its last second (the medium panel's).
pub(crate) fn times(cpu_ms: f64, gpu_ms: f64, copy_ms: f64, back_ms: f64, sleep_ms: f64, present_ms: f64) {
    super::painted::times(cpu_ms, gpu_ms, copy_ms, back_ms, sleep_ms, present_ms);
}

/// The draws and dispatches a frame dropped in the host's last second (the panels').
pub(crate) fn dropped(per_frame: f64) {
    super::painted::dropped(per_frame);
}

/// Frame times (ms) for the 1% low, 0.1% low, and longest frame. Both F9
/// panels use the mean duration of the slowest fraction of title frames.
pub(super) fn frame_lows(times: impl ExactSizeIterator<Item = f32>) -> Option<[f32; 3]> {
    let count = times.len();
    if count < 100 {
        return None;
    }
    let mut samples: Vec<_> = times.collect();
    let one = count.div_ceil(100);
    let tenth = count.div_ceil(1000);
    let descending = |a: &f32, b: &f32| b.total_cmp(a);
    samples.select_nth_unstable_by(one - 1, descending);
    let tail = &mut samples[..one];
    tail.sort_unstable_by(descending);
    Some([tail.iter().sum::<f32>() / one as f32, tail[..tenth].iter().sum::<f32>() / tenth as f32, tail[0]])
}

#[cfg(test)]
#[test]
fn frame_lows_match_the_sorted_tail_across_cutoffs_and_ties() {
    for n in [0usize, 99, 100, 101, 200, 999, 1000, 1001, 3600] {
        let mut times: Vec<_> = (0..n).map(|i| (i * 37 % 53 + 5) as f32).collect();
        let got = frame_lows(times.iter().copied());
        if n < 100 {
            assert_eq!(got, None);
            continue;
        }
        times.sort_by(|a, b| b.total_cmp(a));
        let mean = |k: usize| times[..k].iter().sum::<f32>() / k as f32;
        assert_eq!(got, Some([mean(n.div_ceil(100)), mean(n.div_ceil(1000)), times[0]]));
    }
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

/// One of the title's frames reached the host's present (on either path).
pub(crate) fn frame() {
    poll_key();
    let size = size();
    if size == Size::Off {
        return;
    }
    let busy = f32::from_bits(BUSY.load(Ordering::Relaxed));
    // (NaN while the card's busy share is not known: the panels show a dash, not 0 %.)
    super::painted::frame(PRESENTS.load(Ordering::Relaxed), busy, size);
}

use crate::hostmem::{Place, Pool};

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

/// The free space of the layer's heaps, what is under [`ROW_LEAST`]
/// together, and the card's memory no pool names.
const FREE: [u8; 3] = [112, 132, 162];
const OTHER: [u8; 3] = [136, 140, 150];
const UNNAMED: [u8; 3] = [84, 92, 110];

/// A pool with less than this on the card has no row of its own.
const ROW_LEAST: u64 = 64 << 20;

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
    // A pool near the threshold must not make the list (and the panel's height) come and go at
    // every refresh: once it has a row it keeps it down to half the threshold, and the row of the
    // smaller ones, once shown, stays.
    static LISTED: std::sync::Mutex<(Vec<String>, bool)> = std::sync::Mutex::new((Vec::new(), false));
    let mut listed = LISTED.lock().unwrap_or_else(|e| e.into_inner());
    let has_row = |listed: &[String], p: &(String, u64, [u8; 3])| p.1 >= ROW_LEAST || (p.1 >= ROW_LEAST / 2 && listed.contains(&p.0));
    let small: u64 = parts.iter().filter(|p| !has_row(&listed.0, p)).map(|p| p.1).sum();
    parts.retain(|p| has_row(&listed.0, p));
    listed.0 = parts.iter().map(|p| p.0.clone()).collect();
    if small > 0 {
        listed.1 = true;
    }
    if listed.1 {
        parts.push((larp_core::i18n::text("perf.smaller_pools").to_owned(), small, OTHER));
    }
    (parts, budget.max(used).max(named).max(1))
}
