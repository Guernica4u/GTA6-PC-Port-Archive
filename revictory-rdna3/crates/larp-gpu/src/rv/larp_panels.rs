//! larp's own panels (its settings menu, F10; its performance panel, F9;
//! the pipelines' progress) drawn in ReVictory's look: the same rows and
//! words larp makes (`crate::overlay` `Panel`), laid out on its grid of
//! columns, in the drawer's colours, type and accents, by egui. larp's menu
//! logic, keys and pad are its own as before; only the drawing is ours.
//! `LARP_RV_STYLE=0` leaves them in larp's own look.

use egui::{Align2, Color32, FontId, Pos2, Rect, Stroke, StrokeKind, pos2, vec2};

use super::ui::{
    BORDER_GLASS, DIM, DRAWER_BG, FAINT, GLASS_PANEL, GLASS_PANEL_HOVER, ROSE, ROSE_TEXT, TEAL,
    TEXT,
};
use crate::overlay::{At, Band, Panel, Tone};

/// Whether larp's panels are drawn in our look (`LARP_RV_STYLE`, on unless
/// `0`; with the overlay on).
pub(crate) fn on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    super::enabled()
        && *ON.get_or_init(|| std::env::var_os("LARP_RV_STYLE").is_none_or(|v| v != "0"))
}

/// Whether any of larp's panels is to be drawn by us now.
pub(crate) fn shown() -> bool {
    on() && crate::overlay::shown() && !crate::overlay::shown_panels().is_empty()
}

/// The colour of a tone.
fn tone(tone: Tone) -> Color32 {
    match tone {
        Tone::Heading => ROSE_TEXT,
        Tone::Text => TEXT,
        Tone::Dim => DIM,
        Tone::Value => TEXT,
        Tone::Fixed => FAINT,
        Tone::Now => TEAL,
        Tone::Later => ROSE,
        Tone::Rgb([r, g, b]) => Color32::from_rgb(r, g, b),
    }
}

/// Sizes of the grid, in points: a column, a row and the thinner rows.
struct Grid {
    column: f32,
    row: f32,
    font: f32,
}

impl Grid {
    fn of(at: At) -> Grid {
        match at {
            At::Middle => Grid {
                column: 8.4,
                row: 21.0,
                font: 14.0,
            },
            At::Corner | At::Top => Grid {
                column: 7.2,
                row: 17.0,
                font: 12.0,
            },
        }
    }

    fn height(&self, band: &Band) -> f32 {
        match band {
            Band::Title => self.row * 1.4,
            Band::Rule => self.row * 0.5,
            Band::Head => self.row * 1.7,
            Band::Meter { thick, .. } => f32::from(*thick).max(4.0) + 6.0,
            Band::Bars(_) => self.row * 2.0,
            Band::Plain | Band::Selected => self.row,
        }
    }
}

/// Draws the panels shown, each at its place.
pub(crate) fn draw(ctx: &egui::Context) {
    for (at, panel) in crate::overlay::shown_panels() {
        draw_one(ctx, at, &panel);
    }
}

fn draw_one(ctx: &egui::Context, at: At, panel: &Panel) {
    let grid = Grid::of(at);
    let pad = 14.0;
    let width = f32::from(panel.columns) * grid.column + 2.0 * pad;
    let height: f32 = panel.rows.iter().map(|r| grid.height(&r.band)).sum::<f32>() + 2.0 * pad;
    let screen = ctx.content_rect();
    let min = match at {
        At::Middle => pos2(
            screen.center().x - width / 2.0,
            (screen.center().y - height / 2.0).max(14.0),
        ),
        At::Corner => pos2(screen.left() + 14.0, screen.top() + 14.0),
        At::Top => pos2(screen.center().x - width / 2.0, screen.top() + 14.0),
    };
    let rect = Rect::from_min_size(min, vec2(width, height));
    let id = egui::Id::new(("larp panel", at as u8));
    egui::Area::new(id)
        .fixed_pos(rect.min)
        .order(egui::Order::Foreground)
        .interactable(false)
        .show(ctx, |ui| {
            let p = ui.painter();
            // The drawer's matte surface, hairline and amber top rule.
            p.rect(
                rect,
                2.0,
                DRAWER_BG,
                Stroke::new(1.0f32, BORDER_GLASS),
                StrokeKind::Inside,
            );
            p.rect_filled(
                Rect::from_min_size(rect.left_top(), vec2(rect.width(), 2.0)),
                0.0,
                ROSE,
            );
            let inner_left = rect.left() + pad;
            let inner_right = rect.right() - pad;
            let mut y = rect.top() + pad;
            for row in &panel.rows {
                let h = grid.height(&row.band);
                let band =
                    Rect::from_min_max(pos2(rect.left() + 1.0, y), pos2(rect.right() - 1.0, y + h));
                let at_column = |c: u16| inner_left + f32::from(c) * grid.column;
                let text = |p: &egui::Painter, pos: Pos2, s: &str, size: f32, color: Color32| {
                    p.text(pos, Align2::LEFT_CENTER, s, FontId::monospace(size), color);
                };
                match &row.band {
                    Band::Title => {
                        let mark = Rect::from_min_size(
                            pos2(inner_left, band.center().y - 7.0),
                            vec2(3.0, 14.0),
                        );
                        p.rect_filled(mark, 0.0, ROSE);
                        for s in &row.spans {
                            let x = at_column(s.column) + 10.0;
                            text(
                                p,
                                pos2(x, band.center().y),
                                &s.text.to_uppercase(),
                                grid.font,
                                if s.tone == Tone::Text {
                                    TEXT
                                } else {
                                    tone(s.tone)
                                },
                            );
                        }
                        p.line_segment(
                            [
                                pos2(inner_left, band.bottom() - 1.0),
                                pos2(inner_right, band.bottom() - 1.0),
                            ],
                            Stroke::new(1.0f32, BORDER_GLASS),
                        );
                    }
                    Band::Selected => {
                        p.rect_filled(band, 0.0, GLASS_PANEL_HOVER);
                        p.rect_filled(
                            Rect::from_min_size(band.min, vec2(2.0, band.height())),
                            0.0,
                            ROSE,
                        );
                        for s in &row.spans {
                            text(
                                p,
                                pos2(at_column(s.column), band.center().y),
                                &s.text,
                                grid.font,
                                tone(s.tone),
                            );
                        }
                    }
                    Band::Rule => {
                        p.line_segment(
                            [
                                pos2(inner_left, band.center().y),
                                pos2(inner_right, band.center().y),
                            ],
                            Stroke::new(1.0f32, BORDER_GLASS),
                        );
                    }
                    Band::Head => {
                        let mut spans = row.spans.iter();
                        if let Some(first) = spans.next() {
                            text(
                                p,
                                pos2(at_column(first.column), band.center().y),
                                &first.text,
                                grid.font * 1.8,
                                tone(first.tone),
                            );
                        }
                        for s in spans {
                            text(
                                p,
                                pos2(at_column(s.column), band.center().y + grid.font * 0.25),
                                &s.text,
                                grid.font,
                                tone(s.tone),
                            );
                        }
                    }
                    Band::Bars(bars) => {
                        let well = Rect::from_min_max(
                            pos2(inner_left, band.top() + 2.0),
                            pos2(inner_right, band.bottom() - 2.0),
                        );
                        p.rect_filled(well, 0.0, GLASS_PANEL);
                        let n = bars.len().max(1) as f32;
                        let w = well.width() / n;
                        for (i, (level, t)) in bars.iter().enumerate() {
                            let bh = well.height() * f32::from(*level) / 255.0;
                            let x = well.left() + i as f32 * w;
                            p.rect_filled(
                                Rect::from_min_max(
                                    pos2(x, well.bottom() - bh),
                                    pos2(x + (w - 1.0).max(1.0), well.bottom()),
                                ),
                                0.0,
                                tone(*t),
                            );
                        }
                    }
                    Band::Meter { parts, mark, thick } => {
                        let th = f32::from(*thick).max(4.0);
                        let track = Rect::from_min_max(
                            pos2(inner_left, band.top() + 1.0),
                            pos2(inner_right, band.top() + 1.0 + th),
                        );
                        p.rect_filled(track, 1.0, GLASS_PANEL);
                        let mut x = track.left();
                        for (len, [r, g, b]) in parts {
                            let w = track.width() * f32::from(*len) / 65_535.0;
                            p.rect_filled(
                                Rect::from_min_max(
                                    pos2(x, track.top()),
                                    pos2((x + w).min(track.right()), track.bottom()),
                                ),
                                0.0,
                                Color32::from_rgb(*r, *g, *b),
                            );
                            x += w;
                        }
                        if let Some(m) = mark {
                            let mx = track.left() + track.width() * f32::from(*m) / 65_535.0;
                            p.line_segment(
                                [pos2(mx, band.top()), pos2(mx, band.bottom())],
                                Stroke::new(1.5f32, TEXT),
                            );
                        }
                    }
                    Band::Plain => {
                        for s in &row.spans {
                            text(
                                p,
                                pos2(at_column(s.column), band.center().y),
                                &s.text,
                                grid.font,
                                tone(s.tone),
                            );
                        }
                    }
                }
                y += h;
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_have_their_heights() {
        let g = Grid::of(At::Middle);
        assert!(g.height(&Band::Title) > g.height(&Band::Plain));
        assert!(g.height(&Band::Rule) < g.height(&Band::Plain));
        assert_eq!(
            g.height(&Band::Meter {
                parts: Vec::new(),
                mark: None,
                thick: 2
            }),
            10.0
        );
        assert_eq!(tone(Tone::Rgb([1, 2, 3])), Color32::from_rgb(1, 2, 3));
    }
}
