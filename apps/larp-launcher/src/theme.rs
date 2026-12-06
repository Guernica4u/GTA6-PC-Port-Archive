//! Semantic Light/Dark design tokens and Windows DWM title-bar theming for `larp-launcher`.
//!
//! Copyright (C) 2026 Larp contributors (GPL-3.0-or-later).
//! Neon dark palette (`#0D0A16` base, `#FF4FA3` Pink, `#5CEBFF` Cyan, `#5CFFB8` Mint)
//! inspired by Darner (`crates/darner-gpu/src/host/font.rs`, GPL-3.0-or-later).

use eframe::egui::{self, Color32, CornerRadius, Stroke};

use crate::config::ThemeMode;

// Spacing & geometry scale (4/8dp rhythm)
pub const SPACE_SM: f32 = 8.0;
pub const SPACE_MD: f32 = 12.0;
pub const SPACE_LG: f32 = 16.0;
pub const RADIUS_SM: u8 = 6;
pub const RADIUS_MD: u8 = 10;
pub const RADIUS_LG: u8 = 12;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Palette {
    pub is_dark: bool,

    // Surfaces (Layer 1 -> Layer 2)
    pub bg_canvas: Color32,
    pub bg_sidebar: Color32,
    pub bg_card: Color32,
    pub bg_card_elevated: Color32,
    pub bg_input: Color32,
    pub bg_hover: Color32,
    pub bg_active: Color32,

    // Borders & dividers
    pub border_subtle: Color32,
    pub border_active: Color32,
    pub divider: Color32,

    // Accents
    pub accent_pink: Color32,
    pub accent_violet: Color32,
    pub accent_cyan: Color32,

    // Semantic status tokens
    pub state_mint: Color32,
    pub state_amber: Color32,
    pub state_coral: Color32,
    pub danger_fill: Color32,

    // Typography hierarchy (WCAG AA compliant on both bg_card and bg_canvas)
    pub text_primary: Color32,
    pub text_secondary: Color32,
    pub text_muted: Color32,

    // Windows DWM COLORREF values (`0x00BBGGRR`)
    pub caption_colorref: u32,
    pub caption_text_colorref: u32,
}

impl Palette {
    pub const DARK: Self = Self {
        is_dark: true,
        bg_canvas: Color32::from_rgb(13, 10, 22),         // #0D0A16
        bg_sidebar: Color32::from_rgb(18, 14, 30),        // #120E1E
        bg_card: Color32::from_rgb(24, 19, 41),           // #181329
        bg_card_elevated: Color32::from_rgb(33, 26, 54),  // #211A36
        bg_input: Color32::from_rgb(16, 12, 27),          // #100C1B
        bg_hover: Color32::from_rgb(44, 35, 71),          // #2C2347
        bg_active: Color32::from_rgb(56, 43, 92),         // #382B5C
        border_subtle: Color32::from_rgb(45, 35, 69),     // #2D2345
        border_active: Color32::from_rgb(77, 58, 115),    // #4D3A73
        divider: Color32::from_rgb(38, 29, 59),           // #261D3B
        accent_pink: Color32::from_rgb(255, 79, 163),     // #FF4FA3
        accent_violet: Color32::from_rgb(168, 85, 247),   // #A855F7
        accent_cyan: Color32::from_rgb(92, 235, 255),     // #5CEBFF
        state_mint: Color32::from_rgb(92, 255, 184),      // #5CFFB8
        state_amber: Color32::from_rgb(255, 184, 92),     // #FFB85C
        state_coral: Color32::from_rgb(255, 110, 140),    // #FF6E8C
        danger_fill: Color32::from_rgb(158, 42, 75),      // #9E2A4B
        text_primary: Color32::from_rgb(237, 232, 248),   // #EDE8F8
        text_secondary: Color32::from_rgb(196, 187, 216), // #C4BBD8
        text_muted: Color32::from_rgb(150, 139, 181),     // #968BB5
        caption_colorref: 0x0016_0A0D,                    // #0D0A16
        caption_text_colorref: 0x00F8_E8ED,               // #EDE8F8
    };

    pub const LIGHT: Self = Self {
        is_dark: false,
        bg_canvas: Color32::from_rgb(245, 244, 250),      // #F5F4FA
        bg_sidebar: Color32::from_rgb(236, 234, 244),     // #ECEAF4
        bg_card: Color32::from_rgb(255, 255, 255),        // #FFFFFF
        bg_card_elevated: Color32::from_rgb(242, 239, 249), // #F2EFF9
        bg_input: Color32::from_rgb(239, 235, 247),       // #EFEBF7
        bg_hover: Color32::from_rgb(229, 223, 242),       // #E5DFF2
        bg_active: Color32::from_rgb(216, 207, 240),      // #D8CFF0
        border_subtle: Color32::from_rgb(216, 210, 232),  // #D8D2E8
        border_active: Color32::from_rgb(168, 155, 201),  // #A89BC9
        divider: Color32::from_rgb(221, 215, 235),        // #DDD7EB
        accent_pink: Color32::from_rgb(200, 30, 110),     // #C81E6E
        accent_violet: Color32::from_rgb(124, 58, 237),   // #7C3AED
        accent_cyan: Color32::from_rgb(3, 105, 161),      // #0369A1
        state_mint: Color32::from_rgb(4, 120, 87),        // #047857
        state_amber: Color32::from_rgb(180, 83, 9),       // #B45309
        state_coral: Color32::from_rgb(190, 18, 60),      // #BE123C
        danger_fill: Color32::from_rgb(190, 18, 60),      // #BE123C
        text_primary: Color32::from_rgb(24, 19, 38),      // #181326
        text_secondary: Color32::from_rgb(67, 59, 89),    // #433B59
        text_muted: Color32::from_rgb(99, 91, 122),       // #635B7A
        caption_colorref: 0x00FA_F4F5,                    // #F5F4FA
        caption_text_colorref: 0x0026_1318,               // #181326
    };
}

pub fn alpha(color: Color32, a: u8) -> Color32 {
    Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), a)
}

fn relative_luminance(c: Color32) -> f32 {
    let channel = |v: u8| -> f32 {
        let s = (v as f32) / 255.0;
        if s <= 0.03928 {
            s / 12.92
        } else {
            ((s + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * channel(c.r()) + 0.7152 * channel(c.g()) + 0.0722 * channel(c.b())
}

fn contrast_ratio(a: Color32, b: Color32) -> f32 {
    let la = relative_luminance(a);
    let lb = relative_luminance(b);
    let (hi, lo) = if la > lb { (la, lb) } else { (lb, la) };
    (hi + 0.05) / (lo + 0.05)
}

/// Picks whichever of deep obsidian or white achieves higher WCAG contrast on `bg`.
pub fn contrast_text_for(bg: Color32) -> Color32 {
    let dark_fg = Color32::from_rgb(13, 10, 22);
    if contrast_ratio(dark_fg, bg) >= contrast_ratio(Color32::WHITE, bg) {
        dark_fg
    } else {
        Color32::WHITE
    }
}

fn build_style(pal: &Palette) -> egui::Style {
    let mut style = egui::Style::default();
    style.spacing.item_spacing = egui::vec2(SPACE_SM, SPACE_SM);
    style.spacing.button_padding = egui::vec2(12.0, 6.0);
    style.spacing.interact_size.y = 30.0;
    style.animation_time = 0.16;
    style.interaction.selectable_labels = false;

    let mut visuals = if pal.is_dark {
        egui::Visuals::dark()
    } else {
        egui::Visuals::light()
    };
    visuals.panel_fill = pal.bg_canvas;
    visuals.window_fill = pal.bg_card_elevated;
    visuals.faint_bg_color = pal.bg_input;
    visuals.extreme_bg_color = pal.bg_input;
    visuals.window_corner_radius = CornerRadius::same(RADIUS_LG);
    visuals.window_stroke = Stroke::new(1.0_f32, pal.border_active);

    visuals.widgets.noninteractive.bg_fill = pal.bg_card;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, pal.border_subtle);
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, pal.text_primary);
    visuals.widgets.noninteractive.corner_radius = CornerRadius::same(RADIUS_MD);

    visuals.widgets.inactive.bg_fill = pal.bg_card_elevated;
    visuals.widgets.inactive.weak_bg_fill = pal.bg_card_elevated;
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, pal.border_subtle);
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, pal.text_primary);
    visuals.widgets.inactive.corner_radius = CornerRadius::same(RADIUS_SM);

    visuals.widgets.hovered.bg_fill = pal.bg_hover;
    visuals.widgets.hovered.weak_bg_fill = pal.bg_hover;
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, pal.accent_cyan);
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.0_f32, pal.text_primary);
    visuals.widgets.hovered.corner_radius = CornerRadius::same(RADIUS_SM);
    visuals.widgets.hovered.expansion = 0.0;

    visuals.widgets.active.bg_fill = pal.bg_active;
    visuals.widgets.active.weak_bg_fill = pal.bg_active;
    visuals.widgets.active.bg_stroke = Stroke::new(1.0_f32, pal.accent_pink);
    visuals.widgets.active.fg_stroke = Stroke::new(1.0_f32, pal.text_primary);
    visuals.widgets.active.corner_radius = CornerRadius::same(RADIUS_SM);
    visuals.widgets.active.expansion = 0.0;

    visuals.selection.bg_fill = alpha(pal.accent_pink, 64);
    visuals.selection.stroke = Stroke::new(1.0_f32, pal.accent_pink);

    style.visuals = visuals;
    style
}

/// Registers both Light and Dark custom styles upfront so OS theme transitions
/// never flash `egui`'s default white theme before our palette paints.
pub fn install_egui_themes(ctx: &egui::Context, mode: ThemeMode) {
    ctx.set_style_of(egui::Theme::Dark, build_style(&Palette::DARK));
    ctx.set_style_of(egui::Theme::Light, build_style(&Palette::LIGHT));
    set_egui_theme_mode(ctx, mode);
}

pub fn set_egui_theme_mode(ctx: &egui::Context, mode: ThemeMode) {
    let pref = match mode {
        ThemeMode::System => egui::ThemePreference::System,
        ThemeMode::Dark => egui::ThemePreference::Dark,
        ThemeMode::Light => egui::ThemePreference::Light,
    };
    ctx.set_theme(pref);
}

/// Reads Windows `HKCU\Software\Microsoft\Windows\CurrentVersion\Themes\Personalize\AppsUseLightTheme`.
/// Returns `Some(true)` for Light mode, `Some(false)` for Dark mode.
pub fn detect_windows_light_theme() -> Option<bool> {
    use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
    use windows::core::w;

    let mut value: u32 = 0;
    let mut size: u32 = size_of::<u32>() as u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize"),
            w!("AppsUseLightTheme"),
            RRF_RT_REG_DWORD,
            None,
            Some((&raw mut value).cast()),
            Some(&raw mut size),
        )
    };
    if status.is_ok() {
        Some(value != 0)
    } else {
        None
    }
}

pub fn resolve_palette(ctx: &egui::Context, mode: ThemeMode) -> &'static Palette {
    match mode {
        ThemeMode::Dark => &Palette::DARK,
        ThemeMode::Light => &Palette::LIGHT,
        ThemeMode::System => {
            let is_light = match ctx.system_theme() {
                Some(egui::Theme::Light) => true,
                Some(egui::Theme::Dark) => false,
                None => detect_windows_light_theme().unwrap_or(false),
            };
            if is_light {
                &Palette::LIGHT
            } else {
                &Palette::DARK
            }
        }
    }
}

/// Applies Windows 10/11 immersive dark/light mode and matching caption bar colors via DWM
/// to the thread's top-level window (including hidden-at-startup frames before first reveal).
pub fn apply_native_title_bar_theme(palette: &Palette) {
    use windows::Win32::Foundation::{HWND, LPARAM};
    use windows::Win32::Graphics::Dwm::{
        DWMWA_CAPTION_COLOR, DWMWA_TEXT_COLOR, DWMWA_USE_IMMERSIVE_DARK_MODE,
        DwmSetWindowAttribute,
    };
    use windows::Win32::System::Threading::GetCurrentThreadId;
    use windows::Win32::UI::WindowsAndMessaging::{EnumThreadWindows, GetParent};
    use windows::core::BOOL;

    unsafe extern "system" fn enum_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
        unsafe {
            if GetParent(hwnd).ok().is_some() {
                return BOOL(1);
            }
            let pal = &*(lparam.0 as *const Palette);
            let dark: i32 = if pal.is_dark { 1 } else { 0 };
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_USE_IMMERSIVE_DARK_MODE,
                (&raw const dark).cast(),
                size_of::<i32>() as u32,
            );
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_CAPTION_COLOR,
                (&raw const pal.caption_colorref).cast(),
                size_of::<u32>() as u32,
            );
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_TEXT_COLOR,
                (&raw const pal.caption_text_colorref).cast(),
                size_of::<u32>() as u32,
            );
        }
        BOOL(1)
    }

    unsafe {
        let tid = GetCurrentThreadId();
        let ptr = (&raw const *palette) as isize;
        let _ = EnumThreadWindows(tid, Some(enum_proc), LPARAM(ptr));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_palette_wcag_aa(name: &str, pal: &Palette) {
        for (bg_name, bg) in [("bg_canvas", pal.bg_canvas), ("bg_card", pal.bg_card)] {
            for (fg_name, fg) in [
                ("text_primary", pal.text_primary),
                ("text_secondary", pal.text_secondary),
                ("text_muted", pal.text_muted),
            ] {
                let ratio = contrast_ratio(fg, bg);
                assert!(
                    ratio >= 4.5,
                    "{name} {fg_name} on {bg_name} contrast ratio {ratio:.2} < 4.5"
                );
            }
        }

        for (btn_name, fill) in [
            ("accent_pink", pal.accent_pink),
            ("accent_cyan", pal.accent_cyan),
            ("state_amber", pal.state_amber),
            ("state_coral", pal.state_coral),
            ("danger_fill", pal.danger_fill),
        ] {
            let fg = contrast_text_for(fill);
            let ratio = contrast_ratio(fg, fill);
            assert!(
                ratio >= 4.5,
                "{name} button {btn_name} foreground contrast ratio {ratio:.2} < 4.5"
            );
        }
    }

    #[test]
    fn dark_and_light_palettes_meet_wcag_aa_contrast() {
        assert_palette_wcag_aa("DARK", &Palette::DARK);
        assert_palette_wcag_aa("LIGHT", &Palette::LIGHT);
    }
}
