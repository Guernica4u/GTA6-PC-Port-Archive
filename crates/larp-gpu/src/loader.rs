//! `LARP_LOADER=line`: the pipelines' progress as a line of text instead of
//! the bar at the top.
//!
//! While the title is held at its start the line stands in the bottom left
//! corner (a spinner, then "Precompiling shaders, please wait (x%)"); later
//! batches show it in the bottom right ("Compiling shaders (x%)"). Its
//! letters are the title's own font, read from the font library movie as
//! the title loads it ([`font_movie`]), so nothing of the title's ships with
//! larp; until it is read, only the spinner shows.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

/// Sizes are given for a 1440 high output and scale with its height.
const AT_HEIGHT: f32 = 1440.0;
/// The title's button prompts' baseline and margin: 35 of 1440 from the
/// bottom and the side.
const PROMPT_MARGIN: f32 = 35.0;
/// Capitals are this much of the em in the title's art deco face.
const CAP_OF_EM: f32 = 0.71;

/// Whether `LARP_LOADER=line` is asked for, in place of the bar.
pub fn wanted() -> bool {
    static WANTED: OnceLock<bool> = OnceLock::new();
    *WANTED.get_or_init(|| std::env::var("LARP_LOADER").is_ok_and(|v| v.trim() == "line"))
}

/// How tall the line's capitals are on a 1440 high output, pixels: small, as
/// other games' shader lines (the title's own button prompts' are 24).
const CAP_HEIGHT: f32 = 12.0;

/// The line's words: while the title is `held` the shaders are made ahead
/// of play (precompiled, also those from the cache); later batches are made
/// as play needs them.
fn line_words(held: bool, percent: u32) -> String {
    if held {
        format!("Precompiling shaders, please wait ({percent}%)")
    } else {
        format!("Compiling shaders ({percent}%)")
    }
}

/// The characters the line is written with.
const LINE_CHARS: &str = "Precompiling Compiling shaders, please wait (0123456789%)";

/// The title's font the line is written in, as its font library names it.
const FONT_NAME: &str = "gta_art_deco_regular";

/// The title's font for the line, once read from its font library.
static GAME_FONT: OnceLock<larp_formats::gfx::font::Font> = OnceLock::new();

/// Looks in a movie the title has loaded for its font ([`FONT_NAME`]) and
/// keeps the line's glyphs from the first that has them. Called for every
/// movie the streaming store hands over, on its thread, with the movie
/// readable for the call, until the font is read.
pub fn font_movie(bytes: &[u8]) {
    if GAME_FONT.get().is_some() || !wanted() {
        return;
    }
    // Only a movie that has the font's name in it is parsed: the others go
    // by with one scan of their bytes.
    let name = FONT_NAME.as_bytes();
    if !bytes.windows(name.len()).any(|w| w == name) {
        return;
    }
    let Some(movie) = larp_formats::gfx::Movie::parse(bytes) else {
        return;
    };
    let Some(font) = movie.font(FONT_NAME, LINE_CHARS) else {
        return;
    };
    let missing: String = LINE_CHARS
        .chars()
        .filter(|c| *c != ' ' && !font.glyphs.contains_key(c))
        .collect();
    if !missing.is_empty() {
        tracing::warn!(font = FONT_NAME, %missing, "loader: the title's font lacks letters of the line");
        return;
    }
    tracing::info!(
        font = FONT_NAME,
        glyphs = font.glyphs.len(),
        "loader: the line is written in the title's font"
    );
    let _ = GAME_FONT.set(font);
}

/// A line of text as its cover (0..1) and where its baseline is, rows down.
struct Caption {
    w: usize,
    h: usize,
    cover: Vec<f32>,
    baseline: usize,
}

/// Fills the outline `segments` (lines in pixels, even-odd) on a `w` x `h`
/// grid: four rows of samples to a pixel, each covering exactly across.
fn fill(w: usize, h: usize, segments: &[[f32; 4]]) -> Vec<f32> {
    const ROWS: usize = 4;
    let weight = 1.0 / ROWS as f32;
    let mut cover = vec![0.0f32; w * h];
    let mut xs: Vec<f32> = Vec::new();
    for sub in 0..h * ROWS {
        let y = (sub as f32 + 0.5) / ROWS as f32;
        xs.clear();
        for &[x0, y0, x1, y1] in segments {
            if (y0 <= y) != (y1 <= y) {
                xs.push(x0 + (y - y0) * (x1 - x0) / (y1 - y0));
            }
        }
        xs.sort_by(f32::total_cmp);
        let row = &mut cover[(sub / ROWS) * w..(sub / ROWS + 1) * w];
        for pair in xs.chunks_exact(2) {
            let (a, b) = (pair[0].clamp(0.0, w as f32), pair[1].clamp(0.0, w as f32));
            if b <= a {
                continue;
            }
            let (ia, ib) = (a as usize, b as usize);
            if ia == ib {
                row[ia.min(w - 1)] += (b - a) * weight;
                continue;
            }
            row[ia] += (ia as f32 + 1.0 - a) * weight;
            for v in &mut row[ia + 1..ib.min(w)] {
                *v += weight;
            }
            if ib < w {
                row[ib] += (b - ib as f32) * weight;
            }
        }
    }
    for v in &mut cover {
        *v = v.min(1.0);
    }
    cover
}

/// `text` in the title's font, its em `em` pixels; `None` until the font is read.
fn game_text(text: &str, em: f32) -> Option<Caption> {
    use larp_formats::gfx::{Edge, Point, font::EM};
    let font = GAME_FONT.get()?;
    let k = em / EM as f32;
    let ascent = if font.ascent > 0 {
        font.ascent as f32 * k
    } else {
        em * 0.9
    };
    let descent = if font.descent > 0 {
        font.descent as f32 * k
    } else {
        em * 0.25
    };
    let pad = 2.0;
    let baseline = (ascent + pad).ceil();
    let mut segments = Vec::new();
    let mut pen = pad;
    for c in text.chars() {
        let Some(g) = font.glyphs.get(&c) else {
            pen += em * 0.25;
            continue;
        };
        let at = |p: Point| (pen + p.x as f32 * k, baseline + p.y as f32 * k);
        for contour in &g.contours {
            let mut from = at(contour.start);
            for edge in &contour.edges {
                match *edge {
                    Edge::Line(to) => {
                        let to = at(to);
                        segments.push([from.0, from.1, to.0, to.1]);
                        from = to;
                    }
                    Edge::Curve { control, to } => {
                        let (c, to) = (at(control), at(to));
                        let mut last = from;
                        for i in 1..=8 {
                            let t = i as f32 / 8.0;
                            let u = 1.0 - t;
                            let p = (
                                u * u * from.0 + 2.0 * u * t * c.0 + t * t * to.0,
                                u * u * from.1 + 2.0 * u * t * c.1 + t * t * to.1,
                            );
                            segments.push([last.0, last.1, p.0, p.1]);
                            last = p;
                        }
                        from = to;
                    }
                }
            }
            // Closed whether or not the last edge came back.
            let start = at(contour.start);
            if (from.0 - start.0).abs() > 0.01 || (from.1 - start.1).abs() > 0.01 {
                segments.push([from.0, from.1, start.0, start.1]);
            }
        }
        pen += g.advance as f32 * k;
    }
    let (w, h) = (
        (pen + pad).ceil() as usize,
        (baseline + descent + pad).ceil() as usize,
    );
    Some(Caption {
        w,
        h,
        cover: fill(w, h, &segments),
        baseline: baseline as usize,
    })
}

/// The words last made, by which side they stand on, their percent and em:
/// the text changes only with the percent, while the spinner turns every
/// tick and the fade only scales the finished cover.
static WORDS: Mutex<Option<((bool, u32, u32), Arc<Caption>)>> = Mutex::new(None);

/// The line's words at `percent` for the side `right`, made once for each
/// percent; `None` until the font is read.
fn words(right: bool, percent: u32, em: f32) -> Option<Arc<Caption>> {
    let key = (right, percent, em.to_bits());
    let mut last = WORDS.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((at, words)) = last.as_ref()
        && *at == key
    {
        return Some(words.clone());
    }
    let words = Arc::new(game_text(&line_words(!right, percent), em)?);
    *last = Some((key, words.clone()));
    Some(words)
}

/// Spreads `cover` (`w` x `h`) by a box blur of radius `r`, twice.
fn blurred(cover: &[f32], w: usize, h: usize, r: usize) -> Vec<f32> {
    let mut out = cover.to_vec();
    let r = r as isize;
    let mut across = vec![0.0f32; w * h];
    for _ in 0..2 {
        for y in 0..h {
            for x in 0..w {
                let (a, b) = (
                    (x as isize - r).max(0) as usize,
                    ((x as isize + r) as usize).min(w - 1),
                );
                across[y * w + x] =
                    out[y * w + a..=y * w + b].iter().sum::<f32>() / (2 * r + 1) as f32;
            }
        }
        for y in 0..h {
            for x in 0..w {
                let (a, b) = (
                    (y as isize - r).max(0) as usize,
                    ((y as isize + r) as usize).min(h - 1),
                );
                out[y * w + x] =
                    (a..=b).map(|yy| across[yy * w + x]).sum::<f32>() / (2 * r + 1) as f32;
            }
        }
    }
    out
}

/// The line for an output `height` high: a spinner (turned by `t`, seconds)
/// and the words, white with a soft dark shadow, against the bottom left
/// corner or, if `right`, the bottom right one, `solid` (0..1) over the
/// frame. The picture reaches the output's edges there, so its margins are
/// its own.
fn paint(
    height: u32,
    percent: u32,
    t: f32,
    right: bool,
    solid: f32,
) -> Option<(u32, u32, Vec<[u8; 4]>)> {
    let s = height as f32 / AT_HEIGHT;
    let em = CAP_HEIGHT / CAP_OF_EM * s;
    let words = words(right, percent.min(100), em);
    let cap = (em * CAP_OF_EM).max(4.0);
    let margin = (PROMPT_MARGIN * s).round() as usize;
    let blur = ((3.0 * s).ceil() as usize).max(1);
    let gap = (cap * 0.9).round() as usize;
    // The spinner's width: a little over one and a half capitals (as other games' shader lines).
    let d = (cap * 1.25 * 1.25).round() as usize;
    let base = words.as_ref().map_or(0, |c| c.baseline).max(d) + 3 * blur;
    // The margin on the side the line stands against; room for the shadow on the other.
    let (lead, tail) = if right {
        (3 * blur, margin)
    } else {
        (margin, 3 * blur)
    };
    let (w, h) = (
        lead + d + words.as_ref().map_or(0, |c| gap + c.w) + tail,
        base + margin,
    );
    let mut cover = vec![0.0f32; w * h];
    if let Some(c) = &words {
        let (x0, y0) = (lead + d + gap, base - c.baseline);
        for y in 0..c.h.min(h - y0) {
            for x in 0..c.w {
                cover[(y0 + y) * w + x0 + x] = c.cover[y * c.w + x];
            }
        }
    }
    // The spinner: a faint ring with a bright arc going round, tapering behind.
    let (cx, cy) = (lead as f32 + d as f32 / 2.0, base as f32 - cap / 2.0);
    let (r, thick) = (d as f32 / 2.0 - 1.0, (d as f32 * 0.13).max(1.5));
    let head = (t * std::f32::consts::TAU * 1.1).rem_euclid(std::f32::consts::TAU);
    for y in 0..h {
        for x in 0..w {
            let (dx, dy) = (x as f32 + 0.5 - cx, y as f32 + 0.5 - cy);
            let ring = (thick / 2.0 + 0.5 - ((dx * dx + dy * dy).sqrt() - (r - thick / 2.0)).abs())
                .clamp(0.0, 1.0);
            if ring <= 0.0 {
                continue;
            }
            let behind =
                (head - dy.atan2(dx)).rem_euclid(std::f32::consts::TAU) / std::f32::consts::TAU;
            let arc = if behind < 0.35 {
                1.0 - behind / 0.35
            } else {
                0.0
            };
            let v = &mut cover[y * w + x];
            *v = v.max(ring * (0.22 + 0.78 * arc));
        }
    }
    // The shadow: the cover spread and moved down a little, under the white.
    let down = blur / 2;
    let mut moved = vec![0.0f32; w * h];
    for y in down..h {
        moved[y * w..(y + 1) * w].copy_from_slice(&cover[(y - down) * w..(y - down + 1) * w]);
    }
    let shadow = blurred(&moved, w, h, blur);
    let px = cover
        .iter()
        .zip(&shadow)
        .map(|(&white, &dark)| {
            // White over black, premultiplied, then straight alpha in display values.
            let (white, dark) = (white * 0.95 * solid, (dark * 2.2).min(0.85) * solid);
            let a = white + dark * (1.0 - white);
            if a <= 1.0 / 512.0 {
                return [0; 4];
            }
            let c = ((white / a).clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
            [c, c, c, (a.clamp(0.0, 1.0) * 255.0 + 0.5) as u8]
        })
        .collect();
    Some((w as u32, h as u32, px))
}

/// Seconds since the line first showed.
fn now() -> f32 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_secs_f32()
}

/// Shows, so that a line that ends does not take away a newer one.
static SHOWN: AtomicU64 = AtomicU64::new(0);
/// Whether the line shows.
static LINE_SHOWN: AtomicBool = AtomicBool::new(false);
/// The output's height the overlay last asked the line for.
static HEIGHT: AtomicU32 = AtomicU32::new(0);

/// Shows the line at `percent`, painted here (on the caller's thread) for
/// the output last drawn on, so that the present only copies the pixels:
/// painting there took milliseconds out of every frame the spinner turned.
fn put(percent: u32, right: bool, solid: f32) {
    let t = now();
    let last = HEIGHT.load(Ordering::Relaxed);
    let painted = if last == 0 {
        None
    } else {
        paint(last, percent, t, right, solid).map(|p| (last, Arc::new(p)))
    };
    let painter: crate::overlay::Painter = Arc::new(move |_, h| {
        HEIGHT.store(h, Ordering::Relaxed);
        match &painted {
            Some((at, p)) if *at == h => Some((p.0, p.1, p.2.clone())),
            _ => paint(h, percent, t, right, solid),
        }
    });
    LINE_SHOWN.store(true, Ordering::Relaxed);
    crate::overlay::show_loader_text(painter, right);
}

/// Shows `made` of `of`: bottom left while the title is `held`, else bottom
/// right. Called again for each turn of the spinner.
pub(crate) fn show(made: u64, of: u64, held: bool) {
    SHOWN.fetch_add(1, Ordering::Relaxed);
    let percent = if of == 0 {
        100
    } else {
        (made.min(of) * 100 / of) as u32
    };
    put(percent, !held, 1.0);
}

/// How long 100% stays before the line fades, and how long the fade takes.
const DONE_FOR: Duration = Duration::from_millis(300);
const FADE_FOR: Duration = Duration::from_millis(500);

/// Shows 100% for a moment, then fades the line out (unless shown again).
/// Called once the title has its input back, so the fade never holds it.
pub(crate) fn finish(held: bool) {
    let number = SHOWN.fetch_add(1, Ordering::Relaxed) + 1;
    put(100, !held, 1.0);
    let hide = || {
        if LINE_SHOWN.swap(false, Ordering::Relaxed) {
            crate::overlay::hide_loader_text();
        }
    };
    let ended = std::thread::Builder::new()
        .name("larp-loader-fade".into())
        .spawn(move || {
            std::thread::sleep(DONE_FOR);
            let from = Instant::now();
            while SHOWN.load(Ordering::Relaxed) == number {
                let gone = from.elapsed().as_secs_f32() / FADE_FOR.as_secs_f32();
                if gone >= 1.0 {
                    hide();
                    return;
                }
                // Eased out: quick at first, settling at nothing.
                put(100, !held, (1.0 - gone) * (1.0 - gone));
                std::thread::sleep(Duration::from_millis(33));
            }
        });
    if ended.is_err() {
        hide();
    }
}
