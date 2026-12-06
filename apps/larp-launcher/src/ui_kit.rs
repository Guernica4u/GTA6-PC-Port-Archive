//! Reusable Light/Dark themed UI components, gradients, spring-animated controls,
//! and Toast stack for `larp-launcher`.
//!
//! Copyright (C) 2026 Larp contributors (GPL-3.0-or-later).

use std::time::{Duration, Instant};

use eframe::egui::{
    self, Align, Color32, CornerRadius, FontId, Id, Layout, Mesh, Pos2, Rect, Response, RichText,
    Sense, Stroke, StrokeKind, Ui,
    epaint::{Vertex, WHITE_UV},
    pos2, vec2,
};

use crate::icons::{self, Icon};
use crate::theme::{Palette, RADIUS_LG, RADIUS_MD, RADIUS_SM, alpha, contrast_text_for};

#[derive(Debug, Clone)]
pub struct Toast {
    pub id: u64,
    pub ok: bool,
    pub message: String,
    pub created_at: Instant,
}

const TOAST_LIFETIME: Duration = Duration::from_secs(4);

pub fn top_gradient_bar(ui: &mut Ui, pal: &Palette) {
    let width = ui.available_width().max(1.0_f32);
    let (rect, _) = ui.allocate_exact_size(vec2(width, 3.0_f32), Sense::hover());
    if ui.is_rect_visible(rect) {
        paint_horizontal_gradient(
            ui.painter(),
            rect,
            pal.accent_pink,
            pal.accent_violet,
            pal.accent_cyan,
        );
    }
}

pub fn card(pal: &Palette, border: Color32) -> egui::Frame {
    egui::Frame::new()
        .fill(pal.bg_card)
        .stroke(Stroke::new(1.0_f32, border))
        .corner_radius(CornerRadius::same(RADIUS_LG))
        .inner_margin(egui::Margin::same(16))
}

pub fn full_card(ui: &mut Ui, pal: &Palette, border: Color32, add_contents: impl FnOnce(&mut Ui)) {
    card(pal, border).show(ui, |ui| {
        ui.set_width(ui.available_width());
        add_contents(ui);
    });
}

pub fn inset_panel(pal: &Palette) -> egui::Frame {
    egui::Frame::new()
        .fill(pal.bg_input)
        .stroke(Stroke::new(1.0_f32, pal.border_subtle))
        .corner_radius(CornerRadius::same(RADIUS_MD))
        .inner_margin(egui::Margin::symmetric(12, 10))
}

pub fn full_inset(ui: &mut Ui, pal: &Palette, add_contents: impl FnOnce(&mut Ui)) {
    inset_panel(pal).show(ui, |ui| {
        ui.set_width(ui.available_width());
        add_contents(ui);
    });
}

pub fn clickable_drop_zone(
    ui: &mut Ui,
    pal: &Palette,
    id_salt: &str,
    icon: Icon,
    text: &str,
    text_color: Color32,
    enabled: bool,
) -> Response {
    let width = ui.available_width().max(200.0);
    let height = 56.0_f32;
    let (rect, resp) = ui.allocate_exact_size(
        vec2(width, height),
        if enabled { Sense::click() } else { Sense::hover() },
    );

    let hover_t = ui.ctx().animate_bool_with_time(
        Id::new(id_salt).with("hover"),
        enabled && resp.hovered(),
        0.15,
    );

    if ui.is_rect_visible(rect) {
        let p = ui.painter();
        let bg = lerp_color(pal.bg_input, pal.bg_hover, hover_t * 0.7);
        let border = lerp_color(pal.border_subtle, pal.accent_cyan, hover_t);
        p.rect_filled(rect, CornerRadius::same(RADIUS_MD), bg);
        p.rect_stroke(
            rect,
            CornerRadius::same(RADIUS_MD),
            Stroke::new(if enabled && resp.hovered() { 1.4_f32 } else { 1.0_f32 }, border),
            StrokeKind::Inside,
        );

        let icon_rect = Rect::from_center_size(pos2(rect.left() + 26.0, rect.center().y), vec2(22.0, 22.0));
        icons::draw(p, icon_rect, icon, pal.accent_cyan);

        let galley = p.layout(
            text.to_owned(),
            FontId::proportional(13.0),
            text_color,
            (rect.width() - 62.0).max(120.0),
        );
        p.galley(
            pos2(rect.left() + 48.0, rect.center().y - galley.size().y * 0.5),
            galley,
            text_color,
        );
    }

    if enabled && resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    resp
}

pub fn readonly_path_box(ui: &mut Ui, pal: &Palette, text: &str, is_placeholder: bool) {
    let width = ui.available_width().max(160.0);
    let height = 28.0_f32;
    let (rect, resp) = ui.allocate_exact_size(vec2(width, height), Sense::hover());
    if ui.is_rect_visible(rect) {
        let p = ui.painter();
        let fill = if pal.is_dark {
            pal.bg_canvas
        } else {
            pal.bg_card
        };
        p.rect_filled(rect, CornerRadius::same(RADIUS_SM), fill);
        p.rect_stroke(
            rect,
            CornerRadius::same(RADIUS_SM),
            Stroke::new(1.0_f32, pal.border_subtle),
            StrokeKind::Inside,
        );
        let fg = if is_placeholder {
            pal.text_muted
        } else {
            pal.text_secondary
        };
        let max_w = (rect.width() - 20.0).max(80.0);
        let clip = rect.shrink2(vec2(10.0, 2.0));
        let galley = p.layout_no_wrap(text.to_owned(), FontId::monospace(12.0), fg);
        if galley.size().x <= max_w {
            p.with_clip_rect(clip).galley(
                pos2(clip.left(), clip.center().y - galley.size().y * 0.5),
                galley,
                fg,
            );
        } else {
            let clipped = p.layout_no_wrap(
                truncate_middle(text, 64),
                FontId::monospace(12.0),
                fg,
            );
            p.with_clip_rect(clip).galley(
                pos2(clip.left(), clip.center().y - clipped.size().y * 0.5),
                clipped,
                fg,
            );
        }
    }
    if !is_placeholder && !text.is_empty() {
        resp.on_hover_text(text);
    }
}

fn truncate_middle(s: &str, max_chars: usize) -> String {
    let chars: Vec<char> = s.chars().collect();
    if chars.len() <= max_chars || max_chars < 8 {
        return s.to_owned();
    }
    let head = (max_chars - 3) / 3;
    let tail = max_chars - 3 - head;
    let prefix: String = chars[..head].iter().collect();
    let suffix: String = chars[chars.len() - tail..].iter().collect();
    format!("{prefix}...{suffix}")
}

pub fn sidebar_nav_item(
    ui: &mut Ui,
    pal: &Palette,
    id_salt: &str,
    icon: Icon,
    label: &str,
    selected: bool,
    attention_color: Option<Color32>,
) -> Response {
    let height = 38.0_f32;
    let width = ui.available_width();
    let (rect, resp) = ui.allocate_exact_size(vec2(width, height), Sense::click());

    let hover_t = ui.ctx().animate_bool_with_time(
        Id::new(id_salt).with("hover"),
        resp.hovered() || selected,
        0.16,
    );
    let active_t =
        ui.ctx()
            .animate_bool_with_time(Id::new(id_salt).with("active"), selected, 0.18);

    if ui.is_rect_visible(rect) {
        let p = ui.painter();
        let active_bg = if pal.is_dark {
            pal.bg_card_elevated
        } else {
            pal.bg_card
        };
        let bg = lerp_color(
            Color32::TRANSPARENT,
            if selected {
                active_bg
            } else {
                alpha(active_bg, 190)
            },
            hover_t,
        );
        p.rect_filled(rect, CornerRadius::same(RADIUS_MD), bg);

        if selected {
            p.rect_stroke(
                rect,
                CornerRadius::same(RADIUS_MD),
                Stroke::new(1.0_f32, alpha(pal.border_active, (200.0 * active_t) as u8)),
                StrokeKind::Inside,
            );
        }

        if active_t > 0.02 {
            let bar_h = (height - 14.0) * active_t;
            let bar = Rect::from_center_size(pos2(rect.left() + 3.5, rect.center().y), vec2(3.0, bar_h));
            p.rect_filled(bar, CornerRadius::same(2), pal.accent_pink);
        }

        let fg = lerp_color(pal.text_muted, pal.text_primary, hover_t.max(active_t));
        let icon_color = if selected { pal.accent_cyan } else { fg };
        let icon_rect = Rect::from_center_size(pos2(rect.left() + 22.0, rect.center().y), vec2(16.0, 16.0));
        icons::draw(p, icon_rect, icon, icon_color);

        let galley = p.layout_no_wrap(label.to_owned(), FontId::proportional(13.5), fg);
        let text_pos = pos2(rect.left() + 38.0, rect.center().y - galley.size().y * 0.5);
        p.galley(text_pos, galley, fg);

        if let Some(dot_color) = attention_color {
            let dot_pos = pos2(rect.right() - 12.0, rect.center().y);
            p.circle_filled(dot_pos, 4.0, dot_color);
        }
    }

    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    resp
}

/// Apple-style capsule segmented control with an animated sliding pill indicator.
pub fn segmented_control<T: PartialEq + Copy>(
    ui: &mut Ui,
    pal: &Palette,
    id_salt: &str,
    value: &mut T,
    options: &[(T, &str)],
) -> bool {
    segmented_control_sized(ui, pal, id_salt, value, options, 32.0, 12.5, 80.0)
}

/// Compact segmented control sized for the 184px sidebar footer.
pub fn compact_segmented_control<T: PartialEq + Copy>(
    ui: &mut Ui,
    pal: &Palette,
    id_salt: &str,
    value: &mut T,
    options: &[(T, &str)],
) -> bool {
    segmented_control_sized(ui, pal, id_salt, value, options, 28.0, 11.5, 54.0)
}

#[allow(clippy::too_many_arguments)]
fn segmented_control_sized<T: PartialEq + Copy>(
    ui: &mut Ui,
    pal: &Palette,
    id_salt: &str,
    value: &mut T,
    options: &[(T, &str)],
    height: f32,
    font_size: f32,
    min_seg_w: f32,
) -> bool {
    let mut changed = false;
    let count = options.len().max(1);
    let pad = 3.0_f32;
    let total_w = ui.available_width().max((count as f32) * min_seg_w);

    let (outer_rect, _) = ui.allocate_exact_size(vec2(total_w, height), Sense::hover());
    let inner_rect = outer_rect.shrink(pad);
    let seg_w = inner_rect.width() / (count as f32);

    let selected_idx = options
        .iter()
        .position(|(v, _)| *v == *value)
        .unwrap_or(0) as f32;
    let anim_idx = ui.ctx().animate_value_with_time(
        Id::new(id_salt).with("seg_idx"),
        selected_idx,
        0.18,
    );

    if ui.is_rect_visible(outer_rect) {
        let p = ui.painter();
        p.rect_filled(outer_rect, CornerRadius::same(RADIUS_MD), pal.bg_input);
        p.rect_stroke(
            outer_rect,
            CornerRadius::same(RADIUS_MD),
            Stroke::new(1.0_f32, pal.border_subtle),
            StrokeKind::Inside,
        );

        let pill_fill = if pal.is_dark {
            pal.bg_card_elevated
        } else {
            pal.bg_card
        };
        let pill = Rect::from_min_size(
            pos2(inner_rect.left() + anim_idx * seg_w, inner_rect.top()),
            vec2(seg_w, inner_rect.height()),
        );
        p.rect_filled(pill, CornerRadius::same(7), pill_fill);
        p.rect_stroke(
            pill,
            CornerRadius::same(7),
            Stroke::new(1.0_f32, pal.border_active),
            StrokeKind::Inside,
        );
    }

    for (idx, &(opt_val, label)) in options.iter().enumerate() {
        let seg_rect = Rect::from_min_size(
            pos2(inner_rect.left() + (idx as f32) * seg_w, inner_rect.top()),
            vec2(seg_w, inner_rect.height()),
        );
        let resp = ui.interact(seg_rect, Id::new(id_salt).with(idx), Sense::click());
        if resp.clicked() && *value != opt_val {
            *value = opt_val;
            changed = true;
        }
        if resp.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        if ui.is_rect_visible(seg_rect) {
            let p = ui.painter();
            let active = *value == opt_val;
            let color = if active {
                pal.text_primary
            } else if resp.hovered() {
                pal.text_secondary
            } else {
                pal.text_muted
            };
            let galley = p.layout_no_wrap(label.to_owned(), FontId::proportional(font_size), color);
            let pos = pos2(
                seg_rect.center().x - galley.size().x * 0.5,
                seg_rect.center().y - galley.size().y * 0.5,
            );
            p.galley(pos, galley, color);
        }
    }

    changed
}

#[allow(clippy::too_many_arguments)]
pub fn console_preset_card(
    ui: &mut Ui,
    pal: &Palette,
    id_salt: &str,
    width: f32,
    title: &str,
    desc: &str,
    badge: Option<&str>,
    selected: bool,
) -> bool {
    let height = 74.0_f32;
    let (rect, resp) = ui.allocate_exact_size(vec2(width, height), Sense::click());
    let hover_t = ui.ctx().animate_bool_with_time(
        Id::new(id_salt).with("hover"),
        resp.hovered(),
        0.14,
    );

    if ui.is_rect_visible(rect) {
        let p = ui.painter();
        let selected_bg = if pal.is_dark {
            pal.bg_card_elevated
        } else {
            pal.bg_card
        };
        let bg = if selected {
            selected_bg
        } else {
            lerp_color(pal.bg_input, selected_bg, hover_t * 0.6)
        };
        let border = if selected {
            pal.accent_pink
        } else {
            lerp_color(pal.border_subtle, pal.border_active, hover_t)
        };
        p.rect_filled(rect, CornerRadius::same(RADIUS_MD), bg);
        p.rect_stroke(
            rect,
            CornerRadius::same(RADIUS_MD),
            Stroke::new(if selected { 1.5_f32 } else { 1.0_f32 }, border),
            StrokeKind::Inside,
        );

        let inner = rect.shrink2(vec2(12.0, 10.0));
        let radio_center = pos2(inner.right() - 8.0, inner.top() + 8.0);
        if selected {
            p.circle_filled(radio_center, 6.0, pal.accent_pink);
            p.circle_filled(radio_center, 2.5, Color32::WHITE);
        } else {
            p.circle_stroke(radio_center, 6.0, Stroke::new(1.2_f32, pal.border_active));
        }

        let title_galley = p.layout(
            title.to_owned(),
            FontId::proportional(13.5),
            if selected {
                pal.text_primary
            } else {
                pal.text_secondary
            },
            inner.width() - 22.0,
        );
        p.galley(inner.min, title_galley, pal.text_primary);

        if let Some(tag) = badge {
            let tag_galley = p.layout_no_wrap(tag.to_owned(), FontId::proportional(11.0), pal.accent_cyan);
            p.galley(pos2(inner.left(), inner.top() + 20.0), tag_galley, pal.accent_cyan);
        }

        let desc_y = if badge.is_some() {
            inner.top() + 36.0
        } else {
            inner.top() + 24.0
        };
        let desc_galley = p.layout(
            desc.to_owned(),
            FontId::proportional(11.5),
            pal.text_muted,
            inner.width() - 4.0,
        );
        p.galley(pos2(inner.left(), desc_y), desc_galley, pal.text_muted);
    }

    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    resp.clicked()
}

pub fn toggle_switch(
    ui: &mut Ui,
    pal: &Palette,
    id_salt: &str,
    value: &mut bool,
    label: &str,
) -> bool {
    let mut changed = false;
    ui.horizontal(|ui| {
        let (rect, resp) = ui.allocate_exact_size(vec2(38.0, 22.0), Sense::click());
        if resp.clicked() {
            *value = !*value;
            changed = true;
        }
        if resp.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        let t = ui.ctx().animate_bool_with_time(Id::new(id_salt), *value, 0.16);
        if ui.is_rect_visible(rect) {
            let p = ui.painter();
            let track = lerp_color(pal.bg_input, pal.accent_pink, t);
            let border = lerp_color(pal.border_active, pal.accent_pink, t);
            p.rect_filled(rect, CornerRadius::same(11), track);
            p.rect_stroke(
                rect,
                CornerRadius::same(11),
                Stroke::new(1.0_f32, border),
                StrokeKind::Inside,
            );
            let knob_x = rect.left() + 11.0 + t * 16.0;
            let knob_center = pos2(knob_x, rect.center().y);
            p.circle_filled(knob_center, 7.5, Color32::WHITE);
            if !pal.is_dark {
                p.circle_stroke(knob_center, 7.5, Stroke::new(0.8_f32, alpha(pal.border_active, 140)));
            }
        }
        let lbl_resp = ui.add(
            egui::Label::new(RichText::new(label).color(pal.text_secondary)).sense(Sense::click()),
        );
        if lbl_resp.clicked() {
            *value = !*value;
            changed = true;
        }
    });
    changed
}

pub fn status_pill(ui: &mut Ui, pal: &Palette, color: Color32, text: &str) {
    let fill_a = if pal.is_dark { 28 } else { 22 };
    let stroke_a = if pal.is_dark { 110 } else { 95 };
    let frame = egui::Frame::new()
        .fill(alpha(color, fill_a))
        .stroke(Stroke::new(1.0_f32, alpha(color, stroke_a)))
        .corner_radius(CornerRadius::same(12))
        .inner_margin(egui::Margin::symmetric(9, 4));
    frame.show(ui, |ui| {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            let (dot_rect, _) = ui.allocate_exact_size(vec2(7.0, 12.0), Sense::hover());
            if ui.is_rect_visible(dot_rect) {
                ui.painter().circle_filled(dot_rect.center(), 3.2, color);
            }
            ui.label(RichText::new(text).size(12.0).color(color).strong());
        });
    });
}

pub fn action_button(
    ui: &mut Ui,
    pal: &Palette,
    icon: Icon,
    label: &str,
    accent: Color32,
    enabled: bool,
) -> Response {
    let text_color = if !enabled {
        pal.text_muted
    } else {
        contrast_text_for(accent)
    };

    let fill = if enabled { accent } else { pal.bg_input };
    let height = 32.0_f32;
    let font = FontId::proportional(12.5);
    let galley = ui.fonts_mut(|f| f.layout_no_wrap(label.to_owned(), font.clone(), text_color));
    let width = (galley.size().x + 42.0).max(100.0);

    let (rect, resp) = ui.allocate_exact_size(
        vec2(width, height),
        if enabled { Sense::click() } else { Sense::hover() },
    );

    if ui.is_rect_visible(rect) {
        let press_offset = if enabled && resp.is_pointer_button_down_on() {
            1.0_f32
        } else {
            0.0_f32
        };
        let draw_rect = rect.translate(vec2(0.0, press_offset));
        let p = ui.painter();
        let bg = if enabled && resp.hovered() {
            if pal.is_dark {
                lerp_color(fill, Color32::WHITE, 0.12)
            } else {
                lerp_color(fill, Color32::BLACK, 0.08)
            }
        } else {
            fill
        };
        p.rect_filled(draw_rect, CornerRadius::same(RADIUS_SM), bg);
        if !enabled {
            p.rect_stroke(
                draw_rect,
                CornerRadius::same(RADIUS_SM),
                Stroke::new(1.0_f32, pal.border_subtle),
                StrokeKind::Inside,
            );
        }
        let icon_rect = Rect::from_center_size(
            pos2(draw_rect.left() + 18.0, draw_rect.center().y),
            vec2(14.0, 14.0),
        );
        icons::draw(p, icon_rect, icon, text_color);
        let text_pos = pos2(
            draw_rect.left() + 31.0,
            draw_rect.center().y - galley.size().y * 0.5,
        );
        p.galley(text_pos, galley, text_color);
    }

    if enabled && resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    resp
}

pub fn secondary_button(
    ui: &mut Ui,
    pal: &Palette,
    icon: Icon,
    label: &str,
    enabled: bool,
) -> Response {
    let height = 30.0_f32;
    let fg = if enabled { pal.text_primary } else { pal.text_muted };
    let galley = ui.fonts_mut(|f| f.layout_no_wrap(label.to_owned(), FontId::proportional(12.5), fg));
    let width = (galley.size().x + 36.0).max(80.0);

    let (rect, resp) = ui.allocate_exact_size(
        vec2(width, height),
        if enabled { Sense::click() } else { Sense::hover() },
    );

    if ui.is_rect_visible(rect) {
        let p = ui.painter();
        let bg = if enabled && resp.hovered() {
            pal.bg_hover
        } else {
            pal.bg_card_elevated
        };
        let border = if enabled && resp.hovered() {
            pal.accent_cyan
        } else {
            pal.border_subtle
        };
        p.rect_filled(rect, CornerRadius::same(RADIUS_SM), bg);
        p.rect_stroke(
            rect,
            CornerRadius::same(RADIUS_SM),
            Stroke::new(1.0_f32, border),
            StrokeKind::Inside,
        );
        let icon_rect = Rect::from_center_size(pos2(rect.left() + 16.0, rect.center().y), vec2(13.5, 13.5));
        icons::draw(p, icon_rect, icon, fg);
        p.galley(
            pos2(rect.left() + 28.0, rect.center().y - galley.size().y * 0.5),
            galley,
            fg,
        );
    }
    if enabled && resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    resp
}

pub fn gradient_cta_button(
    ui: &mut Ui,
    pal: &Palette,
    label: &str,
    enabled: bool,
    running: bool,
) -> Response {
    let height = 40.0_f32;
    let font = FontId::proportional(14.5);
    let fg = if enabled { Color32::WHITE } else { pal.text_muted };
    let galley = ui.fonts_mut(|f| f.layout_no_wrap(label.to_owned(), font, fg));
    let width = (galley.size().x + 58.0).max(168.0);

    let (rect, resp) = ui.allocate_exact_size(
        vec2(width, height),
        if enabled { Sense::click() } else { Sense::hover() },
    );

    if ui.is_rect_visible(rect) {
        let press_dy = if enabled && resp.is_pointer_button_down_on() {
            1.5_f32
        } else {
            0.0_f32
        };
        let draw_rect = rect.translate(vec2(0.0, press_dy));
        let p = ui.painter();

        if enabled {
            if resp.hovered() {
                p.rect_filled(
                    draw_rect.expand(2.0),
                    CornerRadius::same(11),
                    alpha(pal.accent_pink, 45),
                );
            }
            paint_horizontal_gradient(
                p,
                draw_rect,
                pal.accent_pink,
                pal.accent_violet,
                pal.accent_cyan,
            );
            p.rect_stroke(
                draw_rect,
                CornerRadius::same(9),
                Stroke::new(1.0_f32, alpha(Color32::WHITE, 50)),
                StrokeKind::Inside,
            );
        } else if running {
            p.rect_filled(draw_rect, CornerRadius::same(9), alpha(pal.accent_violet, 45));
            p.rect_stroke(
                draw_rect,
                CornerRadius::same(9),
                Stroke::new(1.0_f32, pal.accent_cyan),
                StrokeKind::Inside,
            );
        } else {
            p.rect_filled(draw_rect, CornerRadius::same(9), pal.bg_input);
            p.rect_stroke(
                draw_rect,
                CornerRadius::same(9),
                Stroke::new(1.0_f32, pal.border_subtle),
                StrokeKind::Inside,
            );
        }

        let icon = if running { Icon::Diagnostics } else { Icon::Play };
        let icon_col = if running { pal.accent_cyan } else { fg };
        let icon_rect =
            Rect::from_center_size(pos2(draw_rect.left() + 24.0, draw_rect.center().y), vec2(15.0, 15.0));
        icons::draw(p, icon_rect, icon, icon_col);

        p.galley(
            pos2(
                draw_rect.left() + 40.0,
                draw_rect.center().y - galley.size().y * 0.5,
            ),
            galley,
            fg,
        );
    }

    if enabled && resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    resp
}

pub fn progress_bar(
    ui: &mut Ui,
    pal: &Palette,
    downloaded: u64,
    total: Option<u64>,
    label: &str,
) {
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 4.0;
        ui.label(RichText::new(label).size(12.0).color(pal.accent_cyan));
        let width = ui.available_width().max(120.0);
        let (rect, _) = ui.allocate_exact_size(vec2(width, 6.0_f32), Sense::hover());
        if ui.is_rect_visible(rect) {
            let p = ui.painter();
            p.rect_filled(rect, CornerRadius::same(3), pal.bg_input);
            let frac = match total {
                Some(t) if t > 0 => (downloaded as f32 / t as f32).clamp(0.03, 1.0),
                _ => {
                    let t = ui.input(|i| i.time) as f32;
                    0.25 + 0.15 * (t * 3.0).sin().abs()
                }
            };
            let fill_rect = Rect::from_min_size(rect.min, vec2(rect.width() * frac, rect.height()));
            paint_horizontal_gradient(
                p,
                fill_rect,
                pal.accent_pink,
                pal.accent_violet,
                pal.accent_cyan,
            );
            if total.is_none() {
                ui.ctx().request_repaint_after(Duration::from_millis(33));
            }
        }
    });
}

pub fn toast_overlay(ctx: &egui::Context, pal: &Palette, toasts: &mut Vec<Toast>) {
    let now = Instant::now();
    toasts.retain(|t| now.duration_since(t.created_at) < TOAST_LIFETIME);
    if toasts.is_empty() {
        return;
    }

    ctx.request_repaint_after(Duration::from_millis(120));

    let screen = ctx.content_rect();
    let area = egui::Area::new(Id::new("toast_stack"))
        .order(egui::Order::Foreground)
        .anchor(egui::Align2::RIGHT_BOTTOM, vec2(-18.0, -18.0));

    area.show(ctx, |ui| {
        ui.set_max_width((screen.width() * 0.48).clamp(280.0, 420.0));
        ui.with_layout(Layout::bottom_up(Align::RIGHT), |ui| {
            ui.spacing_mut().item_spacing.y = 8.0;
            let mut dismiss_id = None;
            for toast in toasts.iter().rev().take(3) {
                let accent = if toast.ok { pal.state_mint } else { pal.state_coral };
                let icon = if toast.ok {
                    Icon::ShieldCheck
                } else {
                    Icon::AlertTriangle
                };
                let toast_bg = if pal.is_dark {
                    pal.bg_card_elevated
                } else {
                    pal.bg_card
                };
                egui::Frame::new()
                    .fill(toast_bg)
                    .stroke(Stroke::new(1.0_f32, alpha(accent, 140)))
                    .corner_radius(CornerRadius::same(RADIUS_MD))
                    .inner_margin(egui::Margin::symmetric(12, 10))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            icons::widget(ui, icon, 16.0, accent);
                            ui.add_space(4.0);
                            ui.label(RichText::new(&toast.message).size(12.5).color(pal.text_primary));
                            let (close_rect, close_resp) =
                                ui.allocate_exact_size(vec2(16.0, 16.0), Sense::click());
                            if ui.is_rect_visible(close_rect) {
                                icons::draw(
                                    ui.painter(),
                                    close_rect.shrink(2.0),
                                    Icon::Close,
                                    if close_resp.hovered() {
                                        pal.text_primary
                                    } else {
                                        pal.text_muted
                                    },
                                );
                            }
                            if close_resp.clicked() {
                                dismiss_id = Some(toast.id);
                            }
                        });
                    });
            }
            if let Some(id) = dismiss_id {
                toasts.retain(|t| t.id != id);
            }
        });
    });
}

fn paint_horizontal_gradient(
    painter: &egui::Painter,
    rect: Rect,
    left: Color32,
    mid: Color32,
    right: Color32,
) {
    let mut mesh = Mesh::default();
    let mid_x = rect.center().x;
    let pts: [(Pos2, Color32); 6] = [
        (pos2(rect.left(), rect.top()), left),
        (pos2(rect.left(), rect.bottom()), left),
        (pos2(mid_x, rect.top()), mid),
        (pos2(mid_x, rect.bottom()), mid),
        (pos2(rect.right(), rect.top()), right),
        (pos2(rect.right(), rect.bottom()), right),
    ];
    for (pos, color) in pts {
        mesh.vertices.push(Vertex {
            pos,
            uv: WHITE_UV,
            color,
        });
    }
    mesh.indices.extend_from_slice(&[0, 2, 1, 1, 2, 3, 2, 4, 3, 3, 4, 5]);
    painter.add(egui::Shape::mesh(mesh));
}

pub fn lerp_color(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let mix = |x: u8, y: u8| -> u8 { ((x as f32) + ((y as f32) - (x as f32)) * t).round() as u8 };
    Color32::from_rgba_unmultiplied(
        mix(a.r(), b.r()),
        mix(a.g(), b.g()),
        mix(a.b(), b.b()),
        mix(a.a(), b.a()),
    )
}
