//! The small performance panel: one line in the style of the others, the frame rate (and with frame
//! generation the rate shown), then unless hidden the frame time and the 1 % low.

use super::super::panels::{self, Part};
use super::canvas::{Align, Canvas};
use super::paint::{O_CYAN, O_LABEL, O_WHITE, Snapshot};

/// The reference's height: layouts are drawn for a screen of this many pixels and scaled to the
/// screen's own.
const REF_H: f32 = 941.0;

/// The labels' size against the figures', so that their capitals are as tall as the figures.
const LABEL_SIZE: f32 = 1.2;

/// Reference units to pixels for a screen `height` high.
pub(super) fn scale(height: u32) -> f32 {
    (height as f32 / REF_H).max(0.5)
}

/// The small panel: one line in the medium panel's style, the frame rate (and with frame
/// generation the rate shown), then unless hidden the frame time and the 1 % low.
pub(super) fn paint(s: &Snapshot, height: u32) -> Canvas {
    let k = scale(height) * panels::scale();
    // The sections: a figure, its label, whether the label comes first, and the digits its room
    // is kept for (more digits make the panel grow, fewer do not make it shrink).
    struct Section {
        figure: String,
        colour: [u8; 3],
        label: &'static str,
        label_first: bool,
        digits: usize,
    }
    let mut sections = vec![Section {
        figure: format!("{:.0}", s.fps),
        colour: O_WHITE,
        label: "FPS",
        label_first: false,
        digits: 2,
    }];
    if s.generation.0 > 1 {
        sections.push(Section {
            figure: format!("{:.0}", s.screen_fps),
            colour: O_CYAN,
            label: "FG",
            label_first: true,
            digits: 3,
        });
    }
    if panels::shows(Part::SmallDetail) {
        sections.push(Section {
            figure: format!("{:.1}", s.frame_ms),
            colour: O_WHITE,
            label: "ms",
            label_first: false,
            digits: 3,
        });
        if s.counted {
            sections.push(Section {
                figure: format!("{:.0}", s.low1_fps),
                colour: O_WHITE,
                label: "1%",
                label_first: true,
                digits: 2,
            });
        }
    }
    let size = 18.0;
    let pad = 14.0;
    // Between a figure and its label, the same everywhere; between sections, more.
    let inner = 6.0;
    let between = 22.0;
    // Drawn on a wide picture first, then cut to what it took: the same room at both ends.
    let h = ((16.0 + 18.0) * k).ceil() as u32;
    let mut c = Canvas::new((1400.0 * k).ceil() as u32, h);
    c.k = k;
    // (Each text's middle on the box's: the figures are drawn larger than the size asked,
    // `canvas::FIGURES`, and Bahnschrift sits a little lower in its cell.)
    let figure_top = ((8.0 + 9.0) - 1.5 - size * super::canvas::FIGURES * 0.62) * k;
    // The labels' capitals as tall as the figures.
    let label_size = size * LABEL_SIZE;
    let label_top = ((8.0 + 9.0) - label_size * 0.62) * k;
    let digit = ('0'..='9')
        .map(|d| c.measure(size * k, 600, &d.to_string()))
        .fold(0.0, f32::max);
    let dot = c.measure(size * k, 600, ".");
    let mut x = pad;
    for (i, sec) in sections.iter().enumerate() {
        if i > 0 {
            x += between;
        }
        // The figure's room: as wide as the widest figures of its kind, so that the panel keeps
        // its width while the numbers move.
        let dots = sec.figure.matches('.').count() as f32;
        let own = c.measure(size * k, 600, &sec.figure);
        let room = (digit * sec.digits as f32 + dot * dots).max(own) / k;
        let label = c.measure(label_size * k, 400, sec.label) / k;
        if sec.label_first {
            c.text(x * k, label_top, label_size * k, 400, O_LABEL, 1.0, Align::Left, sec.label);
            x += label + inner;
            c.text(x * k, figure_top, size * k, 600, sec.colour, 1.0, Align::Left, &sec.figure);
            x += room;
        } else {
            c.text((x + room) * k, figure_top, size * k, 600, sec.colour, 1.0, Align::Right, &sec.figure);
            x += room + inner;
            c.text(x * k, label_top, label_size * k, 400, O_LABEL, 1.0, Align::Left, sec.label);
            x += label;
        }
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
