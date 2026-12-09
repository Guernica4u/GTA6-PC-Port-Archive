//! What the launcher's window chooses, and the settings a run of larp gets
//! for it: larp's own switches (`LARP_*`, each winning over the same option
//! in larp's `settings.ini`) and its `run` flags.

use std::collections::BTreeMap;

use crate::support::adapters::GpuVendor;

/// Set for every run, as larp's own `launch.ps1` sets them: the DualSense's
/// adaptive triggers and the trainer (F1 menu).
/// `LARP_ENV_START_ONLY`: the frame-rate cap, upscaler and frame generation
/// chosen here start the run but stay changeable in the game (F1, F10).
const BASE: &[(&str, &str)] =
    &[("LARP_DS_TRIGGERS", "1"), ("LARP_TRAINER", "1"), ("LARP_ENV_START_ONLY", "1")];
/// The output sizes larp's `LARP_RESOLUTION` takes (the title's own list).
const LARP_SIZES: [(u32, u32); 6] = [
    (3840, 2160),
    (3440, 1440),
    (2560, 1440),
    (1920, 1080),
    (1664, 936),
    (1280, 720),
];
/// Whether `LARP_RESOLUTION` takes this size (one of the title's own).
pub(super) fn larp_takes(size: (u32, u32)) -> bool {
    LARP_SIZES.contains(&size)
}
/// `LARP_UPSCALER_SCALE` of each of [`PROFILES`] (`""`: the title's own upscaler).
const PROFILE_SCALES: [&str; 6] = ["", "0.667", "0.58", "0.5", "0.333", "1"];
/// The prefix of the settings the launcher passes on from what is typed in.
const PREFIX: &str = "LARP_";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Choices {
    pub exe: String,
    /// An index of [`PROFILES`].
    pub fsr: usize,
    pub fsr4: bool,
    /// The upscaler engine was picked in the launcher. Otherwise FSR 3.1 on AMD
    /// cards: launchers before this one saved FSR 4, their default, though it
    /// never reached the game there.
    pub fsr_chosen: bool,
    /// Use NVIDIA DLSS Super Resolution (via Streamline) in place of AMD FSR.
    pub dlss: bool,
    pub framegen: bool,
    /// Frame generation by FSR 3.1 where FSR 4's is offered too.
    pub framegen_3: bool,
    /// NVIDIA DLSS Frame Generation multiplier: `0` = AMD FSR FG, `2`/`3`/`4` = DLSS FG 2x/3x/4x.
    pub dlss_fg: u8,
    /// Milliseconds, as `VICTORY_FRAME_INTERVAL_MS` takes them.
    pub cap: String,
    /// Output resolution (`""` = stock 4K, `"native"` = primary monitor, or `"WxH"`).
    pub output: String,
    /// Enable the Hor+ ultrawide aspect-ratio patch (`VICTORY_ULTRAWIDE=1`).
    pub ultrawide: bool,
    pub series_s: bool,
    pub borderless: bool,
    /// No cursor over the game picture (`LARP_HIDE_CURSOR=1`).
    pub hide_cursor: bool,
    pub ray_tracing: bool,
    /// Hardware ray tracing (`VICTORY_HW_RT=1`; with `ray_tracing` only).
    pub hw_rt: bool,
    pub pc_quality: bool,
    pub fast: bool,
    pub stream: bool,
    pub soft: bool,
    pub gpu_opt: bool,
    /// `VICTORY_NVIDIA`: NVIDIA compatibility mode (auto-enabled on NVIDIA GPUs).
    pub nvidia: bool,
    /// Explicit DXGI adapter name for multi-GPU PCs (`VICTORY_D3D12_ADAPTER`);
    /// empty lets DXGI pick the preferred high-VRAM adapter automatically.
    pub adapter: String,
    /// `VICTORY_INPLACE`: 0 = off, 1 = windows, 2 = windows + title buffers.
    pub inplace: u8,
    /// Index of [`THREAD_PROFILES`] (`VICTORY_THIN_THREADS` / `VICTORY_WIDE_THREADS`).
    pub threads: usize,
    pub log: bool,
    /// Skip only the game's 4K startup intro movie (leaves in-game cutscenes intact).
    pub skip_intro: bool,
    /// Shaders translated and used pipelines warmed before each start.
    pub prepare: bool,
    /// Index of [`PROMPT_STYLES`] (`VICTORY_PROMPTS`: Xbox default, PlayStation, or Keyboard).
    pub prompts: usize,
    /// Active save profile name (`""` = built-in `"Default"` profile backed by
    /// the existing `<data>/<TitleId>/saves` folder).
    pub save_profile: String,
    /// `NAME=value` settings with `;` between them, over all others.
    pub extra: String,
    /// Index of [`CONTROLS_MODES`] (`LARP_CONTROLS`).
    pub controls_mode: usize,
    /// The folder saves, save profiles and larp's settings are kept in
    /// (`LARP_DATA_DIR`); `""` is `%LOCALAPPDATA%\revictory\data`.
    pub data_dir: String,
    /// The launcher in Simplified Chinese.
    pub chinese: bool,
    /// Mouse & keyboard: kept in `controls.ini` (`super::controls`), not in the
    /// launcher's own file.
    pub mouse: super::controls::Controls,
}

/// `LARP_CONTROLS` values and their names.
pub(super) const CONTROLS_MODES: [(&str, &str); 3] =
    [("auto", "Auto (controller or mouse)"), ("mnk", "Mouse & keyboard"), ("pad", "Controller only")];

pub(super) const PROFILES: [(&str, &str); 6] = [
    ("off", "Game's own upscaler"),
    ("quality", "Quality (1440p to 4K)"),
    ("balanced", "Balanced (1270p to 4K)"),
    ("performance", "Performance (1080p to 4K)"),
    ("ultra-performance", "Ultra Performance (720p to 4K)"),
    ("native", "Native (100% Native AA)"),
];
/// The frame-rate caps larp's `LARP_FRAME_RATE` takes, as frame intervals.
pub(super) const CAPS: [(&str, &str); 5] = [
    ("33.333", "30 fps"),
    ("25.000", "40 fps"),
    ("16.667", "60 fps"),
    ("8.333", "120 fps"),
    ("4.167", "240 fps"),
];
/// Output resolution presets offered in the Graphics tab (`key`, `label`).
/// Empty key (`""`) leaves larp's own size (its `settings.ini`, else 4K);
/// `"native"` is the primary monitor's size where it is one of the title's
/// own. Only the title's own sizes: those `LARP_RESOLUTION` takes.
pub(super) const OUTPUT_RESOLUTIONS: [(&str, &str); 7] = [
    ("", "3840\u{00d7}2160 (4K \u{00b7} Default)"),
    ("native", "Native (Monitor)"),
    ("1280x720", "1280\u{00d7}720 (720p \u{00b7} 16:9)"),
    ("1664x936", "1664\u{00d7}936 (16:9)"),
    ("1920x1080", "1920\u{00d7}1080 (1080p \u{00b7} 16:9)"),
    ("2560x1440", "2560\u{00d7}1440 (1440p \u{00b7} 16:9)"),
    ("3440x1440", "3440\u{00d7}1440 (21:9 Ultrawide)"),
];
pub(super) const INPLACE_MODES: [&str; 3] = ["Off", "Windows (1)", "Windows + Buffers (2)"];
/// Saved keys and display labels for the CPU-scaled worker thread stepper.
pub(super) const THREAD_PROFILES: [(&str, &str); 5] = [
    ("auto", "Auto"),
    ("low", "Low"),
    ("medium", "Medium"),
    ("high", "High"),
    ("max", "Max"),
];
/// Saved keys and display labels for the in-game button prompt icons (`VICTORY_PROMPTS`).
pub(super) const PROMPT_STYLES: [(&str, &str); 4] = [
    // (Nothing passed: the game's F10 choice, else its own "auto".)
    ("", "Game's choice (F10)"),
    ("xbox", "Xbox"),
    ("playstation", "PlayStation"),
    ("keyboard", "Keyboard"),
];

/// Logical CPU count used to auto-scale worker threads.
pub(super) fn logical_cpus() -> usize {
    std::thread::available_parallelism().map_or(16, usize::from)
}

/// CPU-scaled `(thin, wide)` worker thread counts for profile `idx` on `logical` CPUs.
pub(super) fn threads_for(idx: usize, logical: usize) -> (usize, usize) {
    let n = logical.max(2);
    match idx {
        1 => ((n * 3 / 8).clamp(2, 8), (n / 5).clamp(1, 4)), // Low
        2 => ((n / 2).clamp(3, 12), (n / 4).clamp(2, 6)),    // Medium
        3 => ((n * 3 / 4).clamp(4, 16), (n * 3 / 8).clamp(2, 10)), // High
        4 => (n.clamp(4, 20), (n / 2).clamp(2, 12)),         // Max
        _ => ((n * 3 / 4).clamp(4, 16), (n / 3).clamp(2, 10)), // Auto
    }
}

/// Effective `(thin, wide)` worker thread counts for profile index `idx` on this PC.
pub(super) fn thread_counts(idx: usize) -> (usize, usize) {
    threads_for(idx, logical_cpus())
}

impl Default for Choices {
    fn default() -> Self {
        Choices {
            exe: String::new(),
            fsr: 0,
            fsr4: false,
            fsr_chosen: false,
            dlss: false,
            framegen: false,
            framegen_3: false,
            dlss_fg: 0,
            // 60: a 30 cap holds back cards that run above it (v3.6 measured
            // 34-39 fps uncapped on an RX 7900 XTX at 1440p to 4K).
            cap: CAPS[2].0.into(),
            output: String::new(),
            ultrawide: false,
            series_s: false,
            borderless: false,
            hide_cursor: false,
            ray_tracing: false,
            hw_rt: false,
            pc_quality: true,
            fast: true,
            stream: true,
            soft: true,
            gpu_opt: true,
            nvidia: false,
            adapter: String::new(),
            inplace: 1,
            threads: 0,
            log: true,
            skip_intro: false,
            prepare: false,
            prompts: 0,
            save_profile: String::new(),
            extra: String::new(),
            controls_mode: 0,
            data_dir: String::new(),
            chinese: false,
            mouse: super::controls::Controls::default(),
        }
    }
}

impl Choices {
    /// Resolved `(width, height)` output resolution for display & render-size estimates.
    /// (Series S mode: the console's own 1920x1080 if none smaller is chosen.)
    pub(super) fn effective_output(&self) -> (u32, u32) {
        let (w, h) = self.chosen_output();
        if self.series_s && (self.output.trim().is_empty() || w > 1920 || h > 1080) {
            return (1920, 1080);
        }
        (w, h)
    }

    /// What the output preset `key` (of [`OUTPUT_RESOLUTIONS`]) is called in
    /// Series S mode where it is not what a start gets there: the stock
    /// entry, the monitor's own size and every size above 1920x1080 give
    /// the console's own 1920x1080 ([`Self::effective_output`]). `None`:
    /// the preset's usual name stands (always, outside Series S mode).
    pub(super) fn series_s_output_label(&self, key: &str) -> Option<String> {
        if !self.series_s {
            return None;
        }
        let held = "1920\u{00d7}1080 on Series S";
        let key = key.trim();
        if key.is_empty() {
            return Some("1920\u{00d7}1080 (Series S \u{00b7} Default)".to_owned());
        }
        if key.eq_ignore_ascii_case("native") {
            let (w, h) = crate::support::resolution::primary_monitor_size()?;
            return (w > 1920 || h > 1080).then(|| format!("Native ({held})"));
        }
        let (w, h) = crate::support::resolution::parse_output(key)?;
        (w > 1920 || h > 1080).then(|| format!("{w}\u{00d7}{h} ({held})"))
    }

    /// The output resolution chosen, whatever the console mode.
    fn chosen_output(&self) -> (u32, u32) {
        let trimmed = self.output.trim();
        if trimmed.eq_ignore_ascii_case("native") {
            return crate::support::resolution::primary_monitor_size().unwrap_or((3840, 2160));
        }
        crate::support::resolution::parse_output(trimmed).unwrap_or((3840, 2160))
    }

    /// Recommended defaults tailored to the detected GPU vendor: on NVIDIA
    /// adapters, NVIDIA compatibility mode is enabled by default alongside
    /// NVIDIA DLSS + DLSS Frame Generation (2x) and safe in-place settings.
    pub(super) fn default_for(vendor: Option<GpuVendor>) -> Self {
        let mut c = Self::default();
        if let Some(v) = vendor {
            c.apply_vendor_defaults(v);
        }
        c
    }

    /// Applies vendor-recommended settings (used both on initial auto-detect
    /// and when switching between GPUs in a multi-GPU system).
    pub(super) fn apply_vendor_defaults(&mut self, vendor: GpuVendor) {
        if vendor.is_nvidia() {
            self.nvidia = true;
            self.fsr4 = false;
            self.dlss = true;
            self.framegen_3 = true;
            self.dlss_fg = 2;
            self.inplace = 0;
        } else {
            self.nvidia = false;
            // FSR 3.1: FSR 4 costs about 11% of the frames on an RX 7900 XTX,
            // FSR 4 Lite about 3% (run route, FSR Balanced). FSR 4 stays a choice.
            self.fsr4 = false;
            self.dlss = false;
            self.framegen_3 = false;
            self.dlss_fg = 0;
            self.inplace = 1;
        }
    }
}

/// `key=value` lines.
pub(super) fn lines(text: &str) -> BTreeMap<String, String> {
    text.lines()
        .filter_map(|l| l.split_once('='))
        .map(|(k, v)| (k.trim().to_owned(), v.trim().to_owned()))
        .collect()
}

/// `text` with `key` set to `value`, its other lines as they are.
pub(super) fn with_line(text: &str, key: &str, value: &str) -> String {
    let mut out: Vec<&str> = text
        .lines()
        .filter(|l| l.split_once('=').is_none_or(|(k, _)| k.trim() != key))
        .collect();
    let line = format!("{key}={value}");
    out.push(&line);
    out.join("\n") + "\n"
}

impl Choices {
    /// From the launcher's own file and the in-game menu's (`overlay.txt`),
    /// which holds what both can change.
    #[cfg(test)]
    pub(super) fn read(own: &str, menu: &str) -> Choices {
        Self::read_for(own, menu, None)
    }

    /// As [`Self::read`], starting from the detected GPU vendor's defaults
    /// (`Choices::default_for`) and automatically setting `nvidia` from the
    /// detected/selected GPU vendor whenever one is known.
    pub(super) fn read_for(own: &str, menu: &str, vendor: Option<GpuVendor>) -> Choices {
        let (own, menu) = (lines(own), lines(menu));
        let mut c = Choices::default_for(vendor);
        let on = |key: &str, unset: bool| own.get(key).map_or(unset, |v| v == "1");
        c.exe = own.get("exe").cloned().unwrap_or_default();
        c.extra = own.get("extra").cloned().unwrap_or_default();
        c.data_dir = own.get("data_dir").cloned().unwrap_or_default();
        c.chinese = own.get("language").is_some_and(|v| v == "zh");
        if let Some(pos) = own.get("controls").and_then(|v| CONTROLS_MODES.iter().position(|(k, _)| k == v)) {
            c.controls_mode = pos;
        }
        c.dlss = on("dlss", c.dlss);
        c.framegen_3 = on("framegen_3", c.framegen_3);
        if let Some(v) = own.get("dlss_fg").and_then(|v| v.parse::<u8>().ok()) {
            c.dlss_fg = match v {
                2..=4 => v,
                _ => 0,
            };
        }
        c.output = own.get("output").cloned().unwrap_or_default();
        c.ultrawide = on("ultrawide", c.ultrawide);
        c.series_s = on("series_s", c.series_s);
        c.borderless = on("borderless", c.borderless);
        c.hide_cursor = on("hide_cursor", c.hide_cursor);
        c.ray_tracing = on("ray_tracing", c.ray_tracing);
        c.hw_rt = on("hw_rt", c.hw_rt);
        c.pc_quality = on("pc_quality", c.pc_quality);
        c.fast = on("fast", c.fast);
        c.stream = on("stream", c.stream);
        c.soft = on("soft", c.soft);
        c.gpu_opt = on("gpu_opt", c.gpu_opt);
        c.nvidia = match vendor {
            Some(v) => v.is_nvidia(),
            None => on("nvidia", c.nvidia),
        };
        if !c.nvidia {
            c.dlss = false;
            c.dlss_fg = 0;
        }
        c.adapter = own.get("adapter").cloned().unwrap_or_default();
        if let Some(v) = own.get("inplace").and_then(|v| v.parse::<u8>().ok()) {
            c.inplace = v.min(2);
        }
        if let Some(key) = own.get("threads")
            && let Some(pos) = THREAD_PROFILES.iter().position(|(k, _)| k == key)
        {
            c.threads = pos;
        }
        c.log = on("log", c.log);
        c.skip_intro = on("skip_intro", c.skip_intro);
        c.prepare = on("prepare", c.prepare);
        if let Some(key) = own.get("prompts")
            && let Some(pos) = PROMPT_STYLES
                .iter()
                .position(|(k, _)| k.eq_ignore_ascii_case(key))
        {
            c.prompts = pos;
        }
        c.save_profile = own.get("save_profile").cloned().unwrap_or_default();
        if let Some(profile) = menu.get("fsr_profile") {
            c.fsr = PROFILES.iter().position(|(k, _)| k == profile).unwrap_or(0);
        }
        c.fsr_chosen = on("fsr_chosen", false);
        if c.fsr_chosen {
            c.fsr4 = menu.get("fsr_version").map_or(c.fsr4, |v| v == "4");
        }
        c.framegen = menu.get("fsr_framegen").map_or(c.framegen, |v| v == "1");
        if let Some(cap) = menu
            .get("frame_interval_ms")
            .filter(|v| v.parse::<f64>().is_ok())
        {
            c.cap = cap.clone();
        }
        // "Uncapped" of earlier launchers is the 60 cap now: it never was
        // uncapped (it passed nothing, so the title kept its own 30), and an
        // uncapped run judders with frame generation and loads the CPU.
        if c.cap.parse::<f64>().is_ok_and(|ms| ms <= 0.0) {
            c.cap = CAPS[2].0.to_owned();
        }
        c
    }

    /// A 240 cap kept by a launcher before the one that writes `cap_checked`
    /// (`own`, the launcher's file) was most likely its "Uncapped", which
    /// v3.1 and v3.2 read as 240: the 60 cap, once. A 30 cap kept by a
    /// launcher before the one that writes `cap_60` was most likely the old
    /// default (30): the 60 cap, once. Someone who chose either chooses it
    /// again.
    pub(super) fn settle_old_cap(&mut self, own: &str) {
        let own = lines(own);
        if !own.contains_key("cap_checked") && self.cap == CAPS[4].0 {
            self.cap = CAPS[2].0.to_owned();
        }
        if !own.contains_key("cap_60") && self.cap == CAPS[0].0 {
            self.cap = CAPS[2].0.to_owned();
        }
    }

    /// The one-time cap move (`Self::settle_old_cap`) on what the launcher
    /// kept (`own`), then what the game's menus saved since (`game`, larp's
    /// `settings.ini`): a cap chosen in the game is never moved.
    pub(super) fn settle_then_take(&mut self, own: &str, game: Option<&str>) {
        self.settle_old_cap(own);
        if let Some(ini) = game {
            self.take_game_settings(ini);
        }
    }

    /// Takes the picture options the game's menus (F1, F10) saved to larp's
    /// `settings.ini` (`ini`): the frame-rate cap, the upscaler and its mode,
    /// frame generation. A `default` value leaves the launcher's choice.
    pub(super) fn take_game_settings(&mut self, ini: &str) {
        let mut get = std::collections::HashMap::new();
        for line in ini.lines() {
            if let Some((k, v)) = line.split_once('=') {
                get.insert(k.trim().to_ascii_lowercase(), v.trim().to_ascii_lowercase());
            }
        }
        let set = |k: &str| get.get(k).filter(|v| !v.is_empty() && v.as_str() != "default").map(String::as_str);
        if let Some(fps) = set("frame_rate").and_then(|v| v.parse::<f64>().ok()).filter(|f| *f > 0.0)
            && let Some((ms, _)) = CAPS.iter().find(|(ms, _)| ms.parse::<f64>().is_ok_and(|m| (1000.0 / m - fps).abs() < 1.0))
        {
            self.cap = (*ms).to_owned();
        }
        match set("upscaler") {
            Some("off") => self.fsr = 0,
            Some(up @ ("fsr" | "dlss")) => {
                if self.nvidia {
                    self.dlss = up == "dlss";
                }
                if self.fsr == 0 {
                    self.fsr = 1;
                }
            }
            _ => {}
        }
        if self.fsr != 0 {
            // PROFILES: 1 quality, 2 balanced, 3 performance, 4 ultra performance, 5 native.
            match set("upscaler_mode") {
                Some("quality" | "ultra quality") => self.fsr = 1,
                Some("balanced") => self.fsr = 2,
                Some("performance") => self.fsr = 3,
                Some("ultra performance") => self.fsr = 4,
                Some("native") => self.fsr = 5,
                _ => {}
            }
        }
        match set("frame_generation") {
            Some("off") => self.framegen = false,
            Some(times @ ("2x" | "3x" | "4x")) => {
                self.framegen = true;
                if self.nvidia && self.dlss_fg >= 2 {
                    self.dlss_fg = times.as_bytes()[0] - b'0';
                }
            }
            _ => {}
        }
        // Whose frame generation (the launcher offers DLSS's on NVIDIA cards
        // and FSR's).
        if self.nvidia {
            match set("frame_generator") {
                Some("fsr") => self.dlss_fg = 0,
                Some("dlss") if self.dlss_fg < 2 => {
                    self.dlss_fg = match set("frame_generation") {
                        Some(times @ ("3x" | "4x")) => times.as_bytes()[0] - b'0',
                        _ => 2,
                    };
                }
                _ => {}
            }
        }
    }

    /// The launcher's own file.
    pub(super) fn own(&self) -> String {
        let bit = |b: bool| if b { "1" } else { "0" };
        let inplace = self.inplace.min(2).to_string();
        let dlss_fg = match self.dlss_fg {
            2..=4 => self.dlss_fg.to_string(),
            _ => "0".to_owned(),
        };
        let threads = THREAD_PROFILES
            .get(self.threads)
            .map_or("auto", |(k, _)| *k);
        let prompts = PROMPT_STYLES.get(self.prompts).map_or("", |(k, _)| *k);
        let all = [
            ("exe", self.exe.as_str()),
            ("dlss", bit(self.dlss)),
            ("fsr_chosen", bit(self.fsr_chosen)),
            ("framegen_3", bit(self.framegen_3)),
            ("dlss_fg", dlss_fg.as_str()),
            ("output", self.output.as_str()),
            ("ultrawide", bit(self.ultrawide)),
            ("series_s", bit(self.series_s)),
            ("borderless", bit(self.borderless)),
            ("hide_cursor", bit(self.hide_cursor)),
            ("ray_tracing", bit(self.ray_tracing)),
            ("hw_rt", bit(self.hw_rt)),
            ("pc_quality", bit(self.pc_quality)),
            ("fast", bit(self.fast)),
            ("stream", bit(self.stream)),
            ("soft", bit(self.soft)),
            ("gpu_opt", bit(self.gpu_opt)),
            ("nvidia", bit(self.nvidia)),
            ("adapter", self.adapter.as_str()),
            ("inplace", inplace.as_str()),
            ("threads", threads),
            ("log", bit(self.log)),
            ("skip_intro", bit(self.skip_intro)),
            ("prepare", bit(self.prepare)),
            ("prompts", prompts),
            ("save_profile", self.save_profile.as_str()),
            ("data_dir", self.data_dir.as_str()),
            ("language", if self.chinese { "zh" } else { "en" }),
            ("controls", CONTROLS_MODES.get(self.controls_mode).map_or("auto", |(k, _)| *k)),
            ("extra", self.extra.as_str()),
            // A 240 cap kept from here on was chosen (`Self::settle_old_cap`).
            ("cap_checked", "1"),
            // A 30 cap kept from here on was chosen, not the old default.
            ("cap_60", "1"),
        ];
        all.iter()
            .map(|(k, v)| format!("{k}={}\n", v.replace(['\r', '\n'], " ")))
            .collect()
    }

    /// The menu's file with what both can change.
    pub(super) fn menu(&self, old: &str) -> String {
        let mut text = with_line(old, "fsr_profile", PROFILES[self.fsr].0);
        text = with_line(&text, "fsr_version", if self.fsr4 { "4" } else { "3" });
        text = with_line(&text, "fsr_framegen", if self.framegen { "1" } else { "0" });
        with_line(&text, "frame_interval_ms", &self.cap)
    }
    /// The settings of a run: larp's switches for what is chosen.
    pub(super) fn settings(&self, _diagnostics: bool) -> BTreeMap<String, String> {
        let mut out: BTreeMap<String, String> = BASE
            .iter()
            .map(|&(k, v)| (k.to_owned(), v.to_owned()))
            .collect();
        let mut set = |k: &str, v: &str| {
            out.insert(k.to_owned(), v.to_owned());
        };
        let upscaling = self.fsr != 0;
        // DLSS only on NVIDIA cards; FSR elsewhere (FSR 4 where the card has it,
        // else FSR 3.1: larp picks).
        let dlss = self.nvidia && self.dlss;
        set(
            "LARP_UPSCALER",
            if !upscaling {
                "off"
            } else if dlss {
                "dlss"
            } else {
                "fsr"
            },
        );
        if upscaling {
            set(
                "LARP_UPSCALER_SCALE",
                PROFILE_SCALES[self.fsr.min(PROFILE_SCALES.len() - 1)],
            );
            // The FSR version chosen (`fsr.rs` takes the newest the FidelityFX
            // loader offers of that major version: 4.1.x or 3.1.x).
            if !dlss {
                set("LARP_FSR_VERSION", if self.fsr4 { "4" } else { "3" });
            }
        }
        // Frame generation needs an upscaler: DLSS's at 2x to 4x on NVIDIA
        // cards, FSR's (2x) elsewhere.
        let dlss_fg = self.nvidia && self.dlss_fg >= 2;
        if upscaling && self.framegen {
            let times = if dlss_fg { self.dlss_fg.clamp(2, 4) } else { 2 };
            set("LARP_FRAME_GENERATION", &times.to_string());
            set("LARP_FRAME_GENERATOR", if dlss_fg { "dlss" } else { "fsr" });
        } else {
            set("LARP_FRAME_GENERATION", "0");
        }
        if self.controls_mode != 0
            && let Some((mode, _)) = CONTROLS_MODES.get(self.controls_mode)
        {
            set("LARP_CONTROLS", mode);
        }
        if let Some(fps) = frame_rate(&self.cap) {
            set("LARP_FRAME_RATE", fps);
        }
        if let Some((w, h)) = self.larp_output() {
            set("LARP_RESOLUTION", &format!("{w}x{h}"));
        }
        if self.borderless {
            set("LARP_DISPLAY_MODE", "borderless");
        }
        if self.hide_cursor {
            set("LARP_HIDE_CURSOR", "1");
        }
        // Only a choice made here: otherwise the variable would go over the
        // game's own F10 choice at every start.
        let prompts = match PROMPT_STYLES.get(self.prompts).map(|(k, _)| *k) {
            Some("xbox") => Some("xbox"),
            Some("playstation") => Some("playstation"),
            // `keys`: the value larp's F10 menu entry knows too (its run
            // takes `keyboard` as well).
            Some("keyboard") => Some("keys"),
            _ => None,
        };
        if let Some(prompts) = prompts {
            set("LARP_PROMPTS", prompts);
        }
        for (k, v) in extra(&self.extra) {
            out.insert(k, v);
        }
        out
    }

    /// `run` flags after `<game> --execute`: the console the title
    /// sees, and the title's own arguments after `--` (`-skipToIIS` skips the
    /// intro video, as larp's `launch.ps1` passes it).
    pub(super) fn run_arguments(&self) -> Vec<String> {
        let mut out = Vec::new();
        if self.series_s {
            out.extend(["--console".to_owned(), "series-s".to_owned()]);
        }
        if self.skip_intro {
            out.extend(["--".to_owned(), "-skipToIIS".to_owned()]);
        }
        out
    }

    /// The output size larp is given: the chosen one where it is one of the
    /// title's own sizes (the only ones `LARP_RESOLUTION` takes); `None`
    /// leaves larp's own (its `settings.ini`, else 4K).
    fn larp_output(&self) -> Option<(u32, u32)> {
        if self.output.trim().is_empty() && !self.series_s {
            return None;
        }
        let size = self.effective_output();
        LARP_SIZES.contains(&size).then_some(size)
    }

    pub(super) fn safe(&self) -> bool {
        !self.fast && !self.stream && !self.soft && !self.gpu_opt
    }
}

/// `LARP_FRAME_RATE` for a cap in milliseconds (30, 40 or 60 frames a
/// second, those larp takes); `None` (uncapped): larp's own.
fn frame_rate(cap_ms: &str) -> Option<&'static str> {
    let ms: f64 = cap_ms.trim().parse().ok()?;
    // "Uncapped" (0) of earlier launchers: 60 ([`Choices::read_for`]).
    if ms <= 0.0 {
        return Some("60");
    }
    let fps = 1000.0 / ms;
    [("30", 30.0), ("40", 40.0), ("60", 60.0), ("120", 120.0), ("240", 240.0)]
        .iter()
        .min_by(|a, b| (a.1 - fps).abs().total_cmp(&(b.1 - fps)))
        .map(|(text, _)| *text)
}

/// The settings typed in: `LARP_` names only, the rest is left out.
/// Settings are split by `;` or a new line, and also where a blank is
/// followed by another `LARP_NAME=` (several typed on one line); one pair
/// of quotes around a value is taken off.
pub(super) fn extra(text: &str) -> BTreeMap<String, String> {
    text.split([';', '\n'])
        .flat_map(one_line_settings)
        .filter_map(|part| part.split_once('='))
        .map(|(k, v)| (k.trim().to_uppercase(), unquoted(v.trim()).to_owned()))
        .filter(|(k, _)| {
            k.strip_prefix(PREFIX).is_some_and(|n| {
                !n.is_empty() && n.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
            })
        })
        .collect()
}

/// `part` cut before each blank-led `LARP_NAME=` after its start, so that
/// `LARP_A=1 LARP_B=2` is two settings; a value with blanks in it (a path)
/// stays whole unless a setting name follows a blank inside it.
fn one_line_settings(part: &str) -> Vec<&str> {
    let starts_setting = |rest: &str| {
        let Some((name, _)) = rest.split_once('=') else {
            return false;
        };
        name.get(..PREFIX.len())
            .is_some_and(|p| p.eq_ignore_ascii_case(PREFIX))
            && name.len() > PREFIX.len()
            && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
    };
    let mut cuts = vec![0];
    let mut prev_blank = false;
    for (i, c) in part.char_indices() {
        if prev_blank && !c.is_whitespace() && i > 0 && starts_setting(&part[i..]) {
            cuts.push(i);
        }
        prev_blank = c.is_whitespace();
    }
    cuts.push(part.len());
    cuts.windows(2).map(|w| &part[w[0]..w[1]]).collect()
}

/// `value` without one pair of matching quotes around it.
fn unquoted(value: &str) -> &str {
    for q in ['"', '\''] {
        if let Some(inner) = value.strip_prefix(q).and_then(|v| v.strip_suffix(q)) {
            return inner;
        }
    }
    value
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_chosen_is_kept() {
        let c = Choices {
            exe: r"C:\a b\game.exe".into(),
            fsr: 2,
            fsr4: true,
            fsr_chosen: true,
            dlss: true,
            framegen: true,
            framegen_3: true,
            dlss_fg: 3,
            cap: "16.667".into(),
            output: "3440x1440".into(),
            ultrawide: true,
            series_s: true,
            borderless: true,
            hide_cursor: true,
            ray_tracing: true,
            hw_rt: false,
            pc_quality: false,
            fast: false,
            stream: false,
            soft: false,
            gpu_opt: true,
            nvidia: true,
            adapter: "NVIDIA GeForce RTX 4070 SUPER".into(),
            inplace: 2,
            threads: 4,
            log: false,
            skip_intro: true,
            prepare: true,
            prompts: 1,
            save_profile: "Testing".into(),
            extra: "LARP_A=1; LARP_B=2=3".into(),
            controls_mode: 1,
            data_dir: r"D:\Saves\ReVictory".into(),
            chinese: true,
            mouse: super::super::controls::Controls::default(),
        };
        let menu = c.menu("cheats=1\nfsr_profile=quality\n");
        assert!(
            menu.contains("cheats=1\n"),
            "the menu's other settings stay: {menu}"
        );
        assert_eq!(Choices::read(&c.own(), &menu), c);
        assert_eq!(Choices::read("", ""), Choices::default());
    }

    #[test]
    fn what_a_run_of_larp_gets() {
        let off = Choices::default().settings(false);
        assert_eq!(off["LARP_UPSCALER"], "off");
        assert!(!off.contains_key("LARP_UPSCALER_SCALE"));
        assert_eq!(off["LARP_FRAME_GENERATION"], "0");
        assert_eq!(off["LARP_FRAME_RATE"], "60");
        // The game's own prompt choice stays.
        assert!(!off.contains_key("LARP_PROMPTS"));
        assert_eq!(
            (
                off["LARP_TRAINER"].as_str(),
                off["LARP_DS_TRIGGERS"].as_str()
            ),
            ("1", "1")
        );
        assert!(!off.contains_key("LARP_RESOLUTION") && !off.contains_key("LARP_DISPLAY_MODE"));
        assert!(off.keys().all(|k| k.starts_with("LARP_")));

        // AMD: FSR, its frame generation at 2x.
        let amd = Choices {
            fsr: 1,
            framegen: true,
            cap: "16.667".into(),
            ..Choices::default_for(Some(GpuVendor::Amd))
        };
        let s = amd.settings(false);
        assert_eq!(
            (
                s["LARP_UPSCALER"].as_str(),
                s["LARP_UPSCALER_SCALE"].as_str()
            ),
            ("fsr", "0.667")
        );
        assert_eq!(
            (
                s["LARP_FRAME_GENERATION"].as_str(),
                s["LARP_FRAME_GENERATOR"].as_str()
            ),
            ("2", "fsr")
        );
        // FSR 3.1 by default on AMD; FSR 4 when picked; an FSR 4 that earlier
        // launchers saved as their default, not picked, is not kept.
        assert_eq!(s["LARP_FSR_VERSION"], "3");
        let s = Choices { fsr4: true, ..amd.clone() }.settings(false);
        assert_eq!(s["LARP_FSR_VERSION"], "4");
        let old = Choices::read_for("exe=x\n", "fsr_version=4\n", Some(GpuVendor::Amd));
        assert!(!old.fsr4);
        let picked = Choices::read_for("exe=x\nfsr_chosen=1\n", "fsr_version=4\n", Some(GpuVendor::Amd));
        assert!(picked.fsr4);
        let s = amd.settings(false);
        assert_eq!(s["LARP_ENV_START_ONLY"], "1");
        // What the game's menus saved comes back to the launcher.
        let mut back = amd.clone();
        back.take_game_settings(
            "[picture]\nframe_rate = 120\nupscaler = fsr\nupscaler_mode = performance\nframe_generation = off\n",
        );
        assert_eq!((back.cap.as_str(), back.fsr, back.framegen), ("8.333", 3, false));
        back.take_game_settings("frame_rate = default\nupscaler = off\n");
        assert_eq!((back.cap.as_str(), back.fsr), ("8.333", 0));
        assert_eq!(super::frame_rate("0.000"), Some("60"));
        // An old "Uncapped" read back is the 60 cap.
        assert_eq!(Choices::read("cap=0.000\n", "frame_interval_ms=0.000\n").cap, "16.667");
        // A 240 cap from a launcher before `cap_checked` is the 60 cap once;
        // one kept since stays.
        let mut old = Choices::read("exe=x\n", "frame_interval_ms=4.167\n");
        old.settle_old_cap("exe=x\n");
        assert_eq!(old.cap, "16.667");
        let mut chosen = Choices::read("exe=x\n", "frame_interval_ms=4.167\n");
        let own = Choices { cap: "4.167".into(), ..chosen.clone() }.own();
        chosen.settle_old_cap(&own);
        assert_eq!(chosen.cap, "4.167");
        // A 30 cap from a launcher before `cap_60` (the old default) is the
        // 60 cap once; one kept since stays.
        let mut old30 = Choices::read("exe=x\n", "frame_interval_ms=33.333\n");
        old30.settle_old_cap("exe=x\ncap_checked=1\n");
        assert_eq!(old30.cap, "16.667");
        let mut chosen30 = Choices::read("exe=x\n", "frame_interval_ms=33.333\n");
        let own30 = Choices { cap: "33.333".into(), ..chosen30.clone() }.own();
        chosen30.settle_old_cap(&own30);
        assert_eq!(chosen30.cap, "33.333");
        // A 30 (or 240) cap picked in the game's menu stays, even when the
        // launcher's file predates `cap_60` (`cap_checked`).
        let mut game30 = Choices::read("exe=x\n", "frame_interval_ms=16.667\n");
        game30.settle_then_take("exe=x\ncap_checked=1\n", Some("frame_rate = 30\n"));
        assert_eq!(game30.cap, "33.333");
        let mut game240 = Choices::read("exe=x\n", "frame_interval_ms=16.667\n");
        game240.settle_then_take("exe=x\n", Some("frame_rate = 240\n"));
        assert_eq!(game240.cap, "4.167");
        // With nothing newer from the game, the old default 30 still moves.
        let mut kept30 = Choices::read("exe=x\n", "frame_interval_ms=33.333\n");
        kept30.settle_then_take("exe=x\ncap_checked=1\n", None);
        assert_eq!(kept30.cap, "16.667");
        // A game menu left at `default` does not stop the move.
        let mut def30 = Choices::read("exe=x\n", "frame_interval_ms=33.333\n");
        def30.settle_then_take("exe=x\ncap_checked=1\n", Some("frame_rate = default\n"));
        assert_eq!(def30.cap, "16.667");
        // On NVIDIA cards, whose frame generation the game's menu picked.
        let mut nv_back = Choices { fsr: 3, framegen: true, dlss_fg: 3, ..Choices::default_for(Some(GpuVendor::Nvidia)) };
        nv_back.take_game_settings("frame_generation = 2x\nframe_generator = fsr\n");
        assert_eq!(nv_back.dlss_fg, 0);
        nv_back.take_game_settings("frame_generation = 4x\nframe_generator = dlss\n");
        assert_eq!(nv_back.dlss_fg, 4);
        let s = Choices { fsr4: false, ..amd.clone() }.settings(false);
        assert_eq!(s["LARP_FSR_VERSION"], "3");
        let s = amd.settings(false);
        assert_eq!(s["LARP_FRAME_RATE"], "60");

        // NVIDIA: DLSS and its frame generation at the multiplier chosen.
        let nv = Choices {
            fsr: 3,
            framegen: true,
            dlss_fg: 4,
            ..Choices::default_for(Some(GpuVendor::Nvidia))
        };
        let s = nv.settings(false);
        assert_eq!(
            (
                s["LARP_UPSCALER"].as_str(),
                s["LARP_UPSCALER_SCALE"].as_str()
            ),
            ("dlss", "0.5")
        );
        assert_eq!(
            (
                s["LARP_FRAME_GENERATION"].as_str(),
                s["LARP_FRAME_GENERATOR"].as_str()
            ),
            ("4", "dlss")
        );

        // Frame generation needs the upscaler.
        let s = Choices {
            framegen: true,
            ..Choices::default()
        }
        .settings(false);
        assert_eq!(s["LARP_FRAME_GENERATION"], "0");

        // Sizes: the title's own only; Series S at 1920x1080.
        let s = Choices {
            output: "2560x1440".into(),
            borderless: true,
            ..Choices::default()
        }
        .settings(false);
        assert_eq!(
            (
                s["LARP_RESOLUTION"].as_str(),
                s["LARP_DISPLAY_MODE"].as_str()
            ),
            ("2560x1440", "borderless")
        );
        assert!(
            !Choices {
                output: "2560x1080".into(),
                ..Choices::default()
            }
            .settings(false)
            .contains_key("LARP_RESOLUTION")
        );
        let ss = Choices {
            series_s: true,
            ..Choices::default()
        };
        assert_eq!(ss.settings(false)["LARP_RESOLUTION"], "1920x1080");
        assert_eq!(ss.run_arguments(), ["--console", "series-s"]);

        // "Uncapped" of earlier launchers is the 60 cap (it used to leave the
        // title's own 30); the intro is skipped through the title's arguments.
        assert_eq!(
            Choices {
                cap: "0.000".into(),
                ..Choices::default()
            }
            .settings(false)["LARP_FRAME_RATE"],
            "60"
        );
        assert_eq!(
            Choices {
                skip_intro: true,
                ..Choices::default()
            }
            .run_arguments(),
            ["--", "-skipToIIS"]
        );
        assert_eq!(
            Choices {
                prompts: 3,
                ..Choices::default()
            }
            .settings(false)["LARP_PROMPTS"],
            "keys"
        );
        assert_eq!(
            Choices {
                prompts: 1,
                ..Choices::default()
            }
            .settings(false)["LARP_PROMPTS"],
            "xbox"
        );

        // What is typed in goes over the rest; only larp's settings.
        let typed = Choices {
            extra: "larp_hdr = 1; PATH=x; LARP_=2; LARP_A B=1; LARP_FRAME_RATE=40".into(),
            ..Choices::default()
        };
        let s = typed.settings(false);
        assert_eq!(
            (s["LARP_HDR"].as_str(), s["LARP_FRAME_RATE"].as_str()),
            ("1", "40")
        );
        assert!(s.keys().all(|k| k.starts_with("LARP_")));
    }

    #[test]
    fn hide_cursor_reaches_larp() {
        assert!(
            !Choices::default()
                .settings(false)
                .contains_key("LARP_HIDE_CURSOR")
        );
        let c = Choices {
            hide_cursor: true,
            ..Choices::default()
        };
        assert_eq!(c.settings(false)["LARP_HIDE_CURSOR"], "1");
        assert_eq!(Choices::read(&c.own(), ""), c);
    }

    #[test]
    fn several_settings_on_one_line_and_quoted_values() {
        let s = extra(r#"LARP_HDR=1 LARP_DLSS_PATH="D:\Games\dlss""#);
        assert_eq!(s["LARP_HDR"], "1");
        assert_eq!(s["LARP_DLSS_PATH"], r"D:\Games\dlss");
        let s = extra(r"LARP_FSR_PATH=D:\My Games\fsr; larp_x='a b'");
        assert_eq!(s["LARP_FSR_PATH"], r"D:\My Games\fsr");
        assert_eq!(s["LARP_X"], "a b");
        let s = extra("LARP_A=1 2 LARP_ B=3");
        assert_eq!(s["LARP_A"], "1 2 LARP_ B=3");
        assert_eq!(s.len(), 1);
    }
}
