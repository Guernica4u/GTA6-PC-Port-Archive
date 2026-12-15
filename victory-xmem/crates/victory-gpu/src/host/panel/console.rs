//! Pindu-launcher Lobby "Console" overlay theme: anti-aliased SDF glass cards,
//! symbolic vector icons, expanding pill section strip, 3×2 Quick tiles, soft
//! glass boxed-lists with circular ChoiceRow arrows, crisp 2 px white focus
//! rings, and controller button glyph hint bars.

use windows::Win32::Foundation::COLORREF;
use windows_sys::Win32::Foundation::SYSTEMTIME;
use windows_sys::Win32::System::SystemInformation::GetLocalTime;

use victory_core::{menu, qam};

use super::{
    ADVANCE_MAX, COL_AMBER, COL_JADE, COL_RED, COL_TEAL, COL_WHITE, GdiSurface, Snapshot,
    base_advance, rgb,
};

pub(super) const QAM_CONSOLE_SIZE: (u32, u32) = (352, 600);
pub(super) const MENU_CONSOLE_SIZE: (u32, u32) = (368, 600);

/// Pindu Lobby palette (`data/themes/lobby/theme.css`).
pub(super) const CONSOLE_BG: COLORREF = rgb(12, 13, 17); // #0C0D11
pub(super) const CONSOLE_TRACK: COLORREF = rgb(28, 31, 40);
pub(super) const CONSOLE_GREY: COLORREF = rgb(163, 163, 163); // #A3A3A3
pub(super) const CONSOLE_RULE: COLORREF = rgb(44, 47, 58);

const RGB_WHITE: (u8, u8, u8) = (255, 255, 255);
const RGB_GREY: (u8, u8, u8) = (163, 163, 163);
const RGB_TILE_BG: (u8, u8, u8) = (20, 22, 29);
const RGB_RED: (u8, u8, u8) = (232, 72, 78);
const RGB_JADE: (u8, u8, u8) = (46, 214, 149);
const RGB_TEAL: (u8, u8, u8) = (36, 210, 194);
const RGB_AMBER: (u8, u8, u8) = (255, 186, 74);

const CONSOLE_STRIP_Y: i32 = 42;
const CONSOLE_STRIP_H: i32 = 26;
const CONSOLE_LIST_Y: i32 = 82;
const CONSOLE_ROW_H: i32 = 24;
const CONSOLE_LIST_VISIBLE: usize = 16;

const QUICK_PLAYING_Y: i32 = 78;
const QUICK_PLAYING_H: i32 = 38;
const QUICK_TILES_Y: i32 = 124;
const QUICK_TILE_W: i32 = 100;
const QUICK_TILE_H: i32 = 74;
const QUICK_TILE_GAP: i32 = 8;
const QUICK_LIST_Y: i32 = 290;
const QUICK_LIST_VISIBLE: usize = 8;

/// Exact `ten_chars` pixel scale that sizes a full-height 600-unit Console drawer
/// to match `height` 1:1 (so point-sampled blitting has zero scaling distortion).
pub(super) fn console_drawer_ten_chars(width: u32, height: u32, drawer_w: u32) -> i32 {
    let by_height = height as f64 * 60.0 / f64::from(QAM_CONSOLE_SIZE.1);
    let by_width = width as f64 * 0.42 * 60.0 / f64::from(drawer_w);
    (by_height.min(by_width).round() as i32).clamp(base_advance(height) * 10, ADVANCE_MAX * 10)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PinduIcon {
    Quick,
    Config,
    Mods,
    Audio,
    Saves,
    Input,
    Hud,
    Fps,
    Style,
    Spark,
    ChevronLeft,
    ChevronRight,
}

fn tab_icon(tab: qam::QamTab) -> PinduIcon {
    match tab {
        qam::QamTab::Quick => PinduIcon::Quick,
        qam::QamTab::Settings => PinduIcon::Config,
        qam::QamTab::Mods => PinduIcon::Mods,
        qam::QamTab::Audio => PinduIcon::Audio,
        qam::QamTab::Saves => PinduIcon::Saves,
        qam::QamTab::Controls => PinduIcon::Input,
    }
}

fn quick_tile_icon(action: &qam::RowAction) -> PinduIcon {
    match action {
        qam::RowAction::HudMode => PinduIcon::Hud,
        qam::RowAction::LiveFpsCap => PinduIcon::Fps,
        qam::RowAction::OverlayStyle => PinduIcon::Style,
        qam::RowAction::LiveFsrSharpness => PinduIcon::Spark,
        qam::RowAction::OpenAudioTab => PinduIcon::Audio,
        qam::RowAction::QuickSaveBackup => PinduIcon::Saves,
        _ => PinduIcon::Quick,
    }
}

/// Computes horizontal `[x0, x1)` bounds for the 6 Pindu expanding section buttons.
/// The active tab widens into a labeled capsule pill; the other 5 are compact icon buttons.
pub(super) fn console_tab_rects(active: Option<qam::QamTab>) -> [(i32, i32); 6] {
    let left = 16;
    let total_w = QAM_CONSOLE_SIZE.0 as i32 - 32; // 320
    let gap = 4;
    let active_w = 104;
    let inactive_w = (total_w - active_w - gap * 5) / 5; // 39
    let mut rects = [(0, 0); 6];
    let mut x = left;
    for (i, tab) in qam::QamTab::ALL.iter().enumerate() {
        let w = if active == Some(*tab) {
            active_w
        } else if active.is_none() {
            (total_w - gap * 5) / 6
        } else {
            inactive_w
        };
        rects[i] = (x, x + w);
        x += w + gap;
    }
    rects
}

/// Bounds `(x0, y0, x1, y1)` for each tile `0..6` in the 3×2 Console Quick tile grid.
pub(super) fn console_quick_tile_rect(idx: usize) -> (i32, i32, i32, i32) {
    let col = (idx % 3) as i32;
    let row = (idx / 3) as i32;
    let x0 = 18 + col * (QUICK_TILE_W + QUICK_TILE_GAP);
    let y0 = QUICK_TILES_Y + row * (QUICK_TILE_H + QUICK_TILE_GAP);
    (x0, y0, x0 + QUICK_TILE_W, y0 + QUICK_TILE_H)
}

fn console_window(total: usize, focused_idx: Option<usize>, max_visible: usize) -> (usize, usize) {
    let shown = total.min(max_visible);
    let focus_pos = focused_idx.unwrap_or(0);
    let first = focus_pos
        .saturating_sub(shown.saturating_sub(3))
        .min(total.saturating_sub(shown));
    (first, shown)
}

#[derive(Clone, Copy, Debug)]
pub(super) enum ConsoleHit {
    HeaderBack,
    Tab(qam::QamTab),
    Row {
        row_idx: usize,
        /// `Some(true)` = clicked left arrow (`-1`), `Some(false)` = clicked right arrow (`+1`).
        arrow_left: Option<bool>,
    },
}

/// Maps logical Console QAM coordinates `(ux, uy)` to an interactive hit target.
pub(super) fn hit_test_qam_console(q: &qam::QamState, ux: i32, uy: i32) -> Option<ConsoleHit> {
    if uy < CONSOLE_STRIP_Y {
        return q.active_bridge_mod.is_some().then_some(ConsoleHit::HeaderBack);
    }
    if (CONSOLE_STRIP_Y..=CONSOLE_STRIP_Y + CONSOLE_STRIP_H).contains(&uy) {
        let active = q.active_bridge_mod.is_none().then_some(q.tab);
        for (i, &(x0, x1)) in console_tab_rects(active).iter().enumerate() {
            if ux >= x0 && ux < x1 {
                return Some(ConsoleHit::Tab(qam::QamTab::ALL[i]));
            }
        }
        return None;
    }

    let rows = q.rows();
    let focused_idx = q.clamped_row_index(&rows);

    if q.console_quick_tiles_active() && rows.len() >= qam::CONSOLE_QUICK_TILES {
        for idx in 0..qam::CONSOLE_QUICK_TILES {
            let (x0, y0, x1, y1) = console_quick_tile_rect(idx);
            if ux >= x0 && ux < x1 && uy >= y0 && uy < y1 {
                return Some(ConsoleHit::Row {
                    row_idx: idx,
                    arrow_left: None,
                });
            }
        }
        if uy >= QUICK_LIST_Y {
            let tail = &rows[qam::CONSOLE_QUICK_TILES..];
            let tail_focus = focused_idx.and_then(|f| f.checked_sub(qam::CONSOLE_QUICK_TILES));
            let (first, shown) = console_window(tail.len(), tail_focus, QUICK_LIST_VISIBLE);
            let slot = ((uy - QUICK_LIST_Y) / CONSOLE_ROW_H) as usize;
            if slot < shown {
                let row_idx = qam::CONSOLE_QUICK_TILES + first + slot;
                let arrow_left = hit_choice_arrow(&rows[row_idx], focused_idx == Some(row_idx), ux, tail.len() > QUICK_LIST_VISIBLE);
                return Some(ConsoleHit::Row {
                    row_idx,
                    arrow_left,
                });
            }
        }
        return None;
    }

    if uy >= CONSOLE_LIST_Y {
        let (first, shown) = console_window(rows.len(), focused_idx, CONSOLE_LIST_VISIBLE);
        let slot = ((uy - CONSOLE_LIST_Y) / CONSOLE_ROW_H) as usize;
        if slot < shown {
            let row_idx = first + slot;
            let arrow_left = hit_choice_arrow(&rows[row_idx], focused_idx == Some(row_idx), ux, rows.len() > CONSOLE_LIST_VISIBLE);
            return Some(ConsoleHit::Row {
                row_idx,
                arrow_left,
            });
        }
    }
    None
}

fn hit_choice_arrow(row: &qam::QamRow, chosen: bool, ux: i32, has_scroll: bool) -> Option<bool> {
    if !chosen || row.kind != qam::RowKind::Choice {
        return None;
    }
    let right = if has_scroll {
        QAM_CONSOLE_SIZE.0 as i32 - 22
    } else {
        QAM_CONSOLE_SIZE.0 as i32 - 18
    };
    let right_cx = right - 10;
    let left_cx = right_cx - 112;
    if (ux - left_cx).abs() <= 10 {
        Some(true)
    } else if (ux - right_cx).abs() <= 10 {
        Some(false)
    } else {
        None
    }
}

fn local_hhmm() -> String {
    let mut st = SYSTEMTIME::default();
    // SAFETY: plain Win32 local wall-clock query.
    unsafe { GetLocalTime(&mut st) };
    format!("{:02}:{:02}", st.wHour, st.wMinute)
}

fn sd_rounded_box(px: f32, py: f32, half_w: f32, half_h: f32, r: f32) -> f32 {
    let qx = px.abs() - half_w + r;
    let qy = py.abs() - half_h + r;
    let ox = qx.max(0.0);
    let oy = qy.max(0.0);
    (ox * ox + oy * oy).sqrt() + qx.max(qy).min(0.0) - r
}

fn sd_segment(px: f32, py: f32, ax: f32, ay: f32, bx: f32, by: f32) -> f32 {
    let pax = px - ax;
    let pay = py - ay;
    let bax = bx - ax;
    let bay = by - ay;
    let denom = bax * bax + bay * bay;
    let h = if denom > 1e-6 {
        ((pax * bax + pay * bay) / denom).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let dx = pax - bax * h;
    let dy = pay - bay * h;
    (dx * dx + dy * dy).sqrt()
}

fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    let t = ((x - edge0) / (edge1 - edge0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

impl GdiSurface {
    #[inline]
    fn blend_pixel(&self, x: i32, y: i32, rgb: (u8, u8, u8), alpha: f32) {
        if alpha <= 0.002 || x < 0 || y < 0 || x >= self.w as i32 || y >= self.h as i32 {
            return;
        }
        let a = alpha.clamp(0.0, 1.0);
        let inv = 1.0 - a;
        let idx = ((y as usize) * (self.w as usize) + (x as usize)) * 4;
        // SAFETY: `self.bits` is a top-down writable 32-bit BGRA DIB of `self.w * self.h * 4` bytes.
        unsafe {
            let p = self.bits.add(idx);
            let db = *p as f32;
            let dg = *p.add(1) as f32;
            let dr = *p.add(2) as f32;
            *p = (rgb.2 as f32 * a + db * inv).round().clamp(0.0, 255.0) as u8;
            *p.add(1) = (rgb.1 as f32 * a + dg * inv).round().clamp(0.0, 255.0) as u8;
            *p.add(2) = (rgb.0 as f32 * a + dr * inv).round().clamp(0.0, 255.0) as u8;
            *p.add(3) = 255;
        }
    }

    #[inline]
    fn pxf(&self, u: f32) -> f32 {
        u * (self.ten_chars as f32) / 60.0
    }

    /// Anti-aliased SDF rounded rectangle with optional inner stroke/focus ring.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn fill_rounded_rect(
        &self,
        x0: i32,
        y0: i32,
        x1: i32,
        y1: i32,
        radius_u: f32,
        fill_rgb: (u8, u8, u8),
        fill_a: f32,
        border_rgb: (u8, u8, u8),
        border_a: f32,
        border_u: f32,
    ) {
        let fx0 = self.pxf(x0 as f32);
        let fy0 = self.pxf(y0 as f32);
        let fx1 = self.pxf(x1 as f32);
        let fy1 = self.pxf(y1 as f32);
        if fx1 <= fx0 || fy1 <= fy0 {
            return;
        }
        let cx = (fx0 + fx1) * 0.5;
        let cy = (fy0 + fy1) * 0.5;
        let hw = (fx1 - fx0) * 0.5;
        let hh = (fy1 - fy0) * 0.5;
        let r = self.pxf(radius_u).min(hw).min(hh).max(0.0);
        let bw = if border_a > 0.002 {
            self.pxf(border_u).max(1.0)
        } else {
            0.0
        };

        let ix0 = (fx0.floor() as i32 - 1).max(0);
        let iy0 = (fy0.floor() as i32 - 1).max(0);
        let ix1 = (fx1.ceil() as i32 + 1).min(self.w as i32);
        let iy1 = (fy1.ceil() as i32 + 1).min(self.h as i32);

        for py in iy0..iy1 {
            let dy = (py as f32 + 0.5) - cy;
            for px in ix0..ix1 {
                let dx = (px as f32 + 0.5) - cx;
                let d = sd_rounded_box(dx, dy, hw, hh, r);
                let inside = 1.0 - smoothstep(-0.6, 0.6, d);
                if inside <= 0.002 {
                    continue;
                }
                if fill_a > 0.002 {
                    self.blend_pixel(px, py, fill_rgb, fill_a * inside);
                }
                if bw > 0.0 {
                    let ring = smoothstep(-bw - 0.6, -bw + 0.6, d) * inside;
                    if ring > 0.002 {
                        self.blend_pixel(px, py, border_rgb, border_a * ring);
                    }
                }
            }
        }
    }

    /// Anti-aliased SDF circle with optional inner border.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn fill_circle(
        &self,
        cx_u: f32,
        cy_u: f32,
        r_u: f32,
        fill_rgb: (u8, u8, u8),
        fill_a: f32,
        border_rgb: (u8, u8, u8),
        border_a: f32,
        border_u: f32,
    ) {
        let cx = self.pxf(cx_u);
        let cy = self.pxf(cy_u);
        let r = self.pxf(r_u);
        let bw = if border_a > 0.002 {
            self.pxf(border_u).max(1.0)
        } else {
            0.0
        };
        let ix0 = ((cx - r).floor() as i32 - 1).max(0);
        let iy0 = ((cy - r).floor() as i32 - 1).max(0);
        let ix1 = ((cx + r).ceil() as i32 + 1).min(self.w as i32);
        let iy1 = ((cy + r).ceil() as i32 + 1).min(self.h as i32);

        for py in iy0..iy1 {
            let dy = (py as f32 + 0.5) - cy;
            for px in ix0..ix1 {
                let dx = (px as f32 + 0.5) - cx;
                let d = (dx * dx + dy * dy).sqrt() - r;
                let inside = 1.0 - smoothstep(-0.6, 0.6, d);
                if inside <= 0.002 {
                    continue;
                }
                if fill_a > 0.002 {
                    self.blend_pixel(px, py, fill_rgb, fill_a * inside);
                }
                if bw > 0.0 {
                    let ring = smoothstep(-bw - 0.6, -bw + 0.6, d) * inside;
                    if ring > 0.002 {
                        self.blend_pixel(px, py, border_rgb, border_a * ring);
                    }
                }
            }
        }
    }

    /// Anti-aliased capsule line segment in logical units.
    fn draw_capsule(
        &self,
        x0_u: f32,
        y0_u: f32,
        x1_u: f32,
        y1_u: f32,
        stroke_u: f32,
        rgb: (u8, u8, u8),
        alpha: f32,
    ) {
        let ax = self.pxf(x0_u);
        let ay = self.pxf(y0_u);
        let bx = self.pxf(x1_u);
        let by = self.pxf(y1_u);
        let rad = (self.pxf(stroke_u) * 0.5).max(0.75);
        let ix0 = (ax.min(bx) - rad - 1.0).floor().max(0.0) as i32;
        let iy0 = (ay.min(by) - rad - 1.0).floor().max(0.0) as i32;
        let ix1 = (ax.max(bx) + rad + 2.0).ceil().min(self.w as f32) as i32;
        let iy1 = (ay.max(by) + rad + 2.0).ceil().min(self.h as f32) as i32;
        for py in iy0..iy1 {
            let fy = py as f32 + 0.5;
            for px in ix0..ix1 {
                let fx = px as f32 + 0.5;
                let d = sd_segment(fx, fy, ax, ay, bx, by) - rad;
                let cov = 1.0 - smoothstep(-0.6, 0.6, d);
                if cov > 0.002 {
                    self.blend_pixel(px, py, rgb, alpha * cov);
                }
            }
        }
    }

    /// Crisp symbolic Pindu-style vector icon centered at `(cx, cy)` with bounding size `sz`.
    fn draw_icon(&self, icon: PinduIcon, cx: f32, cy: f32, sz: f32, rgb: (u8, u8, u8), a: f32) {
        let h = sz * 0.5;
        let st = (sz * 0.14).max(1.1);
        match icon {
            PinduIcon::Quick => {
                // 2x2 rounded squares grid (matching Pindu Quick icon)
                let g = sz * 0.14;
                let b = (sz - g) * 0.5;
                for r in 0..2 {
                    for c in 0..2 {
                        let x0 = cx - h + c as f32 * (b + g);
                        let y0 = cy - h + r as f32 * (b + g);
                        self.fill_rounded_rect(
                            x0.round() as i32,
                            y0.round() as i32,
                            (x0 + b).round() as i32,
                            (y0 + b).round() as i32,
                            1.2,
                            rgb,
                            a,
                            rgb,
                            0.0,
                            0.0,
                        );
                    }
                }
            }
            PinduIcon::Config => {
                // 3 horizontal slider tracks + knobs
                for (i, kx) in [-0.18f32, 0.22, -0.05].iter().enumerate() {
                    let y = cy - h * 0.62 + i as f32 * (h * 0.62);
                    self.draw_capsule(cx - h, y, cx + h, y, st * 0.85, rgb, a * 0.85);
                    self.fill_circle(cx + sz * kx, y, st * 1.15, rgb, a, rgb, 0.0, 0.0);
                }
            }
            PinduIcon::Mods => {
                // Stacked layers / cube diamond
                self.draw_capsule(cx, cy - h, cx + h, cy - h * 0.35, st, rgb, a);
                self.draw_capsule(cx + h, cy - h * 0.35, cx, cy + h * 0.25, st, rgb, a);
                self.draw_capsule(cx, cy + h * 0.25, cx - h, cy - h * 0.35, st, rgb, a);
                self.draw_capsule(cx - h, cy - h * 0.35, cx, cy - h, st, rgb, a);
                self.draw_capsule(cx - h * 0.85, cy + h * 0.25, cx, cy + h * 0.82, st, rgb, a * 0.85);
                self.draw_capsule(cx + h * 0.85, cy + h * 0.25, cx, cy + h * 0.82, st, rgb, a * 0.85);
            }
            PinduIcon::Audio => {
                // Speaker body + two sound bars
                self.draw_capsule(cx - h * 0.78, cy - h * 0.25, cx - h * 0.78, cy + h * 0.25, st * 1.3, rgb, a);
                self.draw_capsule(cx - h * 0.65, cy - h * 0.28, cx - h * 0.1, cy - h * 0.68, st, rgb, a);
                self.draw_capsule(cx - h * 0.65, cy + h * 0.28, cx - h * 0.1, cy + h * 0.68, st, rgb, a);
                self.draw_capsule(cx - h * 0.1, cy - h * 0.68, cx - h * 0.1, cy + h * 0.68, st, rgb, a);
                self.draw_capsule(cx + h * 0.32, cy - h * 0.34, cx + h * 0.32, cy + h * 0.34, st, rgb, a * 0.9);
                self.draw_capsule(cx + h * 0.72, cy - h * 0.60, cx + h * 0.72, cy + h * 0.60, st, rgb, a * 0.75);
            }
            PinduIcon::Saves => {
                // Bookmark / snapshot ribbon
                self.draw_capsule(cx - h * 0.62, cy - h * 0.85, cx + h * 0.62, cy - h * 0.85, st, rgb, a);
                self.draw_capsule(cx - h * 0.62, cy - h * 0.85, cx - h * 0.62, cy + h * 0.85, st, rgb, a);
                self.draw_capsule(cx + h * 0.62, cy - h * 0.85, cx + h * 0.62, cy + h * 0.85, st, rgb, a);
                self.draw_capsule(cx - h * 0.62, cy + h * 0.85, cx, cy + h * 0.35, st, rgb, a);
                self.draw_capsule(cx + h * 0.62, cy + h * 0.85, cx, cy + h * 0.35, st, rgb, a);
            }
            PinduIcon::Input => {
                // Sleek gamepad silhouette
                self.fill_rounded_rect(
                    (cx - h * 0.95).round() as i32,
                    (cy - h * 0.55).round() as i32,
                    (cx + h * 0.95).round() as i32,
                    (cy + h * 0.55).round() as i32,
                    h * 0.50,
                    rgb,
                    0.0,
                    rgb,
                    a,
                    st,
                );
                // D-pad left
                self.draw_capsule(cx - h * 0.58, cy, cx - h * 0.22, cy, st * 0.9, rgb, a);
                self.draw_capsule(cx - h * 0.40, cy - h * 0.18, cx - h * 0.40, cy + h * 0.18, st * 0.9, rgb, a);
                // Face dots right
                self.fill_circle(cx + h * 0.46, cy - h * 0.14, st * 0.75, rgb, a, rgb, 0.0, 0.0);
                self.fill_circle(cx + h * 0.26, cy + h * 0.12, st * 0.75, rgb, a, rgb, 0.0, 0.0);
            }
            PinduIcon::Hud => {
                // Telemetry frame + 3 bars
                self.fill_rounded_rect(
                    (cx - h).round() as i32,
                    (cy - h * 0.78).round() as i32,
                    (cx + h).round() as i32,
                    (cy + h * 0.78).round() as i32,
                    2.0,
                    rgb,
                    0.0,
                    rgb,
                    a,
                    st,
                );
                self.draw_capsule(cx - h * 0.45, cy + h * 0.35, cx - h * 0.45, cy - h * 0.05, st, rgb, a);
                self.draw_capsule(cx, cy + h * 0.35, cx, cy - h * 0.35, st, rgb, a);
                self.draw_capsule(cx + h * 0.45, cy + h * 0.35, cx + h * 0.45, cy - h * 0.18, st, rgb, a);
            }
            PinduIcon::Fps => {
                // Speedometer circle + needle
                self.fill_circle(cx, cy, h * 0.88, rgb, 0.0, rgb, a, st);
                self.draw_capsule(cx, cy + h * 0.1, cx + h * 0.45, cy - h * 0.40, st, rgb, a);
                self.fill_circle(cx, cy + h * 0.1, st * 0.85, rgb, a, rgb, 0.0, 0.0);
            }
            PinduIcon::Style => {
                // Split screen layout icon (drawer on right)
                self.fill_rounded_rect(
                    (cx - h).round() as i32,
                    (cy - h * 0.78).round() as i32,
                    (cx + h).round() as i32,
                    (cy + h * 0.78).round() as i32,
                    2.2,
                    rgb,
                    0.0,
                    rgb,
                    a,
                    st,
                );
                self.draw_capsule(cx + h * 0.18, cy - h * 0.72, cx + h * 0.18, cy + h * 0.72, st, rgb, a);
            }
            PinduIcon::Spark => {
                // Crisp 4-point sharpening star
                self.draw_capsule(cx, cy - h * 0.9, cx, cy + h * 0.9, st, rgb, a);
                self.draw_capsule(cx - h * 0.9, cy, cx + h * 0.9, cy, st, rgb, a);
                self.draw_capsule(cx - h * 0.45, cy - h * 0.45, cx + h * 0.45, cy + h * 0.45, st * 0.7, rgb, a * 0.75);
                self.draw_capsule(cx - h * 0.45, cy + h * 0.45, cx + h * 0.45, cy - h * 0.45, st * 0.7, rgb, a * 0.75);
            }
            PinduIcon::ChevronLeft => {
                self.draw_capsule(cx + h * 0.35, cy - h * 0.65, cx - h * 0.35, cy, st, rgb, a);
                self.draw_capsule(cx - h * 0.35, cy, cx + h * 0.35, cy + h * 0.65, st, rgb, a);
            }
            PinduIcon::ChevronRight => {
                self.draw_capsule(cx - h * 0.35, cy - h * 0.65, cx + h * 0.35, cy, st, rgb, a);
                self.draw_capsule(cx + h * 0.35, cy, cx - h * 0.35, cy + h * 0.65, st, rgb, a);
            }
        }
    }

    /// Draws one Pindu-style bottom hint glyph (`(A)` circle or `[LB]` pill) + label;
    /// returns the next `x` position.
    fn draw_hint_item(&self, x: i32, y: i32, glyph: &str, label: &str, circle: bool) -> i32 {
        let mut cur = x;
        if circle {
            self.fill_circle(
                (cur + 7) as f32,
                (y + 7) as f32,
                6.8,
                RGB_WHITE,
                0.0,
                RGB_WHITE,
                0.82,
                1.0,
            );
            self.text_center(self.font_small, cur, y + 3, 14, glyph, COL_WHITE);
            cur += 18;
        } else {
            let pw = (glyph.len() as i32 * 5 + 10).max(20);
            self.fill_rounded_rect(
                cur,
                y,
                cur + pw,
                y + 14,
                7.0,
                RGB_WHITE,
                0.0,
                RGB_WHITE,
                0.78,
                1.0,
            );
            self.text_center(self.font_small, cur, y + 3, pw, glyph, COL_WHITE);
            cur += pw + 5;
        }
        let lw = self.text(self.font_reg, cur, y + 2, 80, label, rgb(224, 226, 232));
        cur + lw + 12
    }

    /// Draws a Pindu ChoiceRow value (circular glass `<` `>` buttons when focused) or
    /// right-aligned state + optional subtle badge, returning the left edge of the value
    /// block so the label never overlaps.
    fn draw_console_row_value(
        &self,
        row: &qam::QamRow,
        chosen: bool,
        row_y: i32,
        right_edge: i32,
    ) -> i32 {
        if row.kind == qam::RowKind::Choice && chosen {
            let r_cx = (right_edge - 10) as f32;
            let l_cx = r_cx - 112.0;
            let cy = (row_y + 12) as f32;
            self.fill_circle(l_cx, cy, 7.0, RGB_WHITE, 0.14, RGB_WHITE, 0.0, 0.0);
            self.draw_icon(PinduIcon::ChevronLeft, l_cx, cy, 7.0, RGB_WHITE, 0.95);
            self.fill_circle(r_cx, cy, 7.0, RGB_WHITE, 0.14, RGB_WHITE, 0.0, 0.0);
            self.draw_icon(PinduIcon::ChevronRight, r_cx, cy, 7.0, RGB_WHITE, 0.95);
            self.text_center(
                self.font_bold,
                (l_cx + 9.0) as i32,
                row_y + 7,
                94,
                &row.value,
                COL_WHITE,
            );
            return (l_cx - 10.0) as i32;
        }

        let mut cur_right = right_edge;
        let badge = match row.badge {
            qam::RowBadge::Warn => Some(("!", RGB_RED, COL_RED)),
            qam::RowBadge::Restart => Some(("RST", RGB_AMBER, COL_AMBER)),
            qam::RowBadge::Bridge => Some(("MOD", RGB_JADE, COL_JADE)),
            qam::RowBadge::Live => Some(("LIVE", RGB_TEAL, COL_TEAL)),
            qam::RowBadge::None => None,
        };
        if let Some((bt, bg_rgb, fg_col)) = badge {
            let bw = if bt.len() <= 1 { 16 } else { 28 };
            self.fill_rounded_rect(
                cur_right - bw,
                row_y + 6,
                cur_right,
                row_y + 18,
                5.5,
                bg_rgb,
                0.16,
                bg_rgb,
                0.35,
                0.7,
            );
            self.text_center(self.font_small, cur_right - bw, row_y + 8, bw, bt, fg_col);
            cur_right -= bw + 6;
        }

        let val_col = if row.badge == qam::RowBadge::Warn {
            COL_RED
        } else if chosen {
            COL_WHITE
        } else {
            CONSOLE_GREY
        };
        let vw = self.text_right(
            if chosen { self.font_bold } else { self.font_reg },
            cur_right,
            row_y + 7,
            136,
            &row.value,
            val_col,
        );
        cur_right - vw
    }

    /// Renders a list slice of rows in Pindu Lobby soft-glass boxed-list cards.
    #[allow(clippy::too_many_arguments)]
    fn draw_console_rows(
        &self,
        rows: &[qam::QamRow],
        base_idx: usize,
        first: usize,
        shown: usize,
        focused_idx: Option<usize>,
        start_y: i32,
        left_x: i32,
        right_x: i32,
    ) {
        let slice = &rows[first..first + shown];
        // Pre-pass: draw soft glass card container behind each contiguous group of non-header rows.
        let mut g = 0usize;
        while g < slice.len() {
            if slice[g].kind == qam::RowKind::Header {
                g += 1;
                continue;
            }
            let start = g;
            while g < slice.len() && slice[g].kind != qam::RowKind::Header {
                g += 1;
            }
            let y0 = start_y + start as i32 * CONSOLE_ROW_H;
            let y1 = start_y + g as i32 * CONSOLE_ROW_H;
            self.fill_rounded_rect(
                left_x,
                y0,
                right_x,
                y1,
                11.0,
                RGB_WHITE,
                0.065,
                RGB_WHITE,
                0.10,
                0.8,
            );
            // Hairline dividers between sibling rows inside the boxed list.
            for k in (start + 1)..g {
                let dy = start_y + k as i32 * CONSOLE_ROW_H;
                self.fill_rect(left_x + 10, dy, right_x - 10, dy + 1, rgb(32, 34, 42));
            }
        }

        // Foreground pass: headings, crisp white focus ring, labels, values.
        for (offset, row) in slice.iter().enumerate() {
            let abs_idx = base_idx + first + offset;
            let chosen = focused_idx == Some(abs_idx);
            let y = start_y + offset as i32 * CONSOLE_ROW_H;
            if row.kind == qam::RowKind::Header {
                let upper = row.label.to_ascii_uppercase();
                self.text(
                    self.font_small,
                    left_x + 4,
                    y + 9,
                    right_x - left_x - 8,
                    &upper,
                    CONSOLE_GREY,
                );
                continue;
            }
            if chosen {
                self.fill_rounded_rect(
                    left_x,
                    y,
                    right_x,
                    y + CONSOLE_ROW_H,
                    11.0,
                    RGB_WHITE,
                    0.16,
                    RGB_WHITE,
                    0.98,
                    1.6,
                );
            }
            let val_left = self.draw_console_row_value(row, chosen, y, right_x - 8);
            let label_col = if chosen {
                COL_WHITE
            } else if row.kind == qam::RowKind::Info {
                CONSOLE_GREY
            } else {
                rgb(236, 238, 244)
            };
            let label_max = (val_left - (left_x + 10) - 6).clamp(80, 210);
            self.text(
                if chosen { self.font_bold } else { self.font_reg },
                left_x + 10,
                y + 7,
                label_max,
                &row.label,
                label_col,
            );
        }
    }

    /// Full-height right-docked Pindu Lobby Quick Access drawer (`OverlayStyle::Console`).
    pub(super) fn paint_qam_console(&self, q: &qam::QamState, snap: Option<&Snapshot>) {
        let wide = QAM_CONSOLE_SIZE.0 as i32;
        let tall = QAM_CONSOLE_SIZE.1 as i32;
        self.fill_px(
            windows::Win32::Foundation::RECT {
                left: 0,
                top: 0,
                right: self.w as i32,
                bottom: self.h as i32,
            },
            CONSOLE_BG,
        );

        let rows = q.rows();
        let focused_idx = q.clamped_row_index(&rows);
        let selectable = qam::QamState::selectable_indices(&rows);

        // 1. Pindu Status Header: bold wall-clock time on left (or back header in bridge),
        // live telemetry glass pill on right.
        if let Some(mid) = &q.active_bridge_mod {
            self.draw_icon(PinduIcon::ChevronLeft, 22.0, 22.0, 9.0, RGB_WHITE, 0.9);
            self.text(
                self.font_head,
                32,
                13,
                wide - 140,
                &format!("Mods / {mid}"),
                COL_WHITE,
            );
        } else {
            let clock = local_hhmm();
            self.text(self.font_head, 18, 12, 80, &clock, COL_WHITE);
        }
        if let Some(s) = snap {
            let pill = format!(
                "{:.0} fps · {:.1}G",
                s.fps,
                s.vram_used as f64 / (1u64 << 30) as f64
            );
            let pill_w = 114;
            let px0 = wide - 16 - pill_w;
            self.fill_rounded_rect(
                px0,
                13,
                wide - 16,
                31,
                9.0,
                RGB_WHITE,
                0.08,
                RGB_WHITE,
                0.14,
                0.8,
            );
            self.text_center(self.font_small, px0 + 4, 18, pill_w - 8, &pill, COL_WHITE);
        }

        // 2. Pindu Expanding Section Strip: active tab = wide white-glass capsule with
        // icon + label; other 5 tabs = compact grey icons.
        let active_tab = q.active_bridge_mod.is_none().then_some(q.tab);
        let tab_rects = console_tab_rects(active_tab);
        for (i, tab) in qam::QamTab::ALL.iter().enumerate() {
            let (x0, x1) = tab_rects[i];
            let active = active_tab == Some(*tab);
            let cy = (CONSOLE_STRIP_Y + CONSOLE_STRIP_H / 2) as f32;
            if active {
                self.fill_rounded_rect(
                    x0,
                    CONSOLE_STRIP_Y,
                    x1,
                    CONSOLE_STRIP_Y + CONSOLE_STRIP_H,
                    (CONSOLE_STRIP_H as f32) * 0.5,
                    RGB_WHITE,
                    0.16,
                    RGB_WHITE,
                    0.10,
                    0.7,
                );
                self.draw_icon(tab_icon(*tab), (x0 + 22) as f32, cy, 11.0, RGB_WHITE, 0.98);
                self.text(
                    self.font_bold,
                    x0 + 34,
                    CONSOLE_STRIP_Y + 8,
                    (x1 - x0 - 40).max(20),
                    tab.short_label(),
                    COL_WHITE,
                );
            } else {
                let cx = ((x0 + x1) / 2) as f32;
                self.draw_icon(tab_icon(*tab), cx, cy, 11.0, RGB_GREY, 0.85);
            }
        }

        // 3. Body: Quick gets Playing Now card + 3x2 Pindu Lobby Tile Grid + Boxed List;
        // other tabs get clean Pindu soft-glass boxed lists with slim scrollbar.
        let mut scroll_info: Option<(usize, usize, usize, i32, i32)> = None;

        if q.console_quick_tiles_active() && rows.len() >= qam::CONSOLE_QUICK_TILES {
            // Playing Now soft-glass banner card
            self.fill_rounded_rect(
                18,
                QUICK_PLAYING_Y,
                wide - 18,
                QUICK_PLAYING_Y + QUICK_PLAYING_H,
                12.0,
                RGB_WHITE,
                0.07,
                RGB_WHITE,
                0.11,
                0.8,
            );
            self.text(
                self.font_small,
                28,
                QUICK_PLAYING_Y + 6,
                120,
                "PLAYING NOW",
                CONSOLE_GREY,
            );
            self.text(
                self.font_bold,
                28,
                QUICK_PLAYING_Y + 18,
                185,
                "Grand Theft Auto VI",
                COL_WHITE,
            );
            if let Some(s) = snap {
                self.text_right(
                    self.font_small,
                    wide - 28,
                    QUICK_PLAYING_Y + 8,
                    90,
                    &format!("{:.1} ms", s.ms),
                    COL_TEAL,
                );
                self.text_right(
                    self.font_small,
                    wide - 28,
                    QUICK_PLAYING_Y + 20,
                    90,
                    &format!("1% {:.0} fps", s.low_1pct_fps),
                    CONSOLE_GREY,
                );
            }

            // 3x2 Pindu Lobby Quick Tile Grid
            for idx in 0..qam::CONSOLE_QUICK_TILES {
                let row = &rows[idx];
                let (x0, y0, x1, y1) = console_quick_tile_rect(idx);
                let chosen = focused_idx == Some(idx);
                if chosen {
                    self.fill_rounded_rect(
                        x0,
                        y0,
                        x1,
                        y1,
                        12.0,
                        RGB_WHITE,
                        0.16,
                        RGB_WHITE,
                        0.98,
                        1.8,
                    );
                } else {
                    self.fill_rounded_rect(
                        x0,
                        y0,
                        x1,
                        y1,
                        12.0,
                        RGB_TILE_BG,
                        0.85,
                        RGB_WHITE,
                        0.14,
                        0.9,
                    );
                }
                self.draw_icon(
                    quick_tile_icon(&row.action),
                    (x0 + 16) as f32,
                    (y0 + 17) as f32,
                    12.5,
                    RGB_WHITE,
                    if chosen { 1.0 } else { 0.90 },
                );
                if row.action == qam::RowAction::OpenAudioTab {
                    self.draw_icon(
                        PinduIcon::ChevronRight,
                        (x1 - 12) as f32,
                        (y0 + 16) as f32,
                        7.5,
                        RGB_GREY,
                        0.85,
                    );
                }
                self.text(
                    self.font_bold,
                    x0 + 10,
                    y0 + 40,
                    (x1 - x0 - 16).max(30),
                    &row.label,
                    COL_WHITE,
                );
                let val_col = if row.action == qam::RowAction::OverlayStyle {
                    COL_TEAL
                } else {
                    CONSOLE_GREY
                };
                self.text(
                    self.font_small,
                    x0 + 10,
                    y0 + 55,
                    (x1 - x0 - 16).max(30),
                    &row.value,
                    val_col,
                );
            }

            // Boxed list underneath tiles
            let tail = &rows[qam::CONSOLE_QUICK_TILES..];
            let tail_focus = focused_idx.and_then(|f| f.checked_sub(qam::CONSOLE_QUICK_TILES));
            let (first, shown) = console_window(tail.len(), tail_focus, QUICK_LIST_VISIBLE);
            let need_scroll = tail.len() > QUICK_LIST_VISIBLE;
            let right_x = if need_scroll { wide - 22 } else { wide - 18 };
            self.draw_console_rows(
                tail,
                qam::CONSOLE_QUICK_TILES,
                first,
                shown,
                focused_idx,
                QUICK_LIST_Y,
                18,
                right_x,
            );
            if need_scroll {
                scroll_info = Some((
                    tail.len(),
                    first,
                    shown,
                    QUICK_LIST_Y,
                    QUICK_LIST_VISIBLE as i32 * CONSOLE_ROW_H,
                ));
            }
        } else {
            let (first, shown) = console_window(rows.len(), focused_idx, CONSOLE_LIST_VISIBLE);
            let need_scroll = rows.len() > CONSOLE_LIST_VISIBLE;
            let right_x = if need_scroll { wide - 22 } else { wide - 18 };
            self.draw_console_rows(
                &rows,
                0,
                first,
                shown,
                focused_idx,
                CONSOLE_LIST_Y,
                18,
                right_x,
            );
            if need_scroll {
                scroll_info = Some((
                    rows.len(),
                    first,
                    shown,
                    CONSOLE_LIST_Y,
                    CONSOLE_LIST_VISIBLE as i32 * CONSOLE_ROW_H,
                ));
            }
        }

        // Sleek scrollbar track + thumb when a section scrolls
        if let Some((total, first, shown, y0, track_h)) = scroll_info {
            let sx = wide - 10;
            self.fill_rounded_rect(sx, y0, sx + 3, y0 + track_h, 1.5, RGB_WHITE, 0.10, RGB_WHITE, 0.0, 0.0);
            let thumb_h = ((track_h * shown as i32) / total.max(1) as i32).max(20);
            let max_first = total.saturating_sub(shown).max(1) as i32;
            let thumb_y = y0 + ((track_h - thumb_h) * first as i32) / max_first;
            self.fill_rounded_rect(sx, thumb_y, sx + 3, thumb_y + thumb_h, 1.5, RGB_WHITE, 0.72, RGB_WHITE, 0.0, 0.0);
            if !selectable.is_empty() {
                let pos = (q.current_selected() + 1).min(selectable.len());
                self.text_right(
                    self.font_small,
                    wide - 18,
                    tall - 115,
                    60,
                    &format!("{pos}/{}", selectable.len()),
                    CONSOLE_GREY,
                );
            }
        }

        // 4. Help description + optional floating pill toast
        let help_y = tall - 98;
        self.fill_rect(18, help_y - 6, wide - 18, help_y - 5, CONSOLE_RULE);
        let help = focused_idx
            .and_then(|i| rows.get(i))
            .map(|r| r.help.as_str())
            .unwrap_or("");
        for (i, line) in menu::wrap(help, 70, 3).iter().enumerate() {
            self.text(
                self.font_small,
                18,
                help_y + i as i32 * 11,
                wide - 36,
                line,
                CONSOLE_GREY,
            );
        }

        if let Some((msg, ok, _)) = &q.toast {
            let trgb = if *ok { RGB_JADE } else { RGB_RED };
            let tcol = if *ok { COL_JADE } else { COL_RED };
            self.fill_rounded_rect(
                18,
                tall - 60,
                wide - 18,
                tall - 40,
                10.0,
                trgb,
                0.15,
                trgb,
                0.45,
                0.9,
            );
            self.text_center(self.font_bold, 24, tall - 56, wide - 48, msg, tcol);
        }

        // 5. Pindu Bottom Controller / Keyboard Glyph Hint Bar
        let bar_y = tall - 30;
        self.fill_rect(18, bar_y - 8, wide - 18, bar_y - 7, CONSOLE_RULE);
        let pad_on = qam::pad_snapshot().connected;
        let on_choice = focused_idx
            .and_then(|i| rows.get(i))
            .is_some_and(|r| r.kind == qam::RowKind::Choice)
            && !(q.console_quick_tiles_active()
                && focused_idx.is_some_and(|i| i < qam::CONSOLE_QUICK_TILES));
        let mut hx = 18;
        if pad_on {
            hx = self.draw_hint_item(hx, bar_y, "A", "Select", true);
            hx = self.draw_hint_item(
                hx,
                bar_y,
                "B",
                if q.active_bridge_mod.is_some() { "Back" } else { "Close" },
                true,
            );
            if on_choice {
                let _ = self.draw_hint_item(hx, bar_y, "L/R", "Adjust", false);
            } else {
                let _ = self.draw_hint_item(hx, bar_y, "LB RB", "Section", false);
            }
        } else {
            hx = self.draw_hint_item(hx, bar_y, "Enter", "Select", false);
            hx = self.draw_hint_item(hx, bar_y, "Esc", "Close", false);
            if on_choice {
                let _ = self.draw_hint_item(hx, bar_y, "L/R", "Adjust", false);
            } else {
                let _ = self.draw_hint_item(hx, bar_y, "[ ]", "Tab", false);
            }
        }
    }

    /// Full-height left-docked Pindu Lobby Menu Drawer for classic `F1` when
    /// `OverlayStyle::Console` is active.
    pub(super) fn paint_menu_console(&self, m: &menu::Menu, saves: bool) {
        let wide = MENU_CONSOLE_SIZE.0 as i32;
        let tall = MENU_CONSOLE_SIZE.1 as i32;
        self.fill_px(
            windows::Win32::Foundation::RECT {
                left: 0,
                top: 0,
                right: self.w as i32,
                bottom: self.h as i32,
            },
            CONSOLE_BG,
        );

        let lines = m.lines();
        let chosen_line = lines
            .iter()
            .position(|l| *l == menu::Line::Row(m.selected))
            .unwrap_or(0);
        let max_vis = 18usize;
        let (first, shown) = console_window(lines.len(), Some(chosen_line), max_vis);
        let need_scroll = lines.len() > max_vis;
        let left_x = 18;
        let right_x = if need_scroll { wide - 22 } else { wide - 18 };

        // Header
        self.text(self.font_head, left_x, 14, 180, "Settings", COL_WHITE);
        let counter = format!("{}/{}", m.selected + 1, m.rows());
        self.text_right(self.font_small, right_x, 18, 80, &counter, CONSOLE_GREY);
        self.fill_rect(left_x, 40, right_x, 41, CONSOLE_RULE);

        // Pre-pass: soft-glass boxed-list containers around contiguous Row groups.
        let list_y = 50;
        let row_h = 24;
        let slice = &lines[first..first + shown];
        let mut g = 0usize;
        while g < slice.len() {
            if !matches!(slice[g], menu::Line::Row(_)) {
                g += 1;
                continue;
            }
            let start = g;
            while g < slice.len() && matches!(slice[g], menu::Line::Row(_)) {
                g += 1;
            }
            let y0 = list_y + start as i32 * row_h;
            let y1 = list_y + g as i32 * row_h;
            self.fill_rounded_rect(
                left_x,
                y0,
                right_x,
                y1,
                11.0,
                RGB_WHITE,
                0.065,
                RGB_WHITE,
                0.10,
                0.8,
            );
            for k in (start + 1)..g {
                let dy = list_y + k as i32 * row_h;
                self.fill_rect(left_x + 10, dy, right_x - 10, dy + 1, rgb(32, 34, 42));
            }
        }

        // Foreground pass: section headers, focused rings, labels, ChoiceRow arrows.
        for (offset, line) in slice.iter().enumerate() {
            let y = list_y + offset as i32 * row_h;
            match *line {
                menu::Line::Blank => {}
                menu::Line::Header(name) => {
                    self.text(
                        self.font_small,
                        left_x + 4,
                        y + 9,
                        right_x - left_x - 8,
                        &name.to_ascii_uppercase(),
                        CONSOLE_GREY,
                    );
                }
                menu::Line::Row(i) => {
                    let chosen = i == m.selected;
                    if chosen {
                        self.fill_rounded_rect(
                            left_x,
                            y,
                            right_x,
                            y + row_h,
                            11.0,
                            RGB_WHITE,
                            0.16,
                            RGB_WHITE,
                            0.98,
                            1.6,
                        );
                    }
                    if let Some(action) = m.action_at(i) {
                        let val_left = if let Some(value) = m.action_value(action) {
                            if chosen {
                                let r_cx = (right_x - 16) as f32;
                                let l_cx = r_cx - 102.0;
                                let cy = (y + 12) as f32;
                                self.fill_circle(l_cx, cy, 7.0, RGB_WHITE, 0.14, RGB_WHITE, 0.0, 0.0);
                                self.draw_icon(PinduIcon::ChevronLeft, l_cx, cy, 7.0, RGB_WHITE, 0.95);
                                self.fill_circle(r_cx, cy, 7.0, RGB_WHITE, 0.14, RGB_WHITE, 0.0, 0.0);
                                self.draw_icon(PinduIcon::ChevronRight, r_cx, cy, 7.0, RGB_WHITE, 0.95);
                                self.text_center(
                                    self.font_bold,
                                    (l_cx + 9.0) as i32,
                                    y + 7,
                                    84,
                                    &value,
                                    COL_WHITE,
                                );
                                (l_cx - 10.0) as i32
                            } else {
                                let vw = self.text_right(
                                    self.font_reg,
                                    right_x - 10,
                                    y + 7,
                                    130,
                                    &value,
                                    CONSOLE_GREY,
                                );
                                right_x - 10 - vw
                            }
                        } else {
                            right_x - 10
                        };
                        let lmax = (val_left - (left_x + 10) - 6).clamp(80, 260);
                        self.text(
                            if chosen { self.font_bold } else { self.font_reg },
                            left_x + 10,
                            y + 7,
                            lmax,
                            action.label(),
                            if chosen { COL_WHITE } else { rgb(236, 238, 244) },
                        );
                        continue;
                    }

                    let s = &m.settings[i];
                    let (val, is_def) = m.effective(i);
                    let val_text = if m.attention_for(i).is_some() {
                        "! Attention".to_owned()
                    } else if val.is_empty() {
                        "Not set".to_owned()
                    } else if is_def {
                        format!("{val} (def)")
                    } else {
                        val.to_owned()
                    };
                    let val_left = if chosen {
                        let r_cx = (right_x - 16) as f32;
                        let l_cx = r_cx - 112.0;
                        let cy = (y + 12) as f32;
                        self.fill_circle(l_cx, cy, 7.0, RGB_WHITE, 0.14, RGB_WHITE, 0.0, 0.0);
                        self.draw_icon(PinduIcon::ChevronLeft, l_cx, cy, 7.0, RGB_WHITE, 0.95);
                        self.fill_circle(r_cx, cy, 7.0, RGB_WHITE, 0.14, RGB_WHITE, 0.0, 0.0);
                        self.draw_icon(PinduIcon::ChevronRight, r_cx, cy, 7.0, RGB_WHITE, 0.95);
                        self.text_center(
                            self.font_bold,
                            (l_cx + 9.0) as i32,
                            y + 7,
                            94,
                            &val_text,
                            COL_WHITE,
                        );
                        (l_cx - 10.0) as i32
                    } else {
                        let vcol = if m.attention_for(i).is_some() {
                            COL_RED
                        } else {
                            CONSOLE_GREY
                        };
                        let vw = self.text_right(
                            self.font_reg,
                            right_x - 10,
                            y + 7,
                            136,
                            &val_text,
                            vcol,
                        );
                        right_x - 10 - vw
                    };
                    let lmax = (val_left - (left_x + 10) - 6).clamp(80, 210);
                    self.text(
                        if chosen { self.font_bold } else { self.font_reg },
                        left_x + 10,
                        y + 7,
                        lmax,
                        &s.label,
                        if chosen { COL_WHITE } else { rgb(236, 238, 244) },
                    );
                }
            }
        }

        if need_scroll {
            let sx = wide - 10;
            let track_h = max_vis as i32 * row_h;
            self.fill_rounded_rect(sx, list_y, sx + 3, list_y + track_h, 1.5, RGB_WHITE, 0.10, RGB_WHITE, 0.0, 0.0);
            let thumb_h = ((track_h * shown as i32) / lines.len().max(1) as i32).max(20);
            let max_first = lines.len().saturating_sub(shown).max(1) as i32;
            let thumb_y = list_y + ((track_h - thumb_h) * first as i32) / max_first;
            self.fill_rounded_rect(sx, thumb_y, sx + 3, thumb_y + thumb_h, 1.5, RGB_WHITE, 0.72, RGB_WHITE, 0.0, 0.0);
        }

        // Description + Footer
        let help_y = tall - 104;
        self.fill_rect(left_x, help_y - 6, right_x, help_y - 5, CONSOLE_RULE);
        let help = match (m.settings.get(m.selected), m.action()) {
            (Some(_), _) if m.attention_for(m.selected).is_some() => {
                m.attention_for(m.selected).unwrap_or_default()
            }
            (Some(s), _) => s.help.as_str(),
            (None, Some(a)) => a.help(),
            _ => "",
        };
        for (i, line) in menu::wrap(help, 74, 3).iter().enumerate() {
            self.text(
                self.font_small,
                left_x,
                help_y + i as i32 * 11,
                right_x - left_x,
                line,
                CONSOLE_GREY,
            );
        }
        let status = if saves {
            "Saved immediately to run.conf · F10 to restart"
        } else {
            "VICTORY_MENU_FILE unset · changes will not save"
        };
        self.text(self.font_small, left_x, tall - 52, right_x - left_x, status, COL_TEAL);

        let bar_y = tall - 30;
        self.fill_rect(left_x, bar_y - 8, right_x, bar_y - 7, CONSOLE_RULE);
        let mut hx = left_x;
        hx = self.draw_hint_item(hx, bar_y, "L/R", "Change", false);
        hx = self.draw_hint_item(hx, bar_y, "F10", "Restart", false);
        let _ = self.draw_hint_item(hx, bar_y, "F1", "Close", false);
    }
}
