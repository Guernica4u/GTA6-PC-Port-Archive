// Ported from the author's own compact panel (crates/darner-gpu/src/host/hud/compact.rs, their
// Darner branch), with the figures of larp's own F9 panel added (the lows, the process's memory,
// the card's memory by the layer's pools and the host pipelines).
//! The medium performance panel: a box in a corner of the picture with the figures that matter and
//! two small graphs of the last 30 s, in the style of the large panel (the same fonts and colours),
//! laid out at a reference of 941 pixels high and scaled to the screen's height.

use super::super::panels::{self, Part};
use super::canvas::{Align, Canvas};
use super::paint::{O_AMBER, O_CYAN, O_LABEL, O_OFF, O_RED, O_WHITE, Snapshot, gib};

/// What larp's own panel shows beyond the large panel's figures.
#[derive(Clone, Default)]
pub(super) struct Extra {
    /// The console the title is told it runs on.
    pub console: String,
    /// The PC's memory modules.
    pub ram_model: String,
    /// The last minute's 0.1 % low (as a rate) and longest frame (ms).
    pub low01_fps: f64,
    pub longest_ms: f32,
    /// Megabytes of title memory a frame copied.
    pub copied_mb: f32,
    /// The process's private memory in the PC's memory.
    pub ram_process: u64,
    /// The card's memory: in use, the layer's target, the budget; and the PC's memory shared with
    /// the card (in use, budget) once it is used.
    pub vram: Option<(u64, u64, u64)>,
    pub shared: Option<(u64, u64)>,
    /// The card's memory by the layer's pools, largest first (name, bytes, colour), and the
    /// scale of their bars.
    pub pools: Vec<(String, u64, [u8; 3])>,
    pub pool_scale: u64,
    /// Host pipelines made and loaded, and those being made and queued.
    pub pipelines: u64,
    pub compiling: Option<(u64, u64)>,
    /// The scene's size where DLSS or FSR scales it, frame generation (its name, empty when off),
    /// Reflex (none where not known), and HDR's paper white in nits when the output is HDR.
    pub scene: Option<(u32, u32)>,
    pub generator: String,
    pub reflex: Option<bool>,
    pub hdr_nits: Option<f32>,
    /// The milliseconds of a frame the submitting thread waited for the card.
    pub gpu_wait_ms: f32,
    /// The title's share of all the processors, the PC's memory free and the memory and page
    /// file still to commit (filled on the painting thread).
    pub cpu_game_pct: f32,
    pub ram_free: u64,
    pub commit_left: u64,
    /// The last 30 s of the processor's use, the PC's memory in use and the card's memory in use,
    /// each 0 to 100, oldest first.
    pub cpu_history: Vec<f32>,
    pub ram_history: Vec<f32>,
    pub vram_history: Vec<f32>,
    /// How long the last painting of the panel took (ms).
    pub paint_ms: f32,
    /// The layer's build (its commit's date and hash), and whether the title traces rays.
    pub build: String,
    pub rays: bool,
    /// Shaders being made now (the second is unused).
    pub making: (u64, u64),
    /// Of a frame, ms: preparing submissions, of that copying title memory, waiting for the card,
    /// copying back, sleeping for Reflex, and in the swap chain's `Present`.
    pub submit: [f32; 6],
    /// The last 30 s of the frame rate against 60 (100: 60 fps).
    pub fps_history: Vec<f32>,
}

/// The most the box is made larger than the screen's own scale, to fill the room down.
const LARGEST: f32 = 1.5;

/// The box's width and the reference's height.
const BOX_W: f32 = 440.0;
const REF_H: f32 = 941.0;
/// The tallest the box can be (reference units).
const MOST_H: f32 = 1600.0;

/// Reference units to pixels for a screen `height` high.
fn scale(height: u32) -> f32 {
    (height as f32 / REF_H).max(0.5)
}

/// A number with thousands separated by commas.
fn grouped(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, ch) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    out
}


/// The small panel: one line in the medium panel's style, the frame rate (and with frame
/// generation the rate shown), then unless hidden the frame time and the 1 % low.
pub(super) fn paint_small(s: &Snapshot, e: &Extra, height: u32) -> Canvas {
    let _ = e;
    let k = scale(height) * panels::scale();
    let mut parts: Vec<(String, i32, [u8; 3])> = vec![(format!("{:.0}", s.fps), 600, O_WHITE), ("FPS".into(), 400, O_LABEL)];
    if s.generation.0 > 1 {
        parts.push(("FG".into(), 400, O_LABEL));
        parts.push((format!("{:.0}", s.screen_fps), 600, O_CYAN));
    }
    if panels::shows(Part::SmallDetail) {
        parts.push((format!("{:.1}", s.frame_ms), 600, O_WHITE));
        parts.push(("ms".into(), 400, O_LABEL));
        if s.counted {
            parts.push(("1%".into(), 400, O_LABEL));
            parts.push((format!("{:.0}", s.low1_fps), 600, O_WHITE));
        }
    }
    let size = 18.0 * panels::text();
    let pad = 14.0;
    let gaps: Vec<f32> = parts.iter().enumerate().map(|(i, p)| if i == 0 { 0.0 } else if p.1 == 600 && parts[i - 1].1 == 400 && parts[i - 1].0 != "FG" && parts[i - 1].0 != "1%" { 14.0 } else { 6.0 }).collect();
    // Drawn on a wide picture first, then cut to what it took: the same room at both ends.
    let h = ((16.0 + 18.0 * panels::text()) * k).ceil() as u32;
    let mut c = Canvas::new((1400.0 * k).ceil() as u32, h);
    c.k = k;
    let mut x = pad;
    for (i, (t, weight, colour)) in parts.iter().enumerate() {
        x += gaps[i];
        // (Each text's middle on the box's: the figures are drawn larger than the size asked,
        // `canvas::FIGURES`, and Bahnschrift sits a little lower in its cell.)
        let (drawn, lift) = if *weight >= 600 { (size * super::canvas::FIGURES, 1.5) } else { (size, 0.0) };
        let mid = (8.0 + 9.0 * panels::text()) - lift;
        x += c.text(x * k, (mid - drawn * 0.62) * k, size * k, *weight, *colour, 1.0, Align::Left, t) / k;
    }
    let w = (((x + pad) * k).ceil() as u32).min(c.w);
    let mut out = Canvas::new(w, h);
    out.k = k;
    for row in 0..h {
        let from = (row * c.w * 4) as usize;
        let to = (row * w * 4) as usize;
        out.px[to..to + (w * 4) as usize].copy_from_slice(&c.px[from..from + (w * 4) as usize]);
    }
    out
}

/// The box painted for `s`, on a transparent picture the box's size: at the screen's scale, or
/// smaller where it would not fit the screen's height.
pub(super) fn paint(s: &Snapshot, e: &Extra, height: u32) -> Canvas {
    // The size kept from one painting to the next: made smaller when the box would not fit, never
    // larger again until the menu's options or the screen change (the figures' rows come and go,
    // and the box must not grow and shrink with them).
    static KEPT: std::sync::Mutex<(u32, u32, f32)> = std::sync::Mutex::new((u32::MAX, 0, 0.0));
    let mut kept = KEPT.lock().unwrap_or_else(|e| e.into_inner());
    let changes = panels::changes();
    if kept.0 != changes || kept.1 != height {
        *kept = (changes, height, LARGEST);
    }
    // The room down: the screen's height, less the margins; where the window is not 16:9 the
    // panel is drawn squeezed down as the picture is (`overlay::squeeze_of`), and that much
    // taller fits.
    let k = scale(height);
    let (_, down) = super::super::squeeze_of(s.width, height);
    let most = (height as f32 - 2.0 * (14.0 * height as f32 / 941.0).ceil()) * 4096.0 / down.max(1) as f32;
    // The largest size that fits with every part shown (hiding parts leaves the rest as large),
    // kept: smaller when rows come that would not fit, never larger again until the options or
    // the screen change; 100 % in the menu is that size, less is smaller.
    let full = panels::with_all(|| paint_at(s, e, k * kept.2));
    if (full.h as f32) > most {
        kept.2 *= most / full.h as f32 * 0.98;
    }
    paint_at(s, e, k * kept.2 * panels::scale().min(1.0))
}

#[allow(clippy::too_many_lines)]
fn paint_at(s: &Snapshot, e: &Extra, k: f32) -> Canvas {
    let w = (BOX_W * k).round() as u32;
    let mut c = Canvas::new(w, (MOST_H * k).round() as u32);
    c.k = k;
    let text = |c: &mut Canvas, x: f32, mid: f32, px: f32, weight: i32, color: [u8; 3], align: Align, t: &str| {
        c.text(x * k, (mid - px * 0.62) * k, px * k, weight, color, 1.0, align, t) / k
    };
    let pad = 14.0;
    let right = BOX_W - pad;
    let fs = 19.0;
    // The figures (Bahnschrift, condensed) a fifth larger than the labels, to read as large.
    let vs = fs * 1.2;
    let left_pair = |c: &mut Canvas, mid: f32, label: &str, value: &str, unit: &str| {
        let a = text(c, pad, mid, fs, 400, O_LABEL, Align::Left, label);
        let b = text(c, pad + a + 6.0, mid, vs, 600, O_WHITE, Align::Left, value);
        if !unit.is_empty() {
            text(c, pad + a + 6.0 + b + 4.0, mid, fs, 400, O_LABEL, Align::Left, unit);
        }
    };
    let right_pair = |c: &mut Canvas, mid: f32, label: &str, value: &str, unit: &str, tint: [u8; 3]| {
        let mut at = right;
        if !unit.is_empty() {
            at -= text(c, at, mid, fs, 400, O_LABEL, Align::Right, unit) + 4.0;
        }
        at -= text(c, at, mid, vs, 600, tint, Align::Right, value) + 6.0;
        text(c, at, mid, fs, 400, O_LABEL, Align::Right, label);
    };
    // A part's name on the left and its model on the right, as large as fits.
    let model = |c: &mut Canvas, mid: f32, label: &str, name: &str| {
        let a = text(c, pad, mid, vs, 600, O_CYAN, Align::Left, label);
        let room = (right - pad - a - 8.0) * k;
        let mut size = vs;
        while size > 10.0 && c.measure(size * k, 600, name) > room {
            size -= 0.5;
        }
        text(c, right, mid, size, 600, O_WHITE, Align::Right, name);
    };
    // A group's heading (when its model is hidden).
    let heading = |c: &mut Canvas, mid: f32, label: &str| {
        text(c, pad, mid, vs, 600, O_CYAN, Align::Left, label);
    };
    // A small graph of the last 30 s, 0 to 100 %, its colour by how high it is now.
    let spark = |c: &mut Canvas, top: f32, values: &[f32], name: &str, colour: [u8; 3]| {
        let (gw, gh) = (BOX_W - 2.0 * pad, 16.0);
        let _ = colour;
        c.rect(pad * k, top * k, gw * k, gh * k, O_WHITE, 0.07);
        let cols = (gw * k) as usize;
        let n = values.len();
        if n < 2 {
            return;
        }
        let offset = 60usize.saturating_sub(n);
        for col in 0..cols {
            let f = col as f32 / cols as f32 * 60.0;
            if (f as usize) < offset {
                continue;
            }
            let v = values[((f as usize) - offset).min(n - 1)].clamp(0.0, 100.0);
            let tint = if colour != [0, 0, 0] { colour } else if v >= 90.0 { O_RED } else if v >= 75.0 { O_AMBER } else { O_CYAN };
            let hh = gh * v / 100.0;
            c.rect(pad * k + col as f32, (top + gh - hh) * k, 1.0, hh * k, tint, 0.85);
        }
        // Its name over it, at the left, as in the old panel.
        text(c, pad + 4.0, top + gh / 2.0, 13.0, 600, O_WHITE, Align::Left, name);
    };
    let rule = |c: &mut Canvas, y: f32| c.rect(pad * k, y * k, (BOX_W - 2.0 * pad) * k, k.max(1.0), O_WHITE, 0.3);
    let dash = |v: String| if s.counted { v } else { "--".to_owned() };
    let gib1 = |b: u64| format!("{:.1}", gib(b));
    let level = |pct: f32| if pct >= 90.0 { O_RED } else if pct >= 75.0 { O_AMBER } else { O_WHITE };

    // The frame rate: what the screen shows, with the frames generated, and the title's own under it.
    let times = s.generation.0;
    let (shown, tint) = if times == 0 { (s.fps, O_WHITE) } else { (s.screen_fps, O_CYAN) };
    let big = text(&mut c, pad, 27.0, 31.0, 700, tint, Align::Left, &format!("{shown:.1}"));
    text(&mut c, pad + big + 6.0, 29.0, 20.0, 600, tint, Align::Left, "FPS");
    let (badge, badge_tint) = if times == 0 { (tr("panel.fg_off").to_owned(), O_OFF) } else { (format!("FG \u{00d7}{times}"), O_CYAN) };
    let bw = c.measure(13.0 * k, 700, &badge) / k + 18.0;
    c.round_outline((right - bw) * k, 16.0 * k, bw * k, 22.0 * k, 4.0 * k, k.max(1.0), badge_tint);
    text(&mut c, right - bw / 2.0, 27.0, 13.0, 700, badge_tint, Align::Center, &badge);
    left_pair(&mut c, 66.0, tr("panel.base"), &dash(format!("{:.1}", s.fps)), "FPS");
    right_pair(&mut c, 66.0, tr("panel.low1"), &dash(format!("{:.0}", s.low1_fps)), "FPS", O_WHITE);
    left_pair(&mut c, 89.0, tr("panel.longest"), &dash(format!("{:.1}", e.longest_ms)), "ms");
    right_pair(&mut c, 89.0, tr("panel.low01"), &dash(format!("{:.0}", e.low01_fps)), "FPS", O_WHITE);
    let row = 26.0;
    let mut y = 106.0;
    if panels::shows(Part::MiniGraphs) && e.fps_history.len() > 1 {
        // The frame rate against 60: full at 60 fps and over, red where it fell under half.
        let tinted: Vec<f32> = e.fps_history.iter().map(|v| v.min(100.0)).collect();
        y += 4.0;
        spark(&mut c, y, &tinted, "FPS/60", O_CYAN);
        y += 20.0;
    }
    // Where each group starts (its rule), for cutting the box in two columns.
    let mut cuts: Vec<f32> = Vec::new();
    let mut group = |c: &mut Canvas, y: &mut f32| {
        cuts.push(*y);
        rule(c, *y);
        *y += 16.0;
    };

    // The picture: the console the title sees, the output and the scene, the upscaler and frame
    // generation, Reflex and HDR.
    if panels::shows(Part::Picture) {
        group(&mut c, &mut y);
        if panels::shows(Part::Hardware) && !e.console.is_empty() {
            model(&mut c, y, tr("panel.console"), &e.console);
            y += row;
        }
        if !e.build.is_empty() {
            left_pair(&mut c, y, tr("panel.build"), &e.build, "");
            y += row;
        }
        left_pair(&mut c, y, tr("panel.output"), &format!("{} \u{00d7} {}", s.width, s.height), "");
        if let Some((sw, sh)) = e.scene {
            right_pair(&mut c, y, tr("panel.scene"), &format!("{sw} \u{00d7} {sh}"), "", O_WHITE);
        }
        y += row;
        let upscaler = if s.upscaler.is_empty() { tr("panel.off").to_owned() } else { s.upscaler.clone() };
        left_pair(&mut c, y, tr("panel.upscaler"), &upscaler, "");
        let fg = if e.generator.is_empty() { tr("panel.off").to_owned() } else { format!("{} \u{00d7}{times}", e.generator) };
        right_pair(&mut c, y, tr("panel.frame_gen"), &fg, "", if e.generator.is_empty() { O_OFF } else { O_CYAN });
        y += row;
        // Reflex with the estimated latency (as the large panel's: the processor's and the card's
        // times and half a frame).
        let latency = s.submit_ms + s.gpu_ms + s.frame_ms / 2.0;
        let reflex = match e.reflex {
            Some(true) => format!("On \u{00b7} {latency:.1} ms"),
            Some(false) => tr("panel.off").to_owned(),
            None => "--".to_owned(),
        };
        left_pair(&mut c, y, "Reflex", &reflex, "");
        right_pair(&mut c, y, tr("panel.ray_tracing"), if e.rays { tr("panel.on") } else { tr("panel.off") }, "", if e.rays { O_CYAN } else { O_OFF });
        y += row;
        let hdr = e.hdr_nits.map_or_else(|| tr("panel.off").to_owned(), |n| format!("On \u{00b7} {n:.0} nits"));
        left_pair(&mut c, y, "HDR", &hdr, "");
        y += row;
    }

    // The card: its name, its use, its memory (by the layer's pools) and the draws.
    let hardware = panels::shows(Part::Hardware);
    let system = panels::shows(Part::System);
    let pools = panels::shows(Part::Pools) && !e.pools.is_empty();
    let minis = panels::shows(Part::MiniGraphs);
    if hardware || system || pools {
        group(&mut c, &mut y);
        if hardware && !s.gpu_name.is_empty() {
            let mem = s.vram_dedicated.filter(|&b| b > 0).map_or(String::new(), |b| format!(" \u{00b7} {:.0} GB", gib(b)));
            model(&mut c, y, "GPU", &format!("{}{mem}", s.gpu_name));
        } else {
            heading(&mut c, y, "GPU");
        }
        y += row;
        if system {
            left_pair(&mut c, y, tr("panel.usage"), &format!("{}%", s.gpu_pct), "");
            let busy = s.frame_ms as f32 * s.gpu_pct as f32 / 100.0;
            right_pair(&mut c, y, tr("panel.busy"), &format!("{busy:.1}"), "ms", O_WHITE);
            y += row;
            left_pair(&mut c, y, tr("panel.waited"), &format!("{:.1}", e.gpu_wait_ms), "ms");
            right_pair(&mut c, y, tr("panel.copied"), &format!("{:.0}", e.copied_mb), "MB/frame", O_WHITE);
            y += row;
            if let Some((used, target, budget)) = e.vram {
                left_pair(&mut c, y, "VRAM", &format!("{} / {} / {}", gib1(used), gib1(target), gib1(budget)), "GB");
                y += row;
            }
            if let Some((used, budget)) = e.shared {
                left_pair(&mut c, y, tr("panel.shared"), &format!("{} / {}", gib1(used), gib1(budget)), "GB");
                y += row;
            }
            left_pair(&mut c, y, tr("panel.draws"), &grouped(s.draws), "");
            right_pair(&mut c, y, tr("panel.dropped"), &grouped(s.skipped), "", if s.skipped > 0 { O_AMBER } else { O_WHITE });
            y += row;
        }
        if pools {
            // The card's memory by the layer's pools on one bar, a mark at the budget, and the
            // legend under it two to a row.
            let bar_w = BOX_W - 2.0 * pad;
            let scale = e.pool_scale.max(1) as f32;
            let share = |bytes: u64| bar_w * (bytes as f32 / scale).min(1.0);
            let top = y - 6.0;
            c.rect(pad * k, top * k, bar_w * k, 9.0 * k, O_WHITE, 0.10);
            let mut at = pad;
            for (_, bytes, colour) in &e.pools {
                let len = share(*bytes);
                c.rect(at * k, top * k, len * k, 9.0 * k, *colour, 0.95);
                at += len;
            }
            if let Some((_, _, budget)) = e.vram {
                let mx = pad + share(budget);
                c.rect(mx * k - 1.0, (top - 3.0) * k, 2.0f32.max(k), 15.0 * k, O_WHITE, 0.9);
            }
            y += 16.0;
            let half = (BOX_W - 2.0 * pad) / 2.0;
            for (i, (name, bytes, colour)) in e.pools.iter().enumerate() {
                let x0 = pad + if i % 2 == 0 { 0.0 } else { half + 6.0 };
                let x1 = x0 + half - 6.0;
                c.rect(x0 * k, (y - 4.0) * k, 8.0 * k, 8.0 * k, *colour, 1.0);
                let size = if *bytes >= 1 << 30 { format!("{:.1} GB", gib(*bytes)) } else { format!("{} MB", bytes >> 20) };
                let sw = text(&mut c, x1, y, 15.0, 600, O_WHITE, Align::Right, &size);
                let room = (x1 - sw - 6.0 - (x0 + 12.0)) * k;
                let mut label = name.clone();
                while label.chars().count() > 3 && c.measure(15.0 * k, 400, &label) > room {
                    label.pop();
                }
                text(&mut c, x0 + 12.0, y, 15.0, 400, O_LABEL, Align::Left, &label);
                if i % 2 == 1 || i + 1 == e.pools.len() {
                    y += 19.0;
                }
            }
            y += 2.0;
        }
        if minis && e.vram_history.len() > 1 {
            spark(&mut c, y - 8.0, &e.vram_history, "VRAM", [0, 0, 0]);
            y += 18.0;
        }
    }

    // The processor: its name, the title's share and the whole PC's.
    if hardware || system {
        group(&mut c, &mut y);
        if hardware && !s.cpu_name.is_empty() {
            model(&mut c, y, "CPU", &s.cpu_name);
        } else {
            heading(&mut c, y, "CPU");
        }
        y += row;
        if system {
            let ghz = s.hw.cpu_ghz.map_or("--".to_owned(), |g| format!("{g:.2}"));
            left_pair(&mut c, y, tr("panel.clock"), &ghz, "GHz");
            right_pair(&mut c, y, tr("panel.threads"), &format!("{}", s.cores_pct.len()), "", O_WHITE);
            y += row;
            left_pair(&mut c, y, tr("panel.game"), &format!("{:.0}%", e.cpu_game_pct), "");
            right_pair(&mut c, y, "PC", &format!("{:.0}%", s.cpu_pct), "", level(s.cpu_pct));
            y += row;
        }
        if minis && e.cpu_history.len() > 1 {
            spark(&mut c, y - 8.0, &e.cpu_history, "CPU", [0, 0, 0]);
            y += 18.0;
        }
    }

    // The PC's memory: its modules, what is in use and free, the title's own, and what can still
    // be committed.
    if hardware || system {
        group(&mut c, &mut y);
        if hardware && !e.ram_model.is_empty() {
            model(&mut c, y, "RAM", &e.ram_model);
        } else {
            heading(&mut c, y, "RAM");
        }
        y += row;
        if system {
            let pct = if s.sys_ram_total_gb > 0.0 { (s.sys_ram_used_gb / s.sys_ram_total_gb * 100.0) as f32 } else { 0.0 };
            left_pair(&mut c, y, tr("panel.used"), &format!("{:.1} / {:.0}", s.sys_ram_used_gb, s.sys_ram_total_gb), "GB");
            right_pair(&mut c, y, tr("panel.free"), &gib1(e.ram_free), "GB", if e.ram_free < 3 << 30 { O_AMBER } else { level(pct) });
            y += row;
            left_pair(&mut c, y, tr("panel.game"), &gib1(e.ram_process), "GB");
            right_pair(&mut c, y, tr("panel.commit_left"), &gib1(e.commit_left), "GB", O_WHITE);
            y += row;
        }
        if minis && e.ram_history.len() > 1 {
            spark(&mut c, y - 8.0, &e.ram_history, "RAM/PC", [0, 0, 0]);
            y += 18.0;
        }
    }

    if panels::shows(Part::Pipelines) {
        group(&mut c, &mut y);
        left_pair(&mut c, y, tr("panel.pipelines"), &grouped(e.pipelines), "");
        match e.compiling {
            Some((making, queued)) => right_pair(&mut c, y, tr("panel.shaders"), &larp_core::i18n::format("panel.compiling", &[&(making + queued)]), "", O_AMBER),
            None => right_pair(&mut c, y, tr("panel.shaders"), tr("panel.ready"), "", O_OFF),
        }
        y += row;
    }

    if panels::shows(Part::Submit) {
        // The frame's time on one bar against the frame: preparing (title memory copies apart),
        // waiting for the card, copying back, and the rest outside the submissions.
        group(&mut c, &mut y);
        let [cpu, copy, wait, back, sleep, present] = e.submit;
        let frame = (s.frame_ms as f32).max(0.001);
        let parts = [
            (tr("panel.copies"), copy, [255u8, 146, 72]),
            (tr("panel.preparing"), (cpu - copy).max(0.0), O_CYAN),
            (tr("panel.waiting_gpu"), wait, [184, 124, 255]),
            (tr("panel.copy_back"), back, [96, 206, 124]),
            (tr("panel.reflex_sleep"), sleep, [86, 156, 255]),
            (tr("panel.present"), present, [236, 206, 76]),
            (tr("panel.outside"), (frame - cpu - wait - back - sleep - present).max(0.0), [136, 140, 150]),
        ];
        heading(&mut c, y, tr("panel.submit"));
        text(&mut c, right, y, 15.0, 400, O_LABEL, Align::Right, &larp_core::i18n::format("panel.of_ms", &[&format!("{frame:.1}")]));
        y += 14.0;
        let bar_w = BOX_W - 2.0 * pad;
        let mut at = pad;
        c.rect(pad * k, y * k, bar_w * k, 9.0 * k, O_WHITE, 0.10);
        for (_, ms, colour) in parts {
            let len = bar_w * (ms / frame).min(1.0);
            c.rect(at * k, y * k, len * k, 9.0 * k, colour, 0.95);
            at += len;
        }
        y += 22.0;
        let half = (BOX_W - 2.0 * pad) / 2.0;
        for (i, (name, ms, colour)) in parts.iter().enumerate() {
            let x0 = pad + if i % 2 == 0 { 0.0 } else { half + 6.0 };
            let x1 = x0 + half - 6.0;
            c.rect(x0 * k, (y - 4.0) * k, 8.0 * k, 8.0 * k, *colour, 1.0);
            text(&mut c, x0 + 12.0, y, 15.0, 400, O_LABEL, Align::Left, name);
            text(&mut c, x1, y, 15.0, 600, O_WHITE, Align::Right, &format!("{ms:.1} ms"));
            if i % 2 == 1 || i + 1 == parts.len() {
                y += 19.0;
            }
        }
    }

    // The graphs: the large panel's own, drawn smaller (`paint::bottom_graphs`), its bar cut in
    // two and the halves one over the other.
    let fps_graph = panels::shows(Part::FpsGraph);
    let frame_graph = panels::shows(Part::FrameGraph);
    if fps_graph || frame_graph {
        cuts.push(y);
        rule(&mut c, y);
        y += 8.0;
    }
    // Each half as wide as the box; letters a little larger than the width alone gives.
    for (on, from, to) in [(fps_graph, 20.0f32, 776.0f32), (frame_graph, 762.0, 1672.0)] {
        if !on {
            continue;
        }
        let kx = BOX_W * k / (to - from);
        // (Flatter than the large panel's, its letters as large: more room for the rest.)
        let kg = kx * 0.7;
        let full_w = (1672.0 * kx).ceil() as u32;
        let bar_h = ((921.0 - 668.0) * kg).ceil() as u32;
        let mut bar = Canvas::new(full_w, bar_h);
        bar.k = kg;
        super::paint::bottom_graphs(&mut bar, s, kx, kg, -668.0 * kg, true, 1.6);
        // Only this half's own drawing: what the other graph's letters reach into is cleared.
        let keep = if from < 700.0 { (0.0, 770.0) } else { (765.0, 1672.0) };
        let (l, r) = ((keep.0 * kx) as u32, ((keep.1 * kx) as u32).min(full_w));
        for row in 0..bar_h {
            for col in (0..l).chain(r..full_w) {
                let at = ((row * full_w + col) * 4) as usize;
                bar.px[at..at + 4].fill(0);
            }
        }
        let x0 = (from * kx) as u32;
        let top = (y * k).round() as u32;
        for row in 0..bar_h.min(c.h.saturating_sub(top)) {
            for col in 0..w.min(full_w.saturating_sub(x0)) {
                let src = (((row * full_w) + x0 + col) * 4) as usize;
                let dst = ((((top + row) * w) + col) * 4) as usize;
                c.px[dst..dst + 4].copy_from_slice(&bar.px[src..src + 4]);
            }
        }
        y += bar_h as f32 / k + 6.0;
    }
    y += 6.0;

    if panels::shows(Part::Cost) {
        text(&mut c, right, y, 12.0, 400, O_OFF, Align::Right, &larp_core::i18n::format("panel.cost", &[&format!("{:.1}", e.paint_ms)]));
        y += 16.0;
    }

    // Cut to what was painted.
    let h = ((y * k).round() as u32).min(c.h);
    c.px.truncate((w * h * 4) as usize);
    c.h = h;
    c.cuts = cuts.into_iter().map(|v| (v * k).round() as u32).collect();
    c
}

/// A panel text in the menu's language (`locales/*.json`, `panel.*`).
fn tr(key: &'static str) -> &'static str {
    larp_core::i18n::text(key)
}
