//! `larp-launcher`: graphical launcher for `larp`.
//!
//! Copyright (C) 2026 Larp contributors (GPL-3.0-or-later).
//! Neon dark palette inspired by Darner (`crates/darner-gpu/src/host/font.rs`, GPL-3.0-or-later).
//! Guided launcher flow & Agility SDK verification inspired by Foxhound
//! (`readmet3xt-lab/foxhound`, GPL-3.0-or-later).
//! UI powered by `eframe` / `egui` (MIT OR Apache-2.0).

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod actions;
mod app;
mod config;
mod detect;
mod icons;
mod options;
mod theme;
mod ui_kit;

use std::path::PathBuf;
use std::sync::Arc;

use anyhow::Result;
use eframe::egui::{self, FontData, FontDefinitions, FontFamily};
use windows::Win32::Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE};
use windows::Win32::System::Threading::CreateMutexW;
use windows::core::w;

use crate::app::LauncherApp;
use crate::config::LauncherConfig;

struct InstanceGuard(HANDLE);

impl Drop for InstanceGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

fn acquire_single_instance() -> Option<InstanceGuard> {
    let handle = unsafe { CreateMutexW(None, false, w!("Local\\LarpLauncherSingleInstance")) }.ok()?;
    if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
        unsafe {
            let _ = CloseHandle(handle);
        }
        return None;
    }
    Some(InstanceGuard(handle))
}

fn install_system_fonts(ctx: &egui::Context, active_lang: &str) {
    let windir = std::env::var_os("WINDIR").unwrap_or_else(|| "C:\\Windows".into());
    let fonts_dir = PathBuf::from(windir).join("Fonts");

    let mut defs = FontDefinitions::default();
    let cjk_order = if active_lang.eq_ignore_ascii_case("zh-TW") {
        ["msjh.ttc", "msyh.ttc", "simhei.ttf"]
    } else {
        ["msyh.ttc", "msjh.ttc", "simhei.ttf"]
    };

    let mut register_font = |key: &str, file: &str| -> bool {
        let path = fonts_dir.join(file);
        let Ok(bytes) = std::fs::read(&path) else {
            return false;
        };
        defs.font_data
            .insert(key.to_owned(), Arc::new(FontData::from_owned(bytes)));
        for family in [FontFamily::Proportional, FontFamily::Monospace] {
            if let Some(list) = defs.families.get_mut(&family) {
                list.push(key.to_owned());
            }
        }
        true
    };

    for file in cjk_order {
        if register_font("win_cjk", file) {
            break;
        }
    }
    let _ = register_font("win_segoe", "segoeui.ttf");
    let _ = register_font("win_sym", "seguisym.ttf");

    ctx.set_fonts(defs);
}

fn main() -> Result<()> {
    let Some(_instance_guard) = acquire_single_instance() else {
        return Ok(());
    };

    let launcher_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(PathBuf::from))
        .unwrap_or_else(|| PathBuf::from("."));

    let config_loc = LauncherConfig::locate(&launcher_dir);
    let cfg = LauncherConfig::load_or_default(&config_loc);
    larp_core::i18n::initialize(Some(&cfg.language));
    let active_lang = larp_core::i18n::language().to_owned();

    let options = eframe::NativeOptions {
        renderer: eframe::Renderer::Wgpu,
        vsync: true,
        viewport: egui::ViewportBuilder::default()
            .with_title("Larp Launcher")
            .with_inner_size([940.0, 640.0])
            .with_min_inner_size([820.0, 560.0])
            .with_visible(false),
        ..Default::default()
    };

    eframe::run_native(
        "Larp Launcher",
        options,
        Box::new(move |cc| {
            install_system_fonts(&cc.egui_ctx, &active_lang);
            Ok(Box::new(LauncherApp::new(cc, launcher_dir, config_loc, cfg)))
        }),
    )
    .map_err(|e| anyhow::anyhow!("eframe error: {e}"))?;

    Ok(())
}
