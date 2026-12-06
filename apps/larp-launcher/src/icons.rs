//! Crisp vector icons rendered via `egui::Painter` with a consistent 1.6px stroke width.
//! Avoids structural emojis across navigation, buttons, and status indicators.
//!
//! Copyright (C) 2026 Larp contributors (GPL-3.0-or-later).

use eframe::egui::{self, Color32, Pos2, Rect, Stroke, pos2, vec2};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Icon {
    Overview,
    Folders,
    Diagnostics,
    Play,
    Download,
    ShieldCheck,
    AlertTriangle,
    Trash,
    Globe,
    ExternalLink,
    Archive,
    Chip,
    Close,
    DropFolder,
    Sun,
    Moon,
    Monitor,
    Sliders,
}

const STROKE_W: f32 = 1.6;

pub fn draw(painter: &egui::Painter, rect: Rect, icon: Icon, color: Color32) {
    let s = rect.width().min(rect.height());
    let c = rect.center();
    let stroke = Stroke::new(STROKE_W, color);
    let p = |nx: f32, ny: f32| -> Pos2 { pos2(c.x + (nx - 0.5) * s, c.y + (ny - 0.5) * s) };

    match icon {
        Icon::Overview => {
            // 2x2 rounded grid tiles
            let gap = s * 0.08;
            let cell = s * 0.30;
            for &(dx, dy) in &[(-1.0, -1.0), (1.0, -1.0), (-1.0, 1.0), (1.0, 1.0)] {
                let offset = vec2(dx * (cell * 0.5 + gap * 0.5), dy * (cell * 0.5 + gap * 0.5));
                let r = Rect::from_center_size(c + offset, vec2(cell, cell));
                painter.rect_stroke(r, 2.0_f32, stroke, egui::StrokeKind::Middle);
            }
        }
        Icon::Folders | Icon::DropFolder => {
            let pts = [
                p(0.12, 0.28),
                p(0.40, 0.28),
                p(0.48, 0.36),
                p(0.88, 0.36),
                p(0.88, 0.78),
                p(0.12, 0.78),
            ];
            painter.add(egui::Shape::closed_line(pts.to_vec(), stroke));
            if icon == Icon::DropFolder {
                painter.line_segment([p(0.50, 0.46), p(0.50, 0.68)], stroke);
                painter.line_segment([p(0.41, 0.59), p(0.50, 0.68)], stroke);
                painter.line_segment([p(0.59, 0.59), p(0.50, 0.68)], stroke);
            }
        }
        Icon::Diagnostics => {
            // Pulse / ECG line
            let pts = [
                p(0.08, 0.52),
                p(0.28, 0.52),
                p(0.40, 0.22),
                p(0.58, 0.80),
                p(0.72, 0.44),
                p(0.82, 0.52),
                p(0.92, 0.52),
            ];
            painter.add(egui::Shape::line(pts.to_vec(), stroke));
        }
        Icon::Play => {
            let pts = [p(0.26, 0.18), p(0.82, 0.50), p(0.26, 0.82)];
            painter.add(egui::Shape::convex_polygon(
                pts.to_vec(),
                color,
                Stroke::NONE,
            ));
        }
        Icon::Download => {
            painter.line_segment([p(0.50, 0.16), p(0.50, 0.62)], stroke);
            painter.line_segment([p(0.32, 0.46), p(0.50, 0.64)], stroke);
            painter.line_segment([p(0.68, 0.46), p(0.50, 0.64)], stroke);
            painter.add(egui::Shape::line(
                vec![p(0.18, 0.70), p(0.18, 0.82), p(0.82, 0.82), p(0.82, 0.70)],
                stroke,
            ));
        }
        Icon::ShieldCheck => {
            let shield = [
                p(0.50, 0.12),
                p(0.84, 0.24),
                p(0.80, 0.56),
                p(0.50, 0.86),
                p(0.20, 0.56),
                p(0.16, 0.24),
            ];
            painter.add(egui::Shape::closed_line(shield.to_vec(), stroke));
            painter.add(egui::Shape::line(
                vec![p(0.35, 0.50), p(0.46, 0.62), p(0.66, 0.39)],
                stroke,
            ));
        }
        Icon::AlertTriangle => {
            let tri = [p(0.50, 0.15), p(0.88, 0.82), p(0.12, 0.82)];
            painter.add(egui::Shape::closed_line(tri.to_vec(), stroke));
            painter.line_segment([p(0.50, 0.40), p(0.50, 0.60)], stroke);
            painter.circle_filled(p(0.50, 0.71), s * 0.045, color);
        }
        Icon::Trash => {
            painter.line_segment([p(0.20, 0.28), p(0.80, 0.28)], stroke);
            painter.line_segment([p(0.38, 0.18), p(0.62, 0.18)], stroke);
            painter.add(egui::Shape::line(
                vec![p(0.26, 0.28), p(0.30, 0.84), p(0.70, 0.84), p(0.74, 0.28)],
                stroke,
            ));
            painter.line_segment([p(0.42, 0.42), p(0.43, 0.70)], stroke);
            painter.line_segment([p(0.58, 0.42), p(0.57, 0.70)], stroke);
        }
        Icon::Globe => {
            let r = s * 0.36;
            painter.circle_stroke(c, r, stroke);
            painter.line_segment([p(0.14, 0.50), p(0.86, 0.50)], stroke);
            painter.line_segment([p(0.50, 0.14), p(0.50, 0.86)], stroke);
        }
        Icon::ExternalLink => {
            painter.add(egui::Shape::line(
                vec![
                    p(0.52, 0.24),
                    p(0.20, 0.24),
                    p(0.20, 0.80),
                    p(0.76, 0.80),
                    p(0.76, 0.48),
                ],
                stroke,
            ));
            painter.line_segment([p(0.46, 0.54), p(0.82, 0.18)], stroke);
            painter.line_segment([p(0.58, 0.18), p(0.82, 0.18)], stroke);
            painter.line_segment([p(0.82, 0.18), p(0.82, 0.42)], stroke);
        }
        Icon::Archive => {
            let top = Rect::from_min_max(p(0.14, 0.20), p(0.86, 0.36));
            painter.rect_stroke(top, 2.0_f32, stroke, egui::StrokeKind::Middle);
            painter.add(egui::Shape::line(
                vec![p(0.20, 0.36), p(0.20, 0.80), p(0.80, 0.80), p(0.80, 0.36)],
                stroke,
            ));
            painter.line_segment([p(0.40, 0.52), p(0.60, 0.52)], stroke);
        }
        Icon::Chip => {
            let body = Rect::from_min_max(p(0.26, 0.26), p(0.74, 0.74));
            painter.rect_stroke(body, 2.5_f32, stroke, egui::StrokeKind::Middle);
            let core = Rect::from_min_max(p(0.39, 0.39), p(0.61, 0.61));
            painter.rect_filled(core, 1.5_f32, color);
            for t in [0.38, 0.62] {
                painter.line_segment([p(t, 0.14), p(t, 0.26)], stroke);
                painter.line_segment([p(t, 0.74), p(t, 0.86)], stroke);
                painter.line_segment([p(0.14, t), p(0.26, t)], stroke);
                painter.line_segment([p(0.74, t), p(0.86, t)], stroke);
            }
        }
        Icon::Close => {
            painter.line_segment([p(0.24, 0.24), p(0.76, 0.76)], stroke);
            painter.line_segment([p(0.76, 0.24), p(0.24, 0.76)], stroke);
        }
        Icon::Sun => {
            painter.circle_stroke(c, s * 0.19, stroke);
            for idx in 0..8 {
                let angle = (idx as f32) * std::f32::consts::FRAC_PI_4;
                let (sin_a, cos_a) = angle.sin_cos();
                let r1 = s * 0.30;
                let r2 = s * 0.40;
                painter.line_segment(
                    [
                        pos2(c.x + cos_a * r1, c.y + sin_a * r1),
                        pos2(c.x + cos_a * r2, c.y + sin_a * r2),
                    ],
                    stroke,
                );
            }
        }
        Icon::Moon => {
            let pts = [
                p(0.60, 0.16),
                p(0.46, 0.24),
                p(0.38, 0.42),
                p(0.42, 0.62),
                p(0.58, 0.76),
                p(0.80, 0.78),
                p(0.66, 0.86),
                p(0.44, 0.85),
                p(0.24, 0.72),
                p(0.18, 0.50),
                p(0.24, 0.28),
                p(0.42, 0.16),
            ];
            painter.add(egui::Shape::closed_line(pts.to_vec(), stroke));
        }
        Icon::Monitor => {
            let screen = Rect::from_min_max(p(0.12, 0.18), p(0.88, 0.68));
            painter.rect_stroke(screen, 2.0_f32, stroke, egui::StrokeKind::Middle);
            painter.line_segment([p(0.50, 0.68), p(0.50, 0.82)], stroke);
            painter.line_segment([p(0.32, 0.82), p(0.68, 0.82)], stroke);
        }
        Icon::Sliders => {
            for &(y, x) in &[(0.26, 0.35), (0.50, 0.70), (0.74, 0.45)] {
                painter.line_segment([p(0.14, y), p(0.86, y)], stroke);
                painter.circle_filled(p(x, y), s * 0.085, color);
            }
        }
    }
}

pub fn widget(ui: &mut egui::Ui, icon: Icon, size: f32, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(vec2(size, size), egui::Sense::hover());
    if ui.is_rect_visible(rect) {
        draw(ui.painter(), rect, icon, color);
    }
}
