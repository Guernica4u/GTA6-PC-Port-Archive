// Ported from the author's own panel (crates/darner-gpu/src/host/hud.rs, their Darner branch).
#![allow(dead_code)]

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
    pub(super) draws_avg: u64,
    /// Draws a frame recorded but not run (no host pipeline for their shaders yet).
    pub(super) skipped: u64,
    pub(super) width: u32,
    pub(super) height: u32,
    pub(super) gpu_name: String,
    // Byte counts. A failed query is distinct from a measured zero.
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
    pub(super) fps_avg: f64,
    pub(super) p95_ms: f32,
    pub(super) p99_ms: f32,
    /// The mean of the slowest thousandth of the last minute's frame times.
    pub(super) p999_ms: f32,
    /// The frame time 0.01 % of the session's frames are over (the 0.01 % low's).
    pub(super) p9999_ms: f32,
    /// Frames over 100 ms in the last minute.
    pub(super) stalls: usize,
    /// The scene's size and the DLSS mode ("" without DLSS).
    pub(super) dlss: String,
    /// What upscales the picture, with its mode where known.
    pub(super) upscaler: String,
    /// The card's and the processor's sensors.
    pub(super) hw: sensors::Reading,
    /// Since the panel was opened: the last 30 s of frame times, the share at or under
    /// 33.3 ms, the longest frame, and how long it has been open.
    pub(super) hist30: Vec<f32>,
    /// For each of those frames, whether it was counted as a severe stutter when it came
    /// (the graph's red is exactly what the counter counted).
    pub(super) hist30_red: Vec<bool>,
    /// When each graph frame ended, on the graph's clock (ms), and that clock now.
    pub(super) hist30_at: Vec<f64>,
    pub(super) graph_ms: f64,
    /// For each graph frame, whether it counts (not the settling after a load), and
    /// whether any frame counts yet (until then the figures show "--").
    pub(super) hist30_counted: Vec<bool>,
    /// The frame rates of the last 30 s for the top graph, one point each `RATE_STEP_MS`
    /// (oldest first, ending now): the title's, the screen's (generated frames included) and
    /// whether the frames count and how bad it was (0 normal, 1 slow, 2 a counted stutter: then
    /// the rates are the slowest frame's); `None` where there is no frame.
    pub(super) rate30: Vec<Option<(f32, f32, bool, u8)>>,
    pub(super) counted: bool,
    pub(super) on_target: f32,
    /// The same for 60 fps (the 30 fps one is `on_target`).
    pub(super) on_target60: f32,
    /// How much the frame times of the 30 s vary (standard deviation, ms), and the target.
    pub(super) pacing_ms: f32,
    pub(super) worst_session: f32,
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

/// The screen's rate from the title's, the frames DLSS Frame
/// Generation says were presented in `seconds` (0 times: it is off), and
/// whether AMD's adds one to each: the frames shown for each rendered one,
/// whether it is AMD's, and frames a second.
fn screen_rate(
    title_frames: u64,
    shown_frames: u64,
    seconds: f64,
    dlss_times: u32,
    amd_on: bool,
) -> ((u32, bool), f64) {
    let title = title_frames as f64 / seconds.max(0.001);
    if amd_on {
        // (AMD's does not say what it presented: one added to each.)
        return ((2, true), 2.0 * title);
    }
    if dlss_times > 1 && shown_frames > 0 {
        return (
            (dlss_times, false),
            shown_frames as f64 / seconds.max(0.001),
        );
    }
    ((0, false), title)
}

// The bars' palette.

/// The reference picture's size: every place below is taken from it and scaled to the
/// buffer's width.
const REF_W: f32 = 1672.0;
/// The bars' rows in the reference: the top one, and the bottom one's first.
const REF_TOP_H: f32 = 168.0;
/// The new column (after the frame rate) and the rest, in the reference's pixels.
const SIDE_AT: f32 = 238.0;
const REST_AT: f32 = 498.0;
/// The last column (the frame now and the session's percentiles), in the reference's pixels.
const END_AT: f32 = 1640.0;
/// The column of the picture and the draws (after the time on target), its width.
const INFO_W: f32 = 225.0;
const REF_BOT_Y: f32 = 668.0;
const REF_BOT_H: f32 = 921.0 - 668.0;

pub(super) const O_WHITE: [u8; 3] = [255, 255, 255];
pub(super) const O_SOFT: [u8; 3] = [251, 243, 237];
/// Labels, beside their white figures.
pub(super) const O_LABEL: [u8; 3] = [213, 162, 212];
/// A small note beside a title.
pub(super) const O_SOFT_NOTE: [u8; 3] = [251, 243, 237];
/// Something switched off.
pub(super) const O_OFF: [u8; 3] = [184, 156, 192];
pub(super) const O_CYAN: [u8; 3] = [253, 116, 175];
pub(super) const O_AMBER: [u8; 3] = [242, 181, 64];
pub(super) const O_RED: [u8; 3] = [232, 70, 58];

/// The panel's two scales on a picture of that size, from the reference's pixels: across
/// (the columns and graphs always take the whole width) and down (letters and heights). Up to
/// 16:9 both are the same; on a wider picture the one down is that of the 16:9 picture of its
/// height, so that the bars never cover more than half of it, and the letters keep their shape.
pub(super) fn panel_scale(width: u32, height: u32) -> (f32, f32) {
    panel_scale_at(width, height, super::super::panels::scale())
}

/// [`panel_scale`] at a chosen menu scale (one read of it, for the figures of a painting).
pub(super) fn panel_scale_at(width: u32, height: u32, menu: f32) -> (f32, f32) {
    let across = width as f32 / REF_W;
    (
        across,
        across.min(height as f32 * 16.0 / 9.0 / REF_W) * COMPACT * menu,
    )
}

/// How much lower than the reference the bars are (their letters and rows with them).
const COMPACT: f32 = 0.72;

/// The heights in buffer rows of the two bars on a picture of that size.
pub(super) fn overlay_heights(width: u32, height: u32) -> (u32, u32) {
    overlay_heights_at(width, height, super::super::panels::scale())
}

/// [`overlay_heights`] at a chosen menu scale.
pub(super) fn overlay_heights_at(width: u32, height: u32, menu: f32) -> (u32, u32) {
    let (_, k) = panel_scale_at(width, height, menu);
    (
        (REF_TOP_H * k).round() as u32,
        (REF_BOT_H * k).round() as u32,
    )
}

fn short_model(name: &str) -> String {
    let mut n = name.to_owned();
    for (cut, with) in [
        ("(R)", ""),
        ("(TM)", ""),
        ("NVIDIA ", ""),
        ("GeForce ", ""),
        (" GPU", ""),
        ("Intel ", ""),
        (" Processor", ""),
    ] {
        n = n.replace(cut, with);
    }
    n.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn title_case(s: &str) -> String {
    let lower = s.to_ascii_lowercase();
    let mut c = lower.chars();
    c.next()
        .map(|f| f.to_ascii_uppercase().to_string() + c.as_str())
        .unwrap_or_default()
}

/// The upscaler as the panel names it: DLSS with its mode when DLSS serves (`dlss`, its mode),
/// else the title's own FSR.
pub(super) fn upscaler_label(dlss: Option<String>) -> String {
    match dlss {
        None => "FSR".to_owned(),
        Some(mode) if mode.eq_ignore_ascii_case("dlaa") => "DLAA".to_owned(),
        Some(mode) => format!("DLSS {}", title_case(&mode)).trim_end().to_owned(),
    }
}

/// How dark the light black ground of the thread and memory bars is (0 to 1).
const BAR_SHADE: f32 = 0.35;

/// Which of the boxes (left, middle, right), `tall` high and in order of preference, can be
/// shown: each one that keeps `apart` from those already taken.
fn clear_of_each_other(boxes: &[[f32; 3]], tall: f32, apart: f32) -> Vec<bool> {
    let mut taken: Vec<[f32; 3]> = Vec::new();
    boxes
        .iter()
        .map(|b| {
            let free = taken.iter().all(|t| {
                b[0] >= t[2] + apart || t[0] >= b[2] + apart || (b[1] - t[1]).abs() >= tall
            });
            if free {
                taken.push(*b);
            }
            free
        })
        .collect()
}

/// The tops the frame-time graph's scale may take (ms): its lines are 16.7 ms apart.
const SCALE_TOPS: [f32; 3] = [66.7, 83.3, 100.0];

/// The frame-time graph's top, from the usual frame of its window (as the frame-rate graph's
/// scale goes by the usual rate): the lowest of [`SCALE_TOPS`] with the usual frame no higher than
/// 55 % of the way up, the highest if none. A single long frame does not move it, and the usual
/// frame of 30 s moves slowly; 30 fps stays on the lowest with room to spare.
fn frame_scale(usual: f32) -> f32 {
    SCALE_TOPS
        .into_iter()
        .find(|&top| usual <= 0.55 * top)
        .unwrap_or(SCALE_TOPS[SCALE_TOPS.len() - 1])
}

/// What a changing figure's size is fitted to: `usual`, the widest value expected (all
/// eights), or the text itself with eights for its digits when it is longer; so that the size does
/// not jump as the digits change.
fn steady(text: &str, usual: &str) -> String {
    let eights: String = text
        .chars()
        .map(|c| if c.is_ascii_digit() { '8' } else { c })
        .collect();
    if eights.chars().count() > usual.chars().count() {
        eights
    } else {
        usual.to_owned()
    }
}

/// A duration as the panel writes it: milliseconds, seconds from one second on.
fn duration_text(ms: f32) -> String {
    if ms < 999.95 {
        format!("{ms:.1} ms")
    } else {
        format!("{:.1} s", ms / 1000.0)
    }
}

/// A bar's colour by how full it is (0 to 100), for memory and threads: calm enough for white
/// figures over it.
fn level_color(pct: f32) -> [u8; 3] {
    match pct {
        p if p >= 92.0 => [150, 62, 54],
        p if p >= 75.0 => [140, 108, 44],
        _ => [120, 64, 128],
    }
}

/// A temperature's colour: cyan while cool, amber when warm, red near the limit.
fn temperature_color(celsius: f32) -> [u8; 3] {
    match celsius {
        c if c >= 83.0 => O_RED,
        c if c >= 70.0 => O_AMBER,
        _ => O_CYAN,
    }
}

/// The columns (first, last) of a graph of `cols` columns over 30 s that a frame ending
/// at `at` and lasting `ms` takes, `now` being the graph's clock. Columns are steps of the clock
/// itself, so that a frame keeps its company while the graph moves left; `None` once it is out.
pub(super) fn frame_columns(at: f64, ms: f32, now: f64, cols: usize) -> Option<(usize, usize)> {
    let step = 30_000.0 / cols as f64;
    let newest = (now / step).floor();
    let column = |when: f64| cols as f64 - 1.0 - (newest - (when / step).floor());
    let (last, first) = (column(at), column(at - f64::from(ms).max(0.0)) + 1.0);
    (last >= 0.0 && last < cols as f64).then(|| (first.clamp(0.0, last) as usize, last as usize))
}

/// The top of the frame-rate graph, which starts at 0: the first of a few fixed ones well
/// over the middle rate of the normal points. The middle of 30 s moves slowly, so the scale holds
/// still while the rate rises and falls; a rate over the top is drawn at the top. Without any
/// rate, 60.
pub(super) fn rate_scale(rates: &[f32]) -> (f32, f32) {
    let mut sorted = rates.to_vec();
    sorted.sort_by(|a, b| a.total_cmp(b));
    let middle = sorted.get(sorted.len() / 2).copied().unwrap_or(0.0);
    let tops = [60.0, 90.0, 120.0, 180.0, 240.0, 360.0, 480.0, 720.0, 960.0];
    (
        0.0,
        tops.into_iter()
            .find(|&top| top >= middle * 1.4)
            .unwrap_or((middle * 1.4 / 480.0).ceil() * 480.0),
    )
}

/// A point of the top graph covers this much play time.
pub(super) const RATE_STEP_MS: f64 = 250.0;
const RATE_POINTS: usize = (30_000.0 / RATE_STEP_MS) as usize;

/// The top graph's points from the frames (when, ms, severe stutter, counted, frames
/// shown for it), `typical` being the usual frame time (0: not known yet). A point is slow when
/// its mean is 15 % over the typical frame, or one of its frames 40 % over it.
pub(super) fn rates(
    now: f64,
    typical: f32,
    frames: impl Iterator<Item = (f64, f32, bool, bool, u8)>,
) -> Vec<Option<(f32, f32, bool, u8)>> {
    // Per point: frames, frames shown, milliseconds, all counted, any stutter, the slowest frame.
    let mut sums = vec![(0u32, 0u32, 0.0f64, true, false, (0.0f32, 1u8)); RATE_POINTS];
    let newest = (now / RATE_STEP_MS).floor();
    for (at, ms, red, counted, shown) in frames {
        let age = (newest - (at / RATE_STEP_MS).floor()).max(0.0) as usize;
        if age < RATE_POINTS {
            let s = &mut sums[RATE_POINTS - 1 - age];
            let worst = if ms > s.5.0 { (ms, shown) } else { s.5 };
            *s = (
                s.0 + 1,
                s.1 + u32::from(shown),
                s.2 + f64::from(ms),
                s.3 && counted,
                s.4 || red,
                worst,
            );
        }
    }
    sums.into_iter()
        .map(|(n, shown, ms, counted, red, (worst, worst_shown))| {
            (ms > 0.0).then(|| {
                let slow = typical > 0.0
                    && (ms / f64::from(n) > 1.15 * f64::from(typical) || worst > 1.4 * typical);
                let level = if red { 2 } else { u8::from(counted && slow) };
                if level == 0 {
                    (
                        (f64::from(n) * 1000.0 / ms) as f32,
                        (f64::from(shown) * 1000.0 / ms) as f32,
                        counted,
                        level,
                    )
                } else {
                    (
                        1000.0 / worst,
                        f32::from(worst_shown) * 1000.0 / worst,
                        counted,
                        level,
                    )
                }
            })
        })
        .collect()
}

/// The panel as the user drew it (in English, the names in place of GPU / CPU / MEMORY,
/// RAM above VRAM): a picture `width` wide, the top bar's rows then the bottom bar's.
/// The largest size (up to `max`) at which `t` is at most `room` pixels wide.
fn fit_size(c: &super::canvas::Canvas, t: &str, weight: i32, room: f32, max: f32, k: f32) -> f32 {
    let mut size = max;
    while size > 8.0 && c.measure(size * k, weight, t) > room {
        size -= 0.5;
    }
    size
}

/// The size of a row's label and of its figure in the large panel's top bar (the same for both: their
/// capitals are as tall and they stand on one line).
const ROW: f32 = 17.0;

/// The size of the frame generation badge's letters (FG off, FG ×2).
const BADGE: f32 = 16.0;

pub(super) fn paint_overlay(
    s: &Snapshot,
    e: &super::medium::Extra,
    width: u32,
    height: u32,
) -> super::canvas::Canvas {
    use super::canvas::{Align, Canvas};
    // (`k` for letters and everything down; `kx` for where things go across.)
    let (kx, k) = panel_scale(width, height);
    let (top_h, bot_h) = overlay_heights(width, height);
    let mut c = Canvas::new(width, top_h + bot_h);
    c.k = k;
    // Positions in the reference's pixels; `by` is the bottom bar's offset in the picture.
    let x = |v: f32| v * kx;
    let _x_full = x;
    let y = |v: f32| v * k;
    let by = top_h as f32 - REF_BOT_Y * k;
    let line = 1.0f32.max(k.round());
    // Text: its middle at `mid` (the cell's top is about 0.6 of the size above it).
    let _text = |c: &mut Canvas,
                 px: f32,
                 mid: f32,
                 size: f32,
                 weight: i32,
                 color: [u8; 3],
                 align: Align,
                 t: &str| {
        c.text(
            x(px),
            mid - size * k * 0.62,
            size * k,
            weight,
            color,
            1.0,
            align,
            t,
        )
    };
    // The top bar: the columns shown (from the menu), each in its own room, the room shared out by
    // each one's usual width; letters smaller when they are many.
    use super::super::panels::{self, Part};
    let wanted: Vec<(Part, f32)> = [
        (Part::LargeFps, 208.0),
        (Part::LargeTime, 280.0),
        (Part::LargeInfo, 240.0),
        (Part::LargePicture, 320.0),
        (Part::LargeGpu, 265.0),
        (Part::LargeCpu, 336.0),
        (Part::LargeResponse, 195.0),
    ]
    .into_iter()
    .filter(|(p, _)| panels::shows(*p))
    .collect();
    let (from, to) = (30.0f32, END_AT);
    let whole: f32 = wanted.iter().map(|w| w.1).sum::<f32>().max(1.0);
    // (Each column at most a third wider than with all seven sharing the bar: with few, they
    // keep their figures by their labels, and the group sits in the middle.)
    let spread = ((to - from) / whole).min(1.15);
    // (Letters as drawn up to the usual six columns' room; smaller past it, never larger.)
    let kt = k * (1.25 * spread / ((to - from) / 1609.0)).min(1.15);
    let ty = |v: f32| y(19.0 + (v - 30.0) * (127.0 / 113.0));
    let tt = |c: &mut Canvas,
              px: f32,
              mid: f32,
              size: f32,
              weight: i32,
              color: [u8; 3],
              align: Align,
              t: &str| {
        c.text(
            x(px),
            mid - size * kt * 0.62,
            size * kt,
            weight,
            color,
            1.0,
            align,
            t,
        )
    };
    let fit = |c: &Canvas, t: &str, weight: i32, room: f32, max: f32| {
        fit_size(c, t, weight, room, max, kt)
    };
    let dash = |v: String| if s.counted { v } else { "--".to_owned() };
    let times = s.generation.0;
    let mut at = from + ((to - from) - whole * spread).max(0.0) / 2.0;
    let mut rooms = Vec::new();
    for (part, w) in &wanted {
        rooms.push((*part, at, at + w * spread));
        at += w * spread;
    }
    if !wanted.is_empty() {
        for (_, _, r) in rooms.iter().take(rooms.len() - 1) {
            c.rect(x(*r), y(9.0), line, y(140.0), O_WHITE, 0.32);
        }
        c.rect(x(30.0), y(160.0), x(END_AT - 30.0), line, O_WHITE, 0.45);
    }
    let low01 = if s.p999_ms > 0.0 {
        1000.0 / f64::from(s.p999_ms)
    } else {
        s.low1_fps
    };
    for (part, l0, r0) in rooms {
        let (l, r) = (l0 + 16.0, r0 - 14.0);
        match part {
            Part::LargeFps => {
                // The rate, large, with the generation's badge; the average; the lows; the session.
                let l = l0 + 25.0;
                let avg = dash(format!("{:.1}", s.fps_avg));
                let (badge, tint, figure) = if times == 0 {
                    (tr("panel.fg_off").to_owned(), O_OFF, O_WHITE)
                } else {
                    (format!("FG \u{00d7}{times}"), O_CYAN, O_CYAN)
                };
                let bw = c.measure(BADGE * kt, 700, tr("panel.fg_off")) / kx + 14.0;
                let bx = r - 2.5 - bw;
                let (shown, usual) = if times == 0 {
                    (format!("{:.1}", s.fps), "88.8")
                } else {
                    (format!("{:.0}", s.screen_fps), "888")
                };
                const UNIT: f32 = 0.62;
                let wide = |size: f32| {
                    (c.measure(size * kt, 700, &steady(&shown, usual))
                        + c.measure(size * UNIT * kt, 600, " FPS"))
                        / kx
                };
                let mut size = 40.0f32;
                while size > 20.0 && wide(size) > bx - l - 5.0 {
                    size -= 1.0;
                }
                tt(&mut c, l, y(22.0), size, 700, figure, Align::Left, &shown);
                let after = l + c.measure(size * kt, 700, &shown) / kx;
                tt(
                    &mut c,
                    after,
                    y(22.0 + 0.46 * size * (1.0 - UNIT)),
                    size * UNIT,
                    600,
                    figure,
                    Align::Left,
                    " FPS",
                );
                let baseline = y(22.0 + 0.46 * size + 0.7).round();
                let cap_top = (baseline - y(0.7 * size * UNIT)).round();
                // The badge's box is as tall as its letters need, on the rate's middle line.
                let box_h = (BADGE * 1.45 * kt).round();
                let box_mid = (cap_top + baseline) / 2.0;
                c.round_outline(
                    x(bx),
                    (box_mid - box_h / 2.0).round(),
                    x(bw),
                    box_h,
                    (3.0 * kt).max(3.0),
                    line,
                    tint,
                );
                let mid = box_mid - y(0.109 * BADGE);
                tt(
                    &mut c,
                    bx + bw / 2.0,
                    mid,
                    BADGE,
                    700,
                    tint,
                    Align::Center,
                    &badge,
                );
                let mut ax = l + 2.0;
                let parts: Vec<(String, bool)> = if times == 0 {
                    vec![(format!("{} ", tr("panel.average")), true), (avg, false)]
                } else {
                    vec![
                        (format!("{} ", tr("panel.base")), true),
                        (format!("{:.0}", s.fps), false),
                        (format!(" \u{00b7} {} ", tr("panel.avg")), true),
                        (avg, false),
                    ]
                };
                for (part, label) in parts {
                    let (weight, color) = if label {
                        (400, O_LABEL)
                    } else {
                        (600, O_WHITE)
                    };
                    tt(
                        &mut c,
                        ax,
                        ty(61.0),
                        ROW,
                        weight,
                        color,
                        Align::Left,
                        &part,
                    );
                    ax += c.measure(ROW * kt, weight, &part) / kx;
                }
                let low001 = if s.p9999_ms > 0.0 {
                    1000.0 / f64::from(s.p9999_ms)
                } else {
                    low01
                };
                for (at, label, low) in [
                    (84.0, tr("panel.low1"), s.low1_fps),
                    (102.0, tr("panel.low01"), low01),
                    (120.0, tr("panel.low001"), low001),
                ] {
                    tt(
                        &mut c,
                        l + 2.0,
                        ty(at),
                        ROW,
                        400,
                        O_LABEL,
                        Align::Left,
                        label,
                    );
                    tt(
                        &mut c,
                        r,
                        ty(at),
                        ROW,
                        600,
                        O_WHITE,
                        Align::Right,
                        &dash(format!("{low:.0}")),
                    );
                }
                c.rect(x(l + 2.0), ty(131.5), x(r - l - 2.0), line, O_WHITE, 0.24);
                let session = format!("{}:{:02}", s.session_s / 60, s.session_s % 60);
                tt(
                    &mut c,
                    l + 2.0,
                    ty(140.5),
                    ROW,
                    400,
                    O_LABEL,
                    Align::Left,
                    tr("panel.session"),
                );
                tt(
                    &mut c,
                    r,
                    ty(140.5),
                    ROW,
                    600,
                    O_WHITE,
                    Align::Right,
                    &session,
                );
            }
            Part::LargeTime => {
                // The time at 30 and 60 fps or better, severe stutters, the longest pause.
                let half = (r - l - 17.0) / 2.0;
                let heading = if times == 0 {
                    tr("panel.time_at_fps")
                } else {
                    tr("panel.time_at_base_fps")
                };
                let size = fit(&c, heading, 600, x(r - l) * 0.7, 22.0);
                tt(
                    &mut c,
                    l,
                    ty(30.0),
                    size,
                    600,
                    O_WHITE,
                    Align::Left,
                    heading,
                );
                tt(
                    &mut c,
                    r,
                    ty(31.5),
                    14.0,
                    400,
                    O_SOFT_NOTE,
                    Align::Right,
                    tr("panel.session"),
                );
                for (cx, label, share) in [
                    (l, "\u{2265}30", s.on_target),
                    (r - half, "\u{2265}60", s.on_target60),
                ] {
                    tt(&mut c, cx, ty(61.0), ROW, 400, O_SOFT, Align::Left, label);
                    let after = cx + c.measure(ROW * kt, 400, label) / kx + 9.0;
                    tt(
                        &mut c,
                        after,
                        ty(60.0),
                        26.0,
                        700,
                        O_CYAN,
                        Align::Left,
                        &dash(format!("{share:.0}%")),
                    );
                    c.rect(x(cx), ty(78.0), x(half), line, O_WHITE, 0.7);
                    if s.counted {
                        c.rect(
                            x(cx),
                            ty(77.0),
                            x(half) * share / 100.0,
                            line * 3.0,
                            O_CYAN,
                            1.0,
                        );
                    }
                }
                for (at, label, value) in [
                    (94.0, tr("panel.severe_stutters"), format!("{}", s.stalls)),
                    (
                        138.0,
                        tr("panel.longest_pause"),
                        dash(duration_text(s.worst_session)),
                    ),
                ] {
                    tt(&mut c, l, ty(at), ROW, 600, O_WHITE, Align::Left, label);
                    tt(&mut c, r, ty(at), ROW, 700, O_WHITE, Align::Right, &value);
                }
                tt(
                    &mut c,
                    l,
                    ty(115.0),
                    15.0,
                    400,
                    O_LABEL,
                    Align::Left,
                    tr("panel.stutter_rule"),
                );
            }
            Part::LargeInfo => {
                // The output's size, the upscaler and the draws.
                let res = format!("{} \u{00d7} {}", s.width, s.height);
                let size = fit(&c, &res, 700, x(r - l), 32.0) - 2.0;
                tt(&mut c, l, ty(30.0), size, 700, O_WHITE, Align::Left, &res);
                let api = format!("DX12 \u{00b7} {}", s.upscaler);
                let size = fit(&c, &api, 400, x(r - l), 17.0);
                tt(&mut c, l, ty(57.0), size, 400, O_SOFT, Align::Left, &api);
                let average = if s.draws_avg > 0 {
                    format!("{}", s.draws_avg)
                } else {
                    "--".to_owned()
                };
                for (at, label, value) in [
                    (84.0, tr("panel.draw_calls"), format!("{}", s.draws)),
                    (111.0, tr("panel.avg_draws"), average),
                    (138.0, tr("panel.dropped_calls"), format!("{}", s.skipped)),
                ] {
                    tt(&mut c, l, ty(at), ROW, 400, O_SOFT, Align::Left, label);
                    tt(&mut c, r, ty(at), ROW, 600, O_SOFT, Align::Right, &value);
                }
            }
            Part::LargePicture => {
                // The picture and the game, two to a row.
                let size = fit(&c, tr("panel.picture"), 600, x(r - l), 22.0);
                tt(
                    &mut c,
                    l,
                    ty(30.0),
                    size,
                    600,
                    O_WHITE,
                    Align::Left,
                    tr("panel.picture"),
                );
                if !e.build.is_empty() {
                    let size = fit(&c, &e.build, 400, x(r - l) * 0.55, 13.0);
                    tt(
                        &mut c,
                        r,
                        ty(31.5),
                        size,
                        400,
                        O_SOFT_NOTE,
                        Align::Right,
                        &e.build,
                    );
                }
                let lat = s.latency_ms();
                let items: [(&str, String, [u8; 3]); 8] = [
                    (
                        tr("panel.scene"),
                        e.scene.map_or(tr("panel.native").to_owned(), |(w, h)| {
                            format!("{w}\u{00d7}{h}")
                        }),
                        O_WHITE,
                    ),
                    (
                        tr("panel.upscaler"),
                        if s.upscaler.is_empty() {
                            tr("panel.off").to_owned()
                        } else {
                            s.upscaler.clone()
                        },
                        O_WHITE,
                    ),
                    (
                        "FG",
                        if e.generator.is_empty() {
                            tr("panel.off").to_owned()
                        } else {
                            format!("{} \u{00d7}{times}", e.generator)
                        },
                        if e.generator.is_empty() {
                            O_OFF
                        } else {
                            O_CYAN
                        },
                    ),
                    (
                        "Reflex",
                        match e.reflex {
                            Some(true) if s.gpu_known => format!("{lat:.0} ms"),
                            Some(true) => "On".to_owned(),
                            Some(false) => tr("panel.off").to_owned(),
                            None => "--".to_owned(),
                        },
                        O_WHITE,
                    ),
                    (
                        "HDR",
                        e.hdr_nits
                            .map_or(tr("panel.off").to_owned(), |n| format!("{n:.0} nits")),
                        O_WHITE,
                    ),
                    (
                        "RT",
                        if e.rays {
                            tr("panel.on")
                        } else {
                            tr("panel.off")
                        }
                        .to_owned(),
                        if e.rays { O_CYAN } else { O_OFF },
                    ),
                    (tr("panel.console"), e.console.replace("Xbox ", ""), O_WHITE),
                    (
                        tr("panel.shaders"),
                        match e.compiling {
                            Some((m, q)) => format!("{}", m + q),
                            None => tr("panel.ready").to_owned(),
                        },
                        if e.compiling.is_some() {
                            O_AMBER
                        } else {
                            O_OFF
                        },
                    ),
                ];
                let half = (r - l - 14.0) / 2.0;
                for (i, (label, value, tint)) in items.iter().enumerate() {
                    let at = [57.0, 84.0, 111.0, 138.0][i / 2];
                    let cl = if i % 2 == 0 { l } else { l + half + 14.0 };
                    let cr = cl + half;
                    let lw = c.measure(ROW * kt, 400, label) / kx;
                    tt(&mut c, cl, ty(at), ROW, 400, O_LABEL, Align::Left, label);
                    let size = fit(&c, value, 600, x(cr - cl - lw - 6.0), ROW);
                    tt(&mut c, cr, ty(at), size, 600, *tint, Align::Right, value);
                }
            }
            Part::LargeGpu | Part::LargeCpu => {
                let gpu = part == Part::LargeGpu;
                let h = &s.hw;
                let name = short_model(if gpu { &s.gpu_name } else { &s.cpu_name });
                c.face = super::canvas::Face::Names;
                let size = fit(&c, &name, 600, x(r - l), 22.0);
                tt(&mut c, l, ty(30.0), size, 600, O_WHITE, Align::Left, &name);
                c.face = super::canvas::Face::Plain;
                let rows = if gpu {
                    [
                        (
                            tr("panel.usage"),
                            if s.gpu_known { format!("{}%", s.gpu_pct) } else { "--".to_owned() },
                            O_WHITE,
                        ),
                        (
                            tr("panel.temp"),
                            h.temperature
                                .map_or("-- \u{00b0}C".to_owned(), |t| format!("{t} \u{00b0}C")),
                            h.temperature
                                .map_or(O_WHITE, |t| temperature_color(t as f32)),
                        ),
                        (
                            tr("panel.power"),
                            h.watts.map_or("-- W".to_owned(), |w| format!("{w} W")),
                            O_WHITE,
                        ),
                        (
                            tr("panel.clock"),
                            h.mhz.map_or("-- MHz".to_owned(), |m| format!("{m} MHz")),
                            O_WHITE,
                        ),
                    ]
                } else {
                    [
                        (tr("panel.usage"), format!("{:.0}%", s.cpu_pct), O_WHITE),
                        (
                            tr("panel.threads"),
                            format!("{}", s.cores_pct.len()),
                            O_WHITE,
                        ),
                        (tr("panel.game"), format!("{:.0}%", e.cpu_game_pct), O_WHITE),
                        (
                            tr("panel.clock"),
                            h.cpu_ghz
                                .map_or("-- GHz".to_owned(), |g| format!("{g:.2} GHz")),
                            O_WHITE,
                        ),
                    ]
                };
                for (at, (label, value, color)) in [52.0, 96.0, 118.0, 140.0].into_iter().zip(rows)
                {
                    let (size, weight) = (ROW, 600);
                    tt(&mut c, l, ty(at), ROW, 400, O_LABEL, Align::Left, label);
                    tt(&mut c, r, ty(at), size, weight, color, Align::Right, &value);
                }
                let bars = c.measure(ROW * kt, 400, tr("panel.usage")).max(c.measure(
                    ROW * kt,
                    400,
                    "VRAM",
                )) + 10.0 * kt;
                let share_room = c.measure(ROW * kt, 600, "100%") + 9.0 * kt;
                let bar_rows =
                    |at: f32| (ty(at - 6.0).round(), (ty(at + 10.0) - ty(at - 6.0)).round());
                let cores = s.cores_pct.len().min(64);
                if !gpu && cores > 0 {
                    let left = (x(l) + bars).round();
                    let right = (x(r) - share_room).round();
                    let (top, tall) = bar_rows(52.0);
                    let bottom = top + tall;
                    let gap = kt.round().max(1.0);
                    let step = (right - left + gap) / cores as f32;
                    for (i, &pct) in s.cores_pct.iter().take(cores).enumerate() {
                        let bx = left + (i as f32 * step).round();
                        let bw = (left + ((i + 1) as f32 * step).round() - gap - bx).max(1.0);
                        let fill = (pct.clamp(0.0, 100.0) / 100.0) * (bottom - top);
                        c.rect(bx, top, bw, tall, [0, 0, 0], BAR_SHADE);
                        c.rect(bx, bottom - fill, bw, fill, level_color(pct), 1.0);
                    }
                }
                let (label, pct, amount) = if gpu {
                    let (used, budget) = s.vram_local.unwrap_or((0, 0));
                    let cap = s.vram_dedicated.unwrap_or(budget);
                    let vp = if cap > 0 {
                        used as f64 / cap as f64 * 100.0
                    } else {
                        0.0
                    };
                    (
                        "VRAM",
                        vp as f32,
                        format!("{:.1} / {:.0} GB", gib(used), gib(cap)),
                    )
                } else {
                    let rp = if s.sys_ram_total_gb > 0.0 {
                        s.sys_ram_used_gb / s.sys_ram_total_gb * 100.0
                    } else {
                        0.0
                    };
                    (
                        "RAM",
                        rp as f32,
                        format!("{:.1} / {:.0} GB", s.sys_ram_used_gb, s.sys_ram_total_gb),
                    )
                };
                let at = 74.0;
                tt(&mut c, l, ty(at), ROW, 400, O_LABEL, Align::Left, label);
                let bl = (x(l) + bars).round();
                let br = (x(r) - share_room).round();
                let (bt, bh) = bar_rows(at);
                c.rect(bl, bt, br - bl, bh, [0, 0, 0], BAR_SHADE);
                c.rect(
                    bl,
                    bt,
                    (br - bl) * pct.clamp(0.0, 100.0) / 100.0,
                    bh,
                    level_color(pct),
                    1.0,
                );
                let size = fit(&c, &amount, 600, br - bl - 10.0 * kt, ROW);
                tt(
                    &mut c,
                    (bl + br) / 2.0 / kx,
                    ty(at),
                    size,
                    600,
                    O_WHITE,
                    Align::Center,
                    &amount,
                );
                tt(
                    &mut c,
                    r,
                    ty(at),
                    ROW,
                    600,
                    O_WHITE,
                    Align::Right,
                    &format!("{pct:.0}%"),
                );
            }
            Part::LargeResponse => {
                let size = fit(&c, tr("panel.response"), 600, x(r - l), 22.0);
                tt(
                    &mut c,
                    l,
                    ty(30.0),
                    size,
                    600,
                    O_WHITE,
                    Align::Left,
                    tr("panel.response"),
                );
                let lat = s.latency_ms();
                for (at, label, value) in [
                    (
                        57.0,
                        tr("panel.est_latency"),
                        if s.gpu_known { format!("{lat:.0} ms") } else { "--".to_owned() },
                    ),
                    (84.0, tr("panel.cpu_time"), format!("{:.1} ms", s.cpu_busy_ms())),
                    (
                        111.0,
                        tr("panel.gpu_time"),
                        if s.gpu_known { format!("{:.1} ms", s.gpu_busy_ms()) } else { "--".to_owned() },
                    ),
                ] {
                    tt(&mut c, l, ty(at), ROW, 400, O_LABEL, Align::Left, label);
                    tt(&mut c, r, ty(at), ROW, 600, O_WHITE, Align::Right, &value);
                }
                // What the figures show, not a guess from the card's use alone: the card when it
                // is busy, the CPU when preparing a frame takes about all of it, and neither (a
                // cap, the sync, a wait) otherwise.
                let limiter = if s.gpu_known && s.gpu_pct >= 90 {
                    "GPU"
                } else if s.submit_ms >= 0.85 * s.frame_ms && s.frame_ms > 0.0 {
                    "CPU"
                } else {
                    "-"
                };
                tt(
                    &mut c,
                    l,
                    ty(138.0),
                    ROW,
                    700,
                    O_AMBER,
                    Align::Left,
                    tr("panel.limited_by"),
                );
                tt(
                    &mut c,
                    r,
                    ty(138.0),
                    ROW,
                    700,
                    O_AMBER,
                    Align::Right,
                    limiter,
                );
            }
            _ => {}
        }
    }

    // The bottom bar's graphs only where both show: with one or none, `painted::strips` makes its
    // own (or none), and this bar would be painted for nothing.
    if panels::shows(Part::FpsGraph) && panels::shows(Part::FrameGraph) {
        bottom_graphs(&mut c, s, kx, k, by, false, 1.25);
    }
    c
}

/// Histogram steps for the time open: 0.1 ms each, up to 250 ms.

/// The typical frame of `frames`: half of their time is spent in frames no longer than it. By
/// time and not by count: the hundreds of very short frames at a load's edge would otherwise set it,
/// and every ordinary frame after them would pass for a stutter.
/// The bottom bar's two graphs (the frame rate's on the left, the frame times' on the right), with
/// places across scaled by `kx` and down by `k` from the bar's offset `by` (the large panel's
/// bottom bar, or the medium panel's graphs, cut in two).
#[allow(clippy::too_many_lines, unused_variables)]
pub(super) fn bottom_graphs(
    mut c: &mut super::canvas::Canvas,
    s: &Snapshot,
    kx: f32,
    k: f32,
    by: f32,
    split: bool,
    letters: f32,
) {
    use super::canvas::{Align, Canvas};
    let x = |v: f32| v * kx;
    let x_full = x;
    let y = |v: f32| v * k;
    let line = 1.0f32.max(k.round());
    let top_h = by + REF_BOT_Y * k;
    // (The letters a quarter larger than the layout's scale: they read at a glance.)
    let kt = k * letters;
    let text = |c: &mut Canvas,
                px: f32,
                mid: f32,
                size: f32,
                weight: i32,
                color: [u8; 3],
                align: Align,
                t: &str| {
        c.text(
            x(px),
            mid - size * kt * 0.62,
            size * kt,
            weight,
            color,
            1.0,
            align,
            t,
        )
    };
    let segs = [(595.0f32, 849.0f32), (849.0, 1107.0), (1448.0, 1640.0)];
    let start = REST_AT + INFO_W;
    let sq = (END_AT - start) / segs.iter().map(|&(a, b)| b - a).sum::<f32>();
    let width = move |i: usize| (segs[i].1 - segs[i].0) * sq;
    let squeeze = move |v: f32| {
        let mut at = start;
        for (i, &(a, b)) in segs.iter().enumerate() {
            if v >= a && v < b {
                return at + (v - a) * width(i) / (b - a);
            }
            at += width(i);
        }
        at
    };
    let low01 = if s.p999_ms > 0.0 {
        1000.0 / f64::from(s.p999_ms)
    } else {
        s.low1_fps
    };
    let dash = |v: String| if s.counted { v } else { "--".to_owned() };
    let times = s.generation.0;
    // The frame rate graph is in the bottom bar's left half (`off`: its rows in the top's units).
    let off = top_h as f32 / k - REF_BOT_Y;
    let (left, rightx, head, foot) = (90.0f32, 675.0f32, 735.0 + off, 887.0 + off);
    // The scale goes by the usual rate of the normal points (see `rate_scale`).
    let normal: Vec<f32> = s
        .rate30
        .iter()
        .flatten()
        .filter(|p| p.2 && p.3 == 0)
        .map(|p| if times == 0 { p.0 } else { p.1 })
        .collect();
    let (floor, roof) = rate_scale(&normal);
    let at_y = |v: f32| foot - ((v - floor) / (roof - floor)).clamp(0.0, 1.0) * (foot - head);
    // A faint grid: every 30 fps (15 on a short scale, 60 on a tall one), 60 a little stronger, and every
    // 5 s, as in the graph beside it.
    let step = match roof - floor {
        range if range > 180.0 => 60.0,
        range if range > 60.0 => 30.0,
        _ => 15.0,
    };
    let mut v = floor;
    while v <= roof + 0.5 {
        let alpha = if v == floor {
            0.45
        } else if v == 60.0 {
            0.4
        } else {
            0.16
        };
        c.rect(x(left), y(at_y(v)), x(rightx - left), line, O_WHITE, alpha);
        text(
            &mut c,
            left - 8.0,
            y(at_y(v)),
            13.0,
            400,
            O_SOFT,
            Align::Right,
            &format!("{v:.0}"),
        );
        v += step;
    }
    for i in 1..6 {
        let vx = left + (rightx - left) * i as f32 / 6.0;
        c.rect(x(vx), y(head), line, y(foot - head), O_WHITE, 0.12);
    }
    for (i, label) in [
        (0.0, "-30 s"),
        (2.0, "-20 s"),
        (4.0, "-10 s"),
        (6.0, tr("panel.now")),
    ] {
        let align = match i as u32 {
            0 => Align::Left,
            6 => Align::Right,
            _ => Align::Center,
        };
        let tx = left + (rightx - left) * i / 6.0;
        text(&mut c, tx, y(907.0 + off), 16.0, 400, O_SOFT, align, label);
    }
    c.rect(
        x(left),
        y(head - 4.0),
        line,
        y(foot - head + 4.0),
        O_WHITE,
        0.45,
    );
    // A line through the points, a column of pixels at a time.
    let cols = x(rightx - left).max(2.0) as usize;
    let thick = (1.6 * kt).max(2.0);
    let n = s.rate30.len();
    let trace = |c: &mut Canvas, shown: bool, color: [u8; 3]| {
        // The usual rate of this line (the middle one of its normal points): a bad stretch is
        // filled softly from that level down to the line.
        let mut calm: Vec<f32> = s
            .rate30
            .iter()
            .flatten()
            .filter(|p| p.2 && p.3 == 0)
            .map(|p| if shown { p.1 } else { p.0 })
            .collect();
        calm.sort_by(|a, b| a.total_cmp(b));
        let usual = calm.get(calm.len() / 2).map(|&v| y(at_y(v)));
        let mut prev: Option<f32> = None;
        for col in 0..cols {
            let f = col as f32 / (cols - 1) as f32 * n.saturating_sub(1) as f32;
            let (i, part) = (f as usize, f.fract());
            let value = |i: usize| {
                s.rate30
                    .get(i)
                    .copied()
                    .flatten()
                    .map(|p| (if shown { p.1 } else { p.0 }, p.2, p.3))
            };
            let Some((v0, counted, level0)) = value(i) else {
                prev = None;
                continue;
            };
            let (v1, level1) = value(i + 1).map_or((v0, 0), |p| (p.0, p.2));
            // (Both slopes of a bad point take its colour.)
            let level = if part > 0.0 {
                level0.max(level1)
            } else {
                level0
            };
            let py = y(at_y(v0 + (v1 - v0) * part));
            let from = prev.unwrap_or(py);
            // (The settling after a load is grey, like the graph below.)
            let tint = match level {
                _ if !counted => [150, 156, 166],
                2 => O_RED,
                1 => O_AMBER,
                _ => color,
            };
            if let Some(usual) = usual.filter(|&u| counted && level > 0 && py > u + thick) {
                c.rect(
                    x(left) + col as f32,
                    usual + thick / 2.0,
                    1.0,
                    py - usual,
                    tint,
                    0.3,
                );
            }
            c.rect(
                x(left) + col as f32,
                py.min(from),
                1.0,
                (py - from).abs() + thick,
                tint,
                1.0,
            );
            prev = Some(py);
        }
    };
    // One line: the rate the screen shows with frame generation, else the title's.
    // (One line, so its title says which it is: no legend.)
    let (generated, color, title) = if times == 0 {
        (false, O_WHITE, "FPS")
    } else {
        (true, O_CYAN, tr("panel.fps_with_fg"))
    };
    trace(&mut c, generated, color);
    // The rate now, past the graph's right end at its height.
    let now_fps = if generated { s.screen_fps } else { s.fps } as f32;
    let now_y = y(at_y(now_fps)).clamp(y(head) + 9.0 * kt, y(foot) - 9.0 * kt);
    c.text(
        x(rightx + 8.0),
        now_y - 21.0 * kt * 0.62,
        21.0 * kt,
        700,
        color,
        1.0,
        Align::Left,
        &format!("{now_fps:.0} FPS"),
    );
    // Each dip (a run of slow or stuttering points) gets a dot at its lowest rate, with the rate;
    // dips close together keep their dots, and the deepest ones their figures.
    let mut dips: Vec<(f32, f32, f32)> = Vec::new();
    let n = s.rate30.len();
    let mut i = 0;
    while i < n {
        let bad = |i: usize| {
            s.rate30
                .get(i)
                .copied()
                .flatten()
                .filter(|p| p.2 && p.3 > 0)
        };
        if bad(i).is_none() {
            i += 1;
            continue;
        }
        let (mut low, mut at, mut level) = (f32::MAX, i, 1);
        while let Some(p) = bad(i) {
            let v = if generated { p.1 } else { p.0 };
            if v < low {
                (low, at) = (v, i);
            }
            level = level.max(p.3);
            i += 1;
        }
        let px = left + at as f32 / n.saturating_sub(1).max(1) as f32 * (rightx - left);
        let py = y(at_y(low));
        let tint = if level == 2 { O_RED } else { O_AMBER };
        let dot = (4.0 * kt).max(3.0);
        c.rect(x(px) - dot / 2.0, py - dot / 2.0, dot, dot, tint, 1.0);
        dips.push((low, px, py));
    }
    dips.sort_by(|a, b| a.0.total_cmp(&b.0));
    // Each figure under its dot and to its right (to its left at the graph's end), as a box:
    // left, middle, right.
    let figures: Vec<(String, [f32; 3])> = dips
        .iter()
        .map(|&(low, px, py)| {
            let label = format!("{low:.0} FPS");
            let wide = c.measure(13.0 * kt, 600, &label);
            let mut from = x(px + 6.0);
            if from + wide > x(rightx) {
                from = x(px - 6.0) - wide;
            }
            (label, [from, py + 8.0 * kt, from + wide])
        })
        .collect();
    let boxes: Vec<[f32; 3]> = figures.iter().map(|f| f.1).collect();
    for ((label, [from, mid, _]), shown) in
        figures
            .into_iter()
            .zip(clear_of_each_other(&boxes, 13.0 * kt, 5.0 * kt))
    {
        if shown {
            text(
                &mut c,
                from / kx,
                mid,
                13.0,
                600,
                O_SOFT,
                Align::Left,
                &label,
            );
        }
    }
    text(
        &mut c,
        55.0,
        y(690.0 + off),
        21.0,
        600,
        O_WHITE,
        Align::Left,
        title,
    );
    let after = 55.0 + c.measure(21.0 * kt, 600, title) / kx + 10.0;
    text(
        &mut c,
        after,
        y(691.5 + off),
        15.0,
        400,
        O_LABEL,
        Align::Left,
        "30 s",
    );
    // The legend, as the frame times' beside it: what the line's colours say.
    let base_name = if generated {
        tr("panel.with_fg")
    } else {
        tr("panel.base_fps")
    };
    for (lx, tint, label) in [
        (300.0, color, base_name),
        (420.0, O_AMBER, tr("panel.slow")),
        (505.0, O_RED, tr("panel.stutter")),
        (600.0, [150, 156, 166], tr("panel.settling")),
    ] {
        c.rect(x(lx), y(690.0 + off) - line, x(24.0), line * 2.0, tint, 1.0);
        text(
            &mut c,
            lx + 30.0,
            y(690.0 + off),
            15.0,
            600,
            O_WHITE,
            Align::Left,
            label,
        );
    }
    // The bottom bar: the two graphs side by side.
    // A line between the two graphs.
    if !split {
        c.rect(
            x(790.0),
            by + 676.0 * k,
            line,
            (912.0 - 676.0) * k,
            O_WHITE,
            0.32,
        );
    }

    let b = |v: f32| by + v * k;
    let title = if times == 0 {
        tr("panel.frametime")
    } else {
        tr("panel.base_frametime")
    };
    text(
        &mut c,
        865.0,
        b(690.0),
        21.0,
        600,
        O_WHITE,
        Align::Left,
        title,
    );
    let after = 865.0 + c.measure(21.0 * kt, 600, title) / kx + 10.0;
    text(
        &mut c,
        after,
        b(691.5),
        15.0,
        400,
        O_LABEL,
        Align::Left,
        "30 s",
    );
    if split {
        // Each graph's own line, short of the box's edges once the bar is cut in two.
        c.rect(x(45.0), b(712.0), x(700.0), line, O_WHITE, 0.45);
        c.rect(x(818.0), b(712.0), x(832.0), line, O_WHITE, 0.45);
    } else {
        c.rect(x(37.0), b(712.0), x(1598.0), line, O_WHITE, 0.45);
    }
    // The graph: 0 to 80 ms, from x 117 to 1228.
    // From 0 to what the usual counted frame of the window asks for (see `frame_scale`): past the
    // top a spike ends there, its value beside it.
    let usual = typical_frame(
        s.hist30
            .iter()
            .zip(s.hist30_counted.iter().chain(std::iter::repeat(&true)))
            .filter(|p| *p.1)
            .map(|p| *p.0),
    );
    let scale_top = frame_scale(usual.unwrap_or(0.0));
    let gy = |v: f32| b(887.0) - (v / scale_top).clamp(0.0, 1.0) * (b(887.0) - b(735.0));
    for (v, label, alpha) in [
        (100.0, "100.0 ms", 0.16),
        (83.3, "83.3 ms", 0.16),
        (66.7, "66.7 ms", 0.16),
        (50.0, "50.0 ms", 0.16),
        (33.3, "33.3 ms", 0.16),
        (16.7, "16.7 ms", 0.4),
        (0.0, "0.0 ms", 0.45),
    ]
    .into_iter()
    .filter(|line| line.0 <= scale_top)
    {
        let ly = gy(v);
        c.rect(x(865.0), ly, x(585.0), line, O_WHITE, alpha);
        c.text(
            x(853.0),
            ly - 15.0 * kt * 0.62,
            15.0 * kt,
            400,
            O_SOFT,
            1.0,
            Align::Right,
            label,
        );
    }
    c.rect(x(863.0), b(728.0), line, b(890.0) - b(728.0), O_WHITE, 0.45);
    // The frame now, past the graph's right end at its height.
    let now_ms = format!("{:.1} ms", s.frame_ms);
    let now_y = gy(s.frame_ms as f32).clamp(b(735.0) + 9.0 * kt, gy(0.0) - 9.0 * kt);
    c.text(
        x(1454.0),
        now_y - 21.0 * kt * 0.62,
        21.0 * kt,
        700,
        O_CYAN,
        1.0,
        Align::Left,
        &now_ms,
    );
    // Beside the graph, outside its trace: the figures of the whole time open, one a line.
    c.rect(
        x(1536.0),
        b(728.0),
        line,
        b(890.0) - b(728.0),
        O_WHITE,
        0.32,
    );
    let rows = [
        ("P95", dash(duration_text(s.p95_ms))),
        ("P99", dash(duration_text(s.p99_ms))),
        (tr("panel.max"), dash(duration_text(s.worst_session))),
        (
            tr("panel.pacing"),
            dash(format!("±{}", duration_text(s.pacing_ms))),
        ),
    ];
    // One size for the four lines, small enough that the longest label and its figure keep a gap
    // between them in the room beside the graph (a longer word, or a longer figure, shrinks all).
    let room = x(1650.0) - x(1543.0);
    let fit = rows
        .iter()
        .map(|(label, value)| {
            let need = c.measure(15.5 * kt, 400, label)
                + c.measure(16.0 * kt, 700, value)
                + 16.0 * kt;
            (room / need).min(1.0)
        })
        .fold(1.0f32, f32::min)
        .max(0.5);
    for (row, (label, value)) in rows.into_iter().enumerate() {
        let mid = b(748.0 + row as f32 * 42.0);
        text(
            &mut c,
            1543.0,
            mid,
            15.5 * fit,
            400,
            O_SOFT,
            Align::Left,
            label,
        );
        text(
            &mut c,
            1650.0,
            mid,
            16.0 * fit,
            700,
            O_WHITE,
            Align::Right,
            &value,
        );
    }
    // Faint lines every 5 s.
    for i in 1..6 {
        let vx = 865.0 + 585.0 * i as f32 / 6.0;
        c.rect(x(vx), b(735.0), line, gy(0.0) - b(735.0), O_WHITE, 0.12);
    }
    // The legend, beside the title: inside the graph the tallest spikes ran into it.
    for (lx, color, label) in [
        (1100.0, O_CYAN, tr("panel.normal")),
        (1210.0, O_AMBER, tr("panel.slow")),
        (1305.0, O_RED, tr("panel.stutter")),
    ] {
        c.rect(x(lx), b(690.0) - line, x(24.0), line * 2.0, color, 1.0);
        text(
            &mut c,
            lx + 30.0,
            b(690.0),
            15.0,
            600,
            O_WHITE,
            Align::Left,
            label,
        );
    }
    // One smooth line of the frame times (each column the mean of its frames, then averaged
    // with its neighbours), cyan; amber where it rises clearly over the typical frame, with a soft
    // fill down to that level; a single frame over 2.5 times the typical one is a thin red spike
    // to a dot, the highest one's value beside it.
    let n = s.hist30.len();
    if n > 1 {
        // The typical frame from the counted ones (not the settling after a load).
        let mut sorted: Vec<f32> = s
            .hist30
            .iter()
            .zip(s.hist30_counted.iter().chain(std::iter::repeat(&true)))
            .filter(|p| *p.1)
            .map(|p| *p.0)
            .collect();
        if sorted.is_empty() {
            sorted = s.hist30.clone();
        }
        let typical = typical_frame(sorted.into_iter()).unwrap_or(0.0);
        let (gx0, gx1) = (x(865.0), x(1450.0));
        let cols = (gx1 - gx0).max(1.0) as usize;
        let mut mean = vec![0.0f32; cols];
        let mut most = vec![0.0f32; cols];
        let mut flagged = vec![false; cols];
        let mut loading = vec![false; cols];
        // Each frame at its own time (see `frame_columns`): the columns before the oldest
        // one stay empty (less than 30 s just after opening).
        let mut sum = vec![0.0f32; cols];
        let mut calm = vec![0u32; cols];
        let mut first = cols;
        for (i, &ms) in s.hist30.iter().enumerate() {
            let Some(&at) = s.hist30_at.get(i) else {
                continue;
            };
            let Some((from, to)) = frame_columns(at, ms, s.graph_ms, cols) else {
                continue;
            };
            first = first.min(from);
            let red = s.hist30_red.get(i).copied().unwrap_or(false);
            let counted = s.hist30_counted.get(i).copied().unwrap_or(true);
            if red {
                // The stutters are drawn on their own, thin, where they end: not in the line (they
                // made a step at its foot).
                most[to] = most[to].max(ms);
                flagged[to] = true;
                loading[to] |= !counted;
                continue;
            }
            for col in from..=to {
                most[col] = most[col].max(ms);
                loading[col] |= !counted;
                sum[col] += ms;
                calm[col] += 1;
            }
        }
        let first = first.min(cols - 1);
        for col in first..cols {
            mean[col] = if calm[col] == 0 {
                typical
            } else {
                sum[col] / calm[col] as f32
            };
        }
        for col in 0..first {
            mean[col] = mean[first];
        }
        let half = ((cols / 900).max(1)) as isize;
        let smooth: Vec<f32> = (0..cols as isize)
            .map(|cix| {
                let (lo, hi) = (
                    (cix - half).max(0) as usize,
                    ((cix + half) as usize).min(cols - 1),
                );
                mean[lo..=hi].iter().sum::<f32>() / (hi - lo + 1) as f32
            })
            .collect();
        let thick = (1.6 * kt).max(2.0);
        let base = gy(typical);
        // Slow stretches, and the fill under each: the stretch widened on both sides while the line
        // is still over the typical frame, so the fill follows the hump down to that level.
        let slow: Vec<bool> = smooth
            .iter()
            .enumerate()
            .map(|(col, &v)| col >= first && v > 1.15 * typical)
            .collect();
        let mut filled = slow.clone();
        for col in 0..cols {
            if slow[col] {
                let mut l = col;
                while l > 0 && !filled[l - 1] && smooth[l - 1] > typical {
                    l -= 1;
                    filled[l] = true;
                }
                let mut r = col;
                while r + 1 < cols && !slow[r + 1] && smooth[r + 1] > typical {
                    r += 1;
                    filled[r] = true;
                }
            }
        }
        // A stutter: the line goes straight up to its frame and back down, red, a dot on top.
        // Red where the counter counted a stutter, nowhere else.
        let mut red = flagged.clone();
        // Stutters close together are one ridge: the gaps between them are bridged at the height
        // of the stutters on both sides (not down to the curve and up again), and the ridge's
        // heights are evened out a little.
        let mut high = most.clone();
        let gap = ((cols / n.max(1)) * 6).max(6);
        let mut last: Option<usize> = None;
        for col in 0..cols {
            if red[col] {
                if let Some(l) = last.filter(|&l| col - l > 1 && col - l <= gap) {
                    for g in l + 1..col {
                        let f = (g - l) as f32 / (col - l) as f32;
                        high[g] = most[l] + (most[col] - most[l]) * f;
                        red[g] = true;
                    }
                }
                last = Some(col);
            }
        }
        let even: Vec<f32> = (0..cols)
            .map(|col| {
                if !red[col] {
                    return high[col];
                }
                let (lo, hi) = (col.saturating_sub(2), (col + 2).min(cols - 1));
                let (sum, count) = (lo..=hi)
                    .filter(|&g| red[g])
                    .fold((0.0f32, 0u32), |(s, n), g| (s + high[g], n + 1));
                sum / count as f32
            })
            .collect();
        let mut prev: Option<f32> = None;
        let mut prev_red = false;
        let mut peak: Option<(f32, f32, f32)> = None;
        let mut amber_top: Option<(f32, f32, f32)> = None;
        let mut spikes: Vec<(f32, f32, f32)> = Vec::new();
        for col in first..cols {
            let px = gx0 + col as f32;
            let stutter = red[col];
            // A clear peak that is not a severe stutter goes to its own height, not smoothed
            // away; the rest of the line stays smooth.
            let v = if stutter {
                even[col]
            } else if most[col] > 1.3 * typical {
                most[col]
            } else {
                smooth[col]
            };
            if !stutter
                && !loading[col]
                && most[col] > 1.3 * typical
                && amber_top.is_none_or(|a: (f32, f32, f32)| most[col] > a.2)
            {
                amber_top = Some((px, gy(most[col]), most[col]));
            }
            let yv = gy(v);
            if loading[col] {
                // The settling after a load: shown, not counted, in grey.
            } else if stutter && yv < base {
                c.rect(px, yv, 1.0, base - yv, O_RED, 0.2);
            } else if filled[col] && yv < base {
                c.rect(px, yv, 1.0, base - yv, O_AMBER, 0.2);
            }
            // The run up to or down from a stutter is red too.
            let color = if loading[col] {
                O_SOFT
            } else if stutter || prev_red {
                O_RED
            } else if filled[col] {
                O_AMBER
            } else {
                O_CYAN
            };
            prev_red = stutter;
            let (lo, hi) = match prev {
                Some(p) => (p.min(yv), p.max(yv)),
                None => (yv, yv),
            };
            c.rect(
                px - thick / 2.0,
                lo - thick / 2.0,
                thick,
                hi - lo + thick,
                color,
                1.0,
            );
            prev = Some(yv);
            if stutter {
                spikes.push((px, gy(even[col].max(most[col])), most[col]));
                if peak.is_none_or(|p| most[col] > p.2) {
                    peak = Some((px, gy(most[col]), most[col]));
                }
            }
        }
        // Each spike (neighbouring columns taken as one): a dot on its top. Its value beside it,
        // the slowest first; one whose text would run into another's is left out.
        let r = (4.0 * kt).max(3.0);
        let mut tops: Vec<(f32, f32, f32)> = Vec::new();
        let mut i = 0;
        while i < spikes.len() {
            let mut j = i;
            while j + 1 < spikes.len() && spikes[j + 1].0 - spikes[j].0 < r * 2.0 {
                j += 1;
            }
            let top = spikes[i..=j]
                .iter()
                .copied()
                .fold(spikes[i], |acc, s| if s.2 > acc.2 { s } else { acc });
            // (Past the scale's top, a triangle pointing up, its real value beside it; else a
            // dot.)
            let beyond = top.2 > scale_top;
            for dy in -(r as i32)..=(r as i32) {
                let w = if beyond {
                    (dy as f32 + r) * 0.65
                } else {
                    ((r * r - (dy * dy) as f32).max(0.0)).sqrt()
                };
                c.rect(top.0 - w, top.1 + dy as f32, w * 2.0 + 1.0, 1.0, O_RED, 1.0);
            }
            tops.push(top);
            i = j + 1;
        }
        // The highest frame of the graph always has its value, red or not.
        if let Some(a) = amber_top.filter(|a| tops.iter().all(|t| a.2 > t.2)) {
            tops.push(a);
        }
        tops.sort_by(|a, b| b.2.total_cmp(&a.2));
        let mut placed: Vec<(f32, f32)> = Vec::new();
        for (px, yv, v) in tops {
            let label = duration_text(v);
            let lw = c.measure(15.0 * kt, 400, &label);
            // Near the graph's right edge the value goes on the dot's left.
            let left = px + 10.0 * kt + lw > gx1;
            let (x0, x1) = if left {
                (px - 10.0 * kt - lw - r, px + r * 2.0)
            } else {
                (px - r * 2.0, px + 10.0 * kt + lw + r)
            };
            if placed.iter().any(|&(a, b)| x0 < b && x1 > a) {
                continue;
            }
            placed.push((x0, x1));
            if left {
                c.text(
                    px - 10.0 * kt,
                    yv - 15.0 * kt * 0.62,
                    15.0 * kt,
                    400,
                    O_WHITE,
                    1.0,
                    Align::Right,
                    &label,
                );
            } else {
                c.text(
                    px + 10.0 * kt,
                    yv - 15.0 * kt * 0.62,
                    15.0 * kt,
                    400,
                    O_WHITE,
                    1.0,
                    Align::Left,
                    &label,
                );
            }
        }
    }
    text(
        &mut c,
        864.0,
        b(907.0),
        16.0,
        400,
        O_SOFT,
        Align::Left,
        "-30 s",
    );
    text(
        &mut c,
        1060.0,
        b(907.0),
        16.0,
        400,
        O_SOFT,
        Align::Center,
        "-20 s",
    );
    text(
        &mut c,
        1255.0,
        b(907.0),
        16.0,
        400,
        O_SOFT,
        Align::Center,
        "-10 s",
    );
    text(
        &mut c,
        1450.0,
        b(907.0),
        16.0,
        400,
        O_SOFT,
        Align::Right,
        tr("panel.now"),
    );
}

pub(super) fn typical_frame(frames: impl Iterator<Item = f32>) -> Option<f32> {
    let mut sorted: Vec<f32> = frames.collect();
    sorted.sort_by(|a, b| a.total_cmp(b));
    let half = sorted.iter().map(|&f| f64::from(f)).sum::<f64>() / 2.0;
    let mut spent = 0.0;
    sorted.into_iter().find(|&f| {
        spent += f64::from(f);
        spent >= half
    })
}

/// A panel text in the menu's language (`locales/*.json`, `panel.*`).
fn tr(key: &'static str) -> &'static str {
    larp_core::i18n::text(key)
}
