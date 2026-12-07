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
    pub(super) p95_ms: f32,
    pub(super) p99_ms: f32,
    pub(super) p999_ms: f32,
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
    #[allow(dead_code)] // (kept for the figures the large panel shows)
    pub(super) on_target: f32,
    /// The same for 60 fps (the 30 fps one is `on_target`).
    #[allow(dead_code)] // (kept for the figures the large panel shows)
    pub(super) on_target60: f32,
    /// How much the frame times of the 30 s vary (standard deviation, ms), and the target.
    pub(super) pacing_ms: f32,
    pub(super) worst_session: f32,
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

const REST_AT: f32 = 498.0;
/// The last column (the frame now and the session's percentiles), in the reference's pixels.
const END_AT: f32 = 1640.0;
/// The column of the picture and the draws (after the time on target), its width.
const INFO_W: f32 = 225.0;
const REF_BOT_Y: f32 = 668.0;
pub(super) const O_WHITE: [u8; 3] = [255, 255, 255];
pub(super) const O_SOFT: [u8; 3] = [251, 243, 237];
/// Labels, beside their white figures.
pub(super) const O_LABEL: [u8; 3] = [213, 162, 212];
/// Something switched off.
pub(super) const O_OFF: [u8; 3] = [184, 156, 192];
pub(super) const O_CYAN: [u8; 3] = [253, 116, 175];
pub(super) const O_AMBER: [u8; 3] = [242, 181, 64];
pub(super) const O_RED: [u8; 3] = [232, 70, 58];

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

/// A duration as the panel writes it: milliseconds, seconds from one second on.
fn duration_text(ms: f32) -> String {
    if ms < 999.95 {
        format!("{ms:.1} ms")
    } else {
        format!("{:.1} s", ms / 1000.0)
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
