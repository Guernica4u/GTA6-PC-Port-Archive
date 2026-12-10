//! What the launcher's window chooses, and the settings a run gets for it:
//! those of `scripts/play.ps1` (a test holds the two to each other).

use std::collections::BTreeMap;

use victory_core::config::preset;
use victory_shader::emit::host::GpuVendor;

pub(super) type Set = &'static [(&'static str, &'static str)];

const BASE: Set = &[
    ("VICTORY_TEXTURE_NO_WAIT", "1"),
    ("VICTORY_RELAY_COPY", "1"),
    ("VICTORY_AMBIENT", "0.8"),
    ("VICTORY_FRAME_INTERVAL_MS", "33.333"),
];
const SAFE: Set = &[("VICTORY_UNDER_WIDE", "0"), ("VICTORY_LAND_ECHO", "0")];
const NOT_SAFE: Set = &[("VICTORY_THIN", "1"), ("VICTORY_JOIN_PARTS", "8"), ("VICTORY_UPLOAD_AHEAD", "1")];
const RAY_TRACING: Set = &[("VICTORY_HW_RT", "1")];
const BORDERLESS: Set = &[("VICTORY_BORDERLESS", "1")];
/// HDR10 output whenever Windows HDR is on for the game's monitor; with it
/// off, the run is SDR exactly as without the setting.
const HDR: Set = &[("VICTORY_HDR10", "auto")];
const SKIP_INTRO: Set = &[("VICTORY_SKIP_BINK", "intro")];
const FRAMEGEN: Set = &[("VICTORY_FSR_FRAMEGEN", "1")];
const DLSS: Set = &[("VICTORY_DLSS", "1")];
const NO_DLSS: Set = &[("VICTORY_DLSS", "0")];
const DLSS_FRAMEGEN: Set = &[("VICTORY_DLSS_FRAMEGEN", "1"), ("VICTORY_FSR_FRAMEGEN", "0")];
const NO_DLSS_FRAMEGEN: Set = &[("VICTORY_DLSS_FRAMEGEN", "0")];
const FAST: Set = &[
    ("VICTORY_PORT_GUARD", "1"),
    ("VICTORY_PORT_JOURNAL", "1"),
    ("VICTORY_PORT_DESCRIPTORS", "1"),
    ("VICTORY_PORT_CONSTANTS", "1"),
    ("VICTORY_CARD_BUFFERS_MIN_KB", "1024"),
    ("VICTORY_UP_QUEUE", "1"),
    ("VICTORY_JOIN_BARRIERS", "1"),
    ("VICTORY_WIDE_SPIN", "200"),
    ("VICTORY_PLACED_ORDER", "1"),
    ("VICTORY_GPU_ONLY", "1"),
    ("VICTORY_ASYNC_ALIAS", "1"),
    ("VICTORY_PIPELINE_WAIT_MS", "5"),
    ("VICTORY_PIPELINE_BOOK", "1"),
    ("VICTORY_PICKED_WRITES", "2"),
    ("VICTORY_PRECISE_BARRIERS", "1"),
    ("VICTORY_TITLE_CBV_ALIGN", "256"),
    ("VICTORY_TITLE_RING_PAGES", "64"),
    ("VICTORY_TITLE_PUMP_RETIRE", "1"),
    ("VICTORY_TITLE_PUMP_POLL", "1"),
    ("VICTORY_TITLE_PUMP_WAIT_US", "1500"),
    ("VICTORY_TITLE_POLL_MID", "1"),
    ("VICTORY_SEND_STAGE", "1"),
    ("VICTORY_TITLE_SUBMIT_MERGE", "1"),
];
const GPU_OPT: Set = &[
    ("VICTORY_JOIN_BARRIERS_MORE", "1"),
    ("VICTORY_JOIN_CLAMP_BARRIERS", "1"),
    ("VICTORY_TARGET_BARRIERS", "1"),
    ("VICTORY_CARD_BUFFERS_MIN_KB", "256"),
    ("VICTORY_LEGACY_MUL", "data"),
    ("VICTORY_SUBMIT_PREP", "full"),
    ("VICTORY_PORT_CBV", "1"),
    ("VICTORY_WINDOWS_BAR_MB", "1024"),
    ("VICTORY_SHADER_OPT", "255"),
    ("VICTORY_FAST_MATH", "1"),
    ("VICTORY_NATIVE_FP16", "1"),
    ("VICTORY_MESH_SPLIT", "0"),
    ("VICTORY_JOIN_BORROW", "1"),
    ("VICTORY_RECOMP", "2"),
];
const GPU_OPT_NO_RT: Set = &[("VICTORY_RT_PRESET", "nort")];
/// NVIDIA compatibility overrides (`VICTORY_NVIDIA=1`, auto-enabled on NVIDIA
/// GPUs): keeps D3D12-compliant mesh splitting, uses 256-byte `cbv_direct`
/// with full constant-ring alignment (`VICTORY_TITLE_CBV_ALIGN=all`, 96 pages)
/// instead of raw twins on 1M-capped descriptor heaps, disables PCIe-L0
/// `VICTORY_PORT_CONSTANTS` so large buffers (`>= 64 KiB`, up to 1536 MiB)
/// stay in VRAM without two-sided window copies (`VICTORY_CARD_WINDOWS_MB=0`,
/// ReBAR handles hot windows), fetches card readbacks in order on the direct
/// queue (`VICTORY_RELAY_COPY=0`) so async copy-queue fetches never tear live
/// culling/indirect pools, leaves large write-combined and non-coherent shader
/// outputs on the card (`VICTORY_WC_NO_BACK=1`, `MIN_KB=1024`,
/// `VICTORY_NONCOHERENT_NO_BACK=1`), disables pre-allocated empty texture
/// blocks (`VICTORY_RIPE_BLOCKS=0`), enables finer heap sync
/// (`VICTORY_SYNC_FINE=1`), and selects FSR 3.1 frame generation.
const NVIDIA: Set = &[
    ("VICTORY_NVIDIA", "1"),
    ("VICTORY_MESH_SPLIT", "1"),
    ("VICTORY_PORT_CBV", "0"),
    ("VICTORY_PORT_CONSTANTS", "0"),
    ("VICTORY_SUBMIT_PREP", "0"),
    ("VICTORY_RELAY_COPY", "0"),
    ("VICTORY_TITLE_CBV_ALIGN", "all"),
    ("VICTORY_TITLE_RING_PAGES", "96"),
    ("VICTORY_CARD_BUFFERS_MIN_KB", "64"),
    ("VICTORY_CARD_BUFFERS_MB", "1536"),
    ("VICTORY_CARD_WINDOWS_MB", "0"),
    ("VICTORY_RIPE_BLOCKS", "0"),
    ("VICTORY_SYNC_FINE", "1"),
    ("VICTORY_WC_NO_BACK", "1"),
    ("VICTORY_WC_NO_BACK_MIN_KB", "1024"),
    ("VICTORY_NONCOHERENT_NO_BACK", "1"),
    ("VICTORY_LEAVE_OUT", "02384a60fda6f2d0,731a39171b568298"),
    ("VICTORY_FRAMEGEN_VERSION", "3"),
];
const NO_NVIDIA: Set = &[("VICTORY_NVIDIA", "0")];
const PC_QUALITY: Set = &[
    (
        "VICTORY_TITLE_QUALITY",
        "directionalShadowQuality=1,localShadowQuality=1,volumetricsQuality=2,volumetricsRaymarchQuality=0,waterQuality=2,decalQuality=1,computeScratchQuality=1",
    ),
    ("VICTORY_SMALL_CULL", "1.35"),
    ("VICTORY_LOD_SCALE", "0.85"),
];
const FAST_SOFT: Set =
    &[("VICTORY_INDIRECT_BATCH_WIDE", "1"), ("VICTORY_CLAMP_SCAN", "1"), ("VICTORY_JOIN_SEND", "1")];
/// The script's `-Cbv` and `-Memory`, which the launcher does not offer.
#[cfg(test)]
const CBV: Set = &[("VICTORY_PORT_CBV", "1")];
const STREAM: Set = &[("VICTORY_TITLE_STREAM_RING", "32"), ("VICTORY_TITLE_TEX_JOB_CAPS", "2")];
const SOFT: Set =
    &[("VICTORY_SOFT_PAGES", "1"), ("VICTORY_SOFT_TITLE_MAPS", "2"), ("VICTORY_SOFT_WRITE_PAGES", "1")];
#[cfg(test)]
const MEMORY: Set = &[("VICTORY_POOL_BLOCK_MB", "32"), ("VICTORY_POOL_EVACUATE", "1")];
/// Of a diagnostics build, with and without the fast set.
const DRED: &str = "VICTORY_D3D12_DRED";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Choices {
    pub exe: String,
    /// An index of [`PROFILES`].
    pub fsr: usize,
    pub fsr4: bool,
    /// Use NVIDIA DLSS Super Resolution (via Streamline) in place of AMD FSR.
    pub dlss: bool,
    pub framegen: bool,
    /// Frame generation by FSR 3.1 where FSR 4's is offered too.
    pub framegen_3: bool,
    /// NVIDIA DLSS Frame Generation multiplier: `0` = AMD FSR FG, `2`..`6` = DLSS FG 2x..6x
    /// (Multi Frame Gen above 2x needs an RTX 50; the runtime clamps to the card's maximum).
    pub dlss_fg: u8,
    /// Milliseconds, as `VICTORY_FRAME_INTERVAL_MS` takes them.
    pub cap: String,
    /// Output resolution (`""` = stock 4K, `"native"` = primary monitor, or `"WxH"`).
    pub output: String,
    /// Enable the Hor+ ultrawide aspect-ratio patch (`VICTORY_ULTRAWIDE=1`).
    pub ultrawide: bool,
    pub series_s: bool,
    pub borderless: bool,
    /// HDR10 output when Windows HDR is on for the game's monitor
    /// (`VICTORY_HDR10=auto`; on by default).
    pub hdr: bool,
    /// An index of [`HDR_PEAKS`]: the peak brightness the game tone-maps to
    /// (`VICTORY_HDR_MAX_NITS`; 0 = what the monitor reports).
    pub hdr_peak: usize,
    pub ray_tracing: bool,
    pub pc_quality: bool,
    /// Auto-apply the Graphics menu's Low (Performance) quality preset once on
    /// startup (`VICTORY_PERFORMANCE_MODE=1`, on by default).
    pub performance_mode: bool,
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
    /// Include extra stats, GPU timings, memory breakdown, and >50ms stutter
    /// spike diagnostics in the run log (`VICTORY_STATS_LOG=1`, `VICTORY_MEM_BREAKDOWN=1`).
    pub log_stats: bool,
    /// Skip only the game's 4K startup intro movie (leaves in-game cutscenes intact).
    pub skip_intro: bool,
    /// Shaders translated and used pipelines warmed before each start.
    pub prepare: bool,
    /// Index of [`PROMPT_STYLES`] (`VICTORY_PROMPTS`: Xbox default, PlayStation, or Keyboard).
    pub prompts: usize,
    /// Full PC keyboard & mouse controls (`VICTORY_KBM_GTA=1`, direct 1:1 raw mouse camera,
    /// keyboard driving W/S + Shift/Ctrl + LMB/RMB, and GTA V PC `auto` vehicle camera).
    pub kbm: bool,
    /// Enable the custom in-game phone YouTube app (`VICTORY_PHONE_YOUTUBE=1`, off by default).
    pub phone_youtube: bool,
    /// Active save profile name (`""` = built-in `"Default"` profile backed by
    /// the existing `<data>/<TitleId>/saves` folder).
    pub save_profile: String,
    /// Whether the first-launch optimized shader pack prompt has already been shown.
    pub shader_pack_prompted: bool,
    /// Last shader pack GitHub release `version_id` the user dismissed with "NOT NOW".
    pub shader_pack_dismissed: String,
    /// `NAME=value` settings with `;` between them, over all others.
    pub extra: String,
}

pub(super) const PROFILES: [(&str, &str); 6] = [
    ("off", "Game's own upscaler"),
    ("quality", "Quality (1440p to 4K)"),
    ("balanced", "Balanced (1270p to 4K)"),
    ("performance", "Performance (1080p to 4K)"),
    ("ultra-performance", "Ultra Performance (720p to 4K)"),
    ("native", "Native (100% Native AA)"),
];
pub(super) const CAPS: [(&str, &str); 4] =
    [("33.333", "30 fps"), ("25.000", "40 fps"), ("16.667", "60 fps"), ("0.000", "Uncapped")];
/// Output resolution presets offered in the Graphics tab (`key`, `label`).
/// Empty key (`""`) leaves the title at stock 4K (`3840x2160`) without patching
/// `VICTORY_OUTPUT`; `"native"` resolves the primary monitor's exact size.
pub(super) const OUTPUT_RESOLUTIONS: [(&str, &str); 13] = [
    ("", "3840\u{00d7}2160 (4K \u{00b7} Default)"),
    ("native", "Native (Monitor)"),
    ("1280x720", "1280\u{00d7}720 (720p \u{00b7} 16:9)"),
    ("1920x1080", "1920\u{00d7}1080 (1080p \u{00b7} 16:9)"),
    ("2560x1440", "2560\u{00d7}1440 (1440p \u{00b7} 16:9)"),
    ("1920x1200", "1920\u{00d7}1200 (16:10)"),
    ("2560x1600", "2560\u{00d7}1600 (16:10)"),
    ("2560x1080", "2560\u{00d7}1080 (21:9 Ultrawide)"),
    ("3440x1440", "3440\u{00d7}1440 (21:9 Ultrawide)"),
    ("3840x1600", "3840\u{00d7}1600 (21:9 Ultrawide)"),
    ("3840x1080", "3840\u{00d7}1080 (32:9 Super UW)"),
    ("5120x1440", "5120\u{00d7}1440 (32:9 Super UW)"),
    ("5120x2160", "5120\u{00d7}2160 (21:9 5K2K)"),
];
/// HDR peak brightness presets (`VICTORY_HDR_MAX_NITS` value, label). Empty:
/// what the monitor reports (its EDID, as Windows reads it), which OLEDs in
/// a "True Black 400" mode and some TVs over- or under-state.
pub(super) const HDR_PEAKS: [(&str, &str); 8] = [
    ("", "Monitor's own"),
    ("400", "400 nits"),
    ("600", "600 nits"),
    ("800", "800 nits"),
    ("1000", "1000 nits"),
    ("1500", "1500 nits"),
    ("2000", "2000 nits"),
    ("4000", "4000 nits"),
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
    ("auto", "Auto (Dynamic)"),
    ("", "Xbox"),
    ("playstation", "PlayStation"),
    ("keyboard", "Keyboard"),
];

/// Logical CPU count used to auto-scale worker threads (8 if Windows cannot
/// say, as the game's own thin-list default does).
pub(super) fn logical_cpus() -> usize {
    std::thread::available_parallelism().map_or(8, usize::from)
}

/// CPU-scaled `(thin, wide)` worker thread counts for profile `idx` on
/// `logical` CPUs. Auto's thin count comes from the game's own rule
/// ([`victory_gpu::list::default_thin_threads`]) so that the launcher and the
/// game cannot disagree about it.
pub(super) fn threads_for(idx: usize, logical: usize) -> (usize, usize) {
    let n = logical.max(2);
    match idx {
        1 => ((n * 3 / 8).clamp(2, 8), (n / 5).clamp(1, 4)),        // Low
        2 => ((n / 2).clamp(3, 12), (n / 4).clamp(2, 6)),           // Medium
        3 => ((n * 3 / 4).clamp(4, 24), (n * 3 / 8).clamp(2, 10)),  // High
        4 => (n.clamp(4, 32), (n / 2).clamp(2, 12)),                // Max
        _ => (victory_gpu::list::default_thin_threads(n), (n / 3).clamp(2, 10)), // Auto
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
            fsr4: true,
            dlss: false,
            framegen: false,
            framegen_3: false,
            dlss_fg: 0,
            cap: CAPS[0].0.into(),
            output: String::new(),
            ultrawide: false,
            series_s: false,
            borderless: false,
            hdr: true,
            hdr_peak: 0,
            ray_tracing: false,
            pc_quality: true,
            performance_mode: true,
            fast: true,
            stream: true,
            soft: true,
            gpu_opt: true,
            nvidia: false,
            adapter: String::new(),
            inplace: 1,
            threads: 0,
            log: true,
            log_stats: false,
            skip_intro: false,
            prepare: false,
            prompts: 0,
            kbm: true,
            phone_youtube: false,
            save_profile: String::new(),
            shader_pack_prompted: false,
            shader_pack_dismissed: String::new(),
            extra: String::new(),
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
            let (w, h) = victory_loader::resolution::primary_monitor_size()?;
            return (w > 1920 || h > 1080).then(|| format!("Native ({held})"));
        }
        let (w, h) = victory_loader::resolution::parse_output(key)?;
        (w > 1920 || h > 1080).then(|| format!("{w}\u{00d7}{h} ({held})"))
    }

    /// The output resolution chosen, whatever the console mode.
    fn chosen_output(&self) -> (u32, u32) {
        let trimmed = self.output.trim();
        if trimmed.eq_ignore_ascii_case("native") {
            return victory_loader::resolution::primary_monitor_size().unwrap_or((3840, 2160));
        }
        victory_loader::resolution::parse_output(trimmed).unwrap_or((3840, 2160))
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
            self.fsr4 = true;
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
    let mut out: Vec<&str> =
        text.lines().filter(|l| l.split_once('=').is_none_or(|(k, _)| k.trim() != key)).collect();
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
        c.dlss = on("dlss", c.dlss);
        c.framegen_3 = on("framegen_3", c.framegen_3);
        if let Some(v) = own.get("dlss_fg").and_then(|v| v.parse::<u8>().ok()) {
            c.dlss_fg = match v {
                2..=6 => v,
                _ => 0,
            };
        }
        c.output = own.get("output").cloned().unwrap_or_default();
        c.ultrawide = on("ultrawide", c.ultrawide);
        c.series_s = on("series_s", c.series_s);
        c.borderless = on("borderless", c.borderless);
        c.hdr = on("hdr", c.hdr);
        if let Some(key) = own.get("hdr_peak")
            && let Some(pos) = HDR_PEAKS.iter().position(|(k, _)| k == key)
        {
            c.hdr_peak = pos;
        }
        c.ray_tracing = on("ray_tracing", c.ray_tracing);
        c.pc_quality = on("pc_quality", c.pc_quality);
        c.performance_mode = on("performance_mode", c.performance_mode);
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
        c.log_stats = on("log_stats", c.log_stats);
        c.skip_intro = on("skip_intro", c.skip_intro);
        c.prepare = on("prepare", c.prepare);
        if let Some(key) = own.get("prompts")
            && let Some(pos) = PROMPT_STYLES.iter().position(|(k, _)| k.eq_ignore_ascii_case(key))
        {
            c.prompts = pos;
        }
        c.kbm = on("kbm", c.kbm);
        c.phone_youtube = on("phone_youtube", c.phone_youtube);
        c.save_profile = own.get("save_profile").cloned().unwrap_or_default();
        c.shader_pack_prompted = on("shader_pack_prompted", c.shader_pack_prompted);
        c.shader_pack_dismissed = own.get("shader_pack_dismissed").cloned().unwrap_or_default();
        if let Some(profile) = menu.get("fsr_profile") {
            c.fsr = PROFILES.iter().position(|(k, _)| k == profile).unwrap_or(0);
        }
        c.fsr4 = menu.get("fsr_version").map_or(c.fsr4, |v| v == "4");
        c.framegen = menu.get("fsr_framegen").map_or(c.framegen, |v| v == "1");
        if let Some(cap) = menu.get("frame_interval_ms").filter(|v| v.parse::<f64>().is_ok()) {
            c.cap = cap.clone();
        }
        c
    }

    /// The launcher's own file.
    pub(super) fn own(&self) -> String {
        let bit = |b: bool| if b { "1" } else { "0" };
        let inplace = self.inplace.min(2).to_string();
        let dlss_fg = match self.dlss_fg {
            2..=6 => self.dlss_fg.to_string(),
            _ => "0".to_owned(),
        };
        let threads = THREAD_PROFILES.get(self.threads).map_or("auto", |(k, _)| *k);
        let prompts = PROMPT_STYLES.get(self.prompts).map_or("", |(k, _)| *k);
        let hdr_peak = HDR_PEAKS.get(self.hdr_peak).map_or("", |(k, _)| *k);
        let all = [
            ("exe", self.exe.as_str()),
            ("dlss", bit(self.dlss)),
            ("framegen_3", bit(self.framegen_3)),
            ("dlss_fg", dlss_fg.as_str()),
            ("output", self.output.as_str()),
            ("ultrawide", bit(self.ultrawide)),
            ("series_s", bit(self.series_s)),
            ("borderless", bit(self.borderless)),
            ("hdr", bit(self.hdr)),
            ("hdr_peak", hdr_peak),
            ("ray_tracing", bit(self.ray_tracing)),
            ("pc_quality", bit(self.pc_quality)),
            ("performance_mode", bit(self.performance_mode)),
            ("fast", bit(self.fast)),
            ("stream", bit(self.stream)),
            ("soft", bit(self.soft)),
            ("gpu_opt", bit(self.gpu_opt)),
            ("nvidia", bit(self.nvidia)),
            ("adapter", self.adapter.as_str()),
            ("inplace", inplace.as_str()),
            ("threads", threads),
            ("log", bit(self.log)),
            ("log_stats", bit(self.log_stats)),
            ("skip_intro", bit(self.skip_intro)),
            ("prepare", bit(self.prepare)),
            ("prompts", prompts),
            ("kbm", bit(self.kbm)),
            ("phone_youtube", bit(self.phone_youtube)),
            ("save_profile", self.save_profile.as_str()),
            ("shader_pack_prompted", bit(self.shader_pack_prompted)),
            ("shader_pack_dismissed", self.shader_pack_dismissed.as_str()),
            ("extra", self.extra.as_str()),
        ];
        all.iter().map(|(k, v)| format!("{k}={}\n", v.replace(['\r', '\n'], " "))).collect()
    }

    /// The menu's file with what both can change.
    pub(super) fn menu(&self, old: &str) -> String {
        let mut text = with_line(old, "fsr_profile", PROFILES[self.fsr].0);
        text = with_line(&text, "fsr_version", if self.fsr4 { "4" } else { "3" });
        text = with_line(&text, "fsr_framegen", if self.framegen { "1" } else { "0" });
        with_line(&text, "frame_interval_ms", &self.cap)
    }

    /// The settings of a run (as `play.ps1` sets them for the same choices).
    pub(super) fn settings(&self, diagnostics: bool) -> BTreeMap<String, String> {
        let mut out = BTreeMap::new();
        let mut put = |set: Set| out.extend(set.iter().map(|&(k, v)| (k.to_owned(), v.to_owned())));
        put(BASE);
        // (The safe mode of play.ps1 is all three of these off.)
        put(if self.safe() { SAFE } else { NOT_SAFE });
        if self.ray_tracing {
            put(RAY_TRACING);
        }
        if self.pc_quality {
            put(PC_QUALITY);
        }
        if self.borderless {
            put(BORDERLESS);
        }
        if self.hdr {
            put(HDR);
        }
        if self.skip_intro {
            put(SKIP_INTRO);
        }
        if self.fast {
            put(FAST);
            if self.soft {
                put(FAST_SOFT);
            }
        }
        if self.stream {
            put(STREAM);
        }
        if self.soft {
            put(SOFT);
        }
        if self.gpu_opt {
            put(GPU_OPT);
            if !self.ray_tracing {
                put(GPU_OPT_NO_RT);
            }
        }
        put(if self.nvidia { NVIDIA } else { NO_NVIDIA });
        let fsr_on = self.fsr != 0;
        let dlss_fg_on = self.nvidia && self.framegen && fsr_on && self.dlss_fg >= 2;
        let dlss_on = self.nvidia && fsr_on && (self.dlss || dlss_fg_on);
        let fsr_fg_on = self.framegen && fsr_on && !dlss_fg_on;
        put(if dlss_on { DLSS } else { NO_DLSS });
        if dlss_fg_on {
            put(DLSS_FRAMEGEN);
        } else {
            put(NO_DLSS_FRAMEGEN);
        }
        if fsr_fg_on {
            put(FRAMEGEN);
        }
        let mut set = |k: &str, v: &str| out.insert(k.to_owned(), v.to_owned());
        if self.fast {
            let (thin, wide) = thread_counts(self.threads);
            // Auto (profile 0) leaves `VICTORY_THIN_THREADS` unset: the game
            // scales the default to the machine with
            // `victory_gpu::list::default_thin_threads`, so the rule lives in
            // one place. Low..Max are explicit choices and pin a count.
            if self.threads != 0 {
                set("VICTORY_THIN_THREADS", &thin.to_string());
            }
            set("VICTORY_WIDE_THREADS", &wide.to_string());
        }
        if self.inplace > 0 {
            set("VICTORY_INPLACE", &self.inplace.min(2).to_string());
        }
        if diagnostics {
            set(DRED, if self.fast { "faults" } else { "light" });
        }
        // (Named always, so what the menu saved for a next start does not
        // go before what is chosen here.)
        set("VICTORY_FSR_4K", if fsr_on { PROFILES[self.fsr].0 } else { "0" });
        set("VICTORY_FSR_VERSION", if self.fsr4 { "4" } else { "3" });
        if !fsr_fg_on {
            set("VICTORY_FSR_FRAMEGEN", "0");
        }
        if dlss_fg_on {
            set("VICTORY_DLSS_FG_MULT", &self.dlss_fg.clamp(2, 6).to_string());
        }
        if self.framegen_3 {
            set("VICTORY_FRAMEGEN_VERSION", "3");
        }
        if !self.adapter.trim().is_empty() {
            set("VICTORY_D3D12_ADAPTER", self.adapter.trim());
        }
        if !victory_hle::profiles::is_default_name(&self.save_profile) {
            set("VICTORY_SAVE_PROFILE", self.save_profile.trim());
        }
        if let Some(&(key, _)) = PROMPT_STYLES.get(self.prompts)
            && !key.is_empty()
        {
            set("VICTORY_PROMPTS", key);
        }
        if self.kbm {
            set("VICTORY_KBM_GTA", "1");
            set("VICTORY_MOUSE_CAMERA", "direct");
            set("VICTORY_MOUSE_RAW", "1");
            set("VICTORY_KEYBOARD_DRIVING", "1");
            set("VICTORY_VEHICLE_AUTO_CENTER", "auto");
        }
        if self.phone_youtube {
            set("VICTORY_PHONE_YOUTUBE", "1");
        }
        if self.hdr
            && let Some(&(nits, _)) = HDR_PEAKS.get(self.hdr_peak)
            && !nits.is_empty()
        {
            set("VICTORY_HDR_MAX_NITS", nits);
        }
        if self.log_stats {
            set("VICTORY_STATS_LOG", "1");
            set("VICTORY_MEM_BREAKDOWN", "1");
        }
        let out_res = self.output.trim();
        if !out_res.is_empty() && !out_res.eq_ignore_ascii_case("3840x2160") {
            set("VICTORY_OUTPUT", out_res);
        }
        let (eff_w, eff_h) = self.effective_output();
        if self.ultrawide || victory_loader::resolution::is_non_16_9(eff_w, eff_h) {
            set("VICTORY_ULTRAWIDE", "1");
        }
        set("VICTORY_FRAME_INTERVAL_MS", &self.cap);
        // Series S mode at the console's own output size, whatever the
        // settings a Series X run saved: larger ones do not start there.
        if self.series_s && (eff_w, eff_h) != self.chosen_output() {
            set("VICTORY_OUTPUT", "1920x1080");
        }
        if self.performance_mode {
            // Remove PC_QUALITY's hardcoded VICTORY_TITLE_QUALITY binary lock so
            // Performance mode can apply the full Low preset cleanly at startup
            // while keeping VICTORY_SMALL_CULL / VICTORY_LOD_SCALE and leaving
            // live F1 Graphics edits unlocked. Explicit overrides in `self.extra`
            // still apply below.
            out.remove("VICTORY_TITLE_QUALITY");
            out.insert("VICTORY_PERFORMANCE_MODE".to_owned(), "1".to_owned());
        }
        let typed = extra(&self.extra);
        out.extend(typed.iter().map(|(k, v)| (k.clone(), v.clone())));
        // Name the preset switches this launcher passes because the player
        // chose them: the child applies a `[preset]` over the rest, and a
        // launcher default must not look like an explicit override. The marker
        // is always sent, even empty, so a launcher child is never mistaken for
        // a direct `victory run` (where every `VICTORY_*` value is explicit).
        let mut chosen: std::collections::BTreeSet<&'static str> =
            std::collections::BTreeSet::new();
        if fsr_on {
            chosen.insert("VICTORY_FSR_4K");
        }
        if fsr_fg_on {
            chosen.insert("VICTORY_FSR_FRAMEGEN");
        }
        if self.cap.trim() != CAPS[0].0 {
            chosen.insert("VICTORY_FRAME_INTERVAL_MS");
        }
        if self.ray_tracing {
            chosen.insert("VICTORY_HW_RT");
        }
        for name in preset::CONTROLLED {
            if typed.contains_key(name) {
                chosen.insert(name);
            }
        }
        out.insert(
            preset::EXPLICIT_MARKER.to_owned(),
            chosen.into_iter().collect::<Vec<_>>().join(","),
        );
        out
    }

    pub(super) fn safe(&self) -> bool {
        !self.fast && !self.stream && !self.soft && !self.gpu_opt
    }
}

/// The settings typed in: `VICTORY_` names only, the rest is left out.
/// Settings are split by `;` or a new line, and also where a blank is
/// followed by another `VICTORY_NAME=` (several typed on one line); one pair
/// of quotes around a value is taken off.
pub(super) fn extra(text: &str) -> BTreeMap<String, String> {
    text.split([';', '\n'])
        .flat_map(one_line_settings)
        .filter_map(|part| part.split_once('='))
        .map(|(k, v)| (k.trim().to_uppercase(), unquoted(v.trim()).to_owned()))
        .filter(|(k, _)| k.strip_prefix("VICTORY_").is_some_and(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')))
        .collect()
}

/// `part` cut before each blank-led `VICTORY_NAME=` after its start, so that
/// `VICTORY_A=1 VICTORY_B=2` is two settings; a value with blanks in it (a
/// path) stays whole unless a setting name follows a blank inside it.
fn one_line_settings(part: &str) -> Vec<&str> {
    let starts_setting = |rest: &str| {
        let Some((name, _)) = rest.split_once('=') else { return false };
        name.get(..8).is_some_and(|p| p.eq_ignore_ascii_case("VICTORY_"))
            && name.len() > 8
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

    /// Every `VICTORY_NAME = 'value'` of play.ps1's code.
    fn script() -> std::collections::BTreeSet<(String, String)> {
        let text = include_str!("../../../../scripts/play.ps1");
        let code: String = text.lines().filter(|l| !l.trim_start().starts_with('#')).map(|l| format!("{l}\n")).collect();
        let mut out = std::collections::BTreeSet::new();
        for part in code.split("VICTORY_").skip(1) {
            let name: String = part.chars().take_while(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || *c == '_').collect();
            let rest = part[name.len()..].trim_start();
            if let Some(value) = rest.strip_prefix('=').map(str::trim_start).and_then(|r| r.strip_prefix('\'')) {
                let value = value.split('\'').next().unwrap_or("");
                out.insert((format!("VICTORY_{name}"), value.to_owned()));
            }
        }
        out
    }

    #[test]
    fn the_settings_are_those_of_the_script() {
        let mut ours: std::collections::BTreeSet<(String, String)> = [
            BASE, SAFE, NOT_SAFE, RAY_TRACING, PC_QUALITY, BORDERLESS, HDR, SKIP_INTRO, FRAMEGEN, DLSS, NO_DLSS, DLSS_FRAMEGEN, NO_DLSS_FRAMEGEN, FAST, FAST_SOFT, GPU_OPT, GPU_OPT_NO_RT, NVIDIA, NO_NVIDIA, CBV, STREAM, SOFT, MEMORY,
        ]
        .iter()
        .flat_map(|set| set.iter().map(|&(k, v)| (k.to_owned(), v.to_owned())))
        .collect();
        ours.insert((DRED.into(), "light".into()));
        ours.insert((DRED.into(), "faults".into()));
        ours.insert(("VICTORY_DUALSENSE".into(), "1".into()));
        ours.insert(("VICTORY_DUALSHOCK".into(), "1".into()));
        assert_eq!(ours, script());
    }

    #[test]
    fn what_is_chosen_is_kept() {
        let c = Choices {
            exe: r"C:\a b\game.exe".into(),
            fsr: 2,
            fsr4: false,
            dlss: true,
            framegen: true,
            framegen_3: true,
            dlss_fg: 3,
            cap: "16.667".into(),
            output: "3440x1440".into(),
            ultrawide: true,
            series_s: true,
            borderless: true,
            hdr: false,
            hdr_peak: 4,
            ray_tracing: true,
            pc_quality: false,
            performance_mode: false,
            fast: false,
            stream: false,
            soft: false,
            gpu_opt: true,
            nvidia: true,
            adapter: "NVIDIA GeForce RTX 4070 SUPER".into(),
            inplace: 2,
            threads: 4,
            log: false,
            log_stats: true,
            skip_intro: true,
            prepare: true,
            prompts: 1,
            kbm: false,
            phone_youtube: true,
            save_profile: "Testing".into(),
            shader_pack_prompted: true,
            shader_pack_dismissed: "2@2026-12-08T01:05:00Z".into(),
            extra: "VICTORY_A=1; VICTORY_B=2=3".into(),
        };
        let menu = c.menu("cheats=1\nfsr_profile=quality\n");
        assert!(menu.contains("cheats=1\n"), "the menu's other settings stay: {menu}");
        assert_eq!(Choices::read(&c.own(), &menu), c);
        assert_eq!(Choices::read("", ""), Choices::default());
        // Auto-detect enables NVIDIA mode, DLSS, DLSS FG (2x), and safe in-place on NVIDIA GPUs.
        let nv = Choices::read_for("", "", Some(GpuVendor::Nvidia));
        assert!(nv.nvidia && !nv.fsr4 && nv.dlss && nv.dlss_fg == 2 && nv.framegen_3 && nv.inplace == 0);
        let nv_env = nv.settings(false);
        assert_eq!(nv_env["VICTORY_NVIDIA"], "1");
        assert_eq!(nv_env["VICTORY_MESH_SPLIT"], "1");
        assert_eq!(nv_env["VICTORY_PORT_CBV"], "0");
        assert_eq!(nv_env["VICTORY_PORT_CONSTANTS"], "0");
        assert_eq!(nv_env["VICTORY_SUBMIT_PREP"], "0");
        assert_eq!(nv_env["VICTORY_RELAY_COPY"], "0");
        assert_eq!(nv_env["VICTORY_TITLE_CBV_ALIGN"], "all");
        assert_eq!(nv_env["VICTORY_TITLE_RING_PAGES"], "96");
        assert!(!nv_env.contains_key("VICTORY_CARD_ALL"));
        assert_eq!(nv_env["VICTORY_CARD_BUFFERS_MIN_KB"], "64");
        assert_eq!(nv_env["VICTORY_CARD_BUFFERS_MB"], "1536");
        assert_eq!(nv_env["VICTORY_CARD_WINDOWS_MB"], "0");
        assert_eq!(nv_env["VICTORY_RIPE_BLOCKS"], "0");
        assert_eq!(nv_env["VICTORY_SYNC_FINE"], "1");
        assert_eq!(nv_env["VICTORY_WC_NO_BACK"], "1");
        assert_eq!(nv_env["VICTORY_WC_NO_BACK_MIN_KB"], "1024");
        assert_eq!(nv_env["VICTORY_NONCOHERENT_NO_BACK"], "1");
        assert_eq!(nv_env["VICTORY_LEAVE_OUT"], "02384a60fda6f2d0,731a39171b568298");
        assert!(!nv_env.contains_key("VICTORY_INDIRECT_CLAMP"));
        assert_eq!(nv_env["VICTORY_FRAMEGEN_VERSION"], "3");
        assert_eq!(nv_env["VICTORY_FSR_VERSION"], "3");
        assert_eq!(nv_env["VICTORY_DLSS"], "0"); // upscaler profile is Off until chosen
        assert_eq!(nv_env["VICTORY_DLSS_FRAMEGEN"], "0");
        assert!(!nv_env.contains_key("VICTORY_INPLACE"));
        // With a 4K upscaling profile and frame generation enabled on NVIDIA, DLSS + DLSS FG activate.
        let nv_dlss = Choices { fsr: 1, framegen: true, dlss_fg: 4, ..nv };
        let nv_dlss_env = nv_dlss.settings(false);
        assert_eq!(nv_dlss_env["VICTORY_FSR_4K"], "quality");
        assert_eq!(nv_dlss_env["VICTORY_DLSS"], "1");
        assert_eq!(nv_dlss_env["VICTORY_DLSS_FRAMEGEN"], "1");
        assert_eq!(nv_dlss_env["VICTORY_DLSS_FG_MULT"], "4");
        assert_eq!(nv_dlss_env["VICTORY_FSR_FRAMEGEN"], "0");
        // Detected GPU vendor always controls NVIDIA mode (saved `nvidia=` cannot override it).
        let nv_saved_off = Choices::read_for("nvidia=0\n", "", Some(GpuVendor::Nvidia));
        assert!(nv_saved_off.nvidia);
        assert_eq!(nv_saved_off.settings(false)["VICTORY_NVIDIA"], "1");
        let amd_saved_on = Choices::read_for("nvidia=1\n", "", Some(GpuVendor::Amd));
        assert!(!amd_saved_on.nvidia);
        assert_eq!(amd_saved_on.settings(false)["VICTORY_NVIDIA"], "0");
        // AMD defaults keep NVIDIA mode and DLSS off, and saved DLSS flags are cleared on AMD.
        let amd = Choices::read_for("dlss=1\ndlss_fg=4\n", "fsr_profile=ultra-performance\n", Some(GpuVendor::Amd));
        assert!(!amd.nvidia && amd.fsr4 && !amd.dlss && amd.dlss_fg == 0 && !amd.framegen_3 && amd.inplace == 1);
        assert_eq!(amd.fsr, 4);
        assert_eq!(amd.settings(false)["VICTORY_FSR_4K"], "ultra-performance");
        assert_eq!(amd.settings(false)["VICTORY_NVIDIA"], "0");
        assert_eq!(amd.settings(false)["VICTORY_DLSS"], "0");
        assert_eq!(amd.settings(false)["VICTORY_DLSS_FRAMEGEN"], "0");
    }

    #[test]
    fn dlss_fg_multiplier_takes_two_through_six() {
        // The launcher file keeps each offered multiplier, and reads it back.
        for mult in 2..=6u8 {
            let c = Choices::read(&format!("nvidia=1\ndlss_fg={mult}\n"), "");
            assert_eq!(c.dlss_fg, mult);
            assert_eq!(Choices::read(&c.own(), "").dlss_fg, mult);
        }
        // 0/1/7 and junk are not offered (older files, hand edits): back to AMD FSR FG.
        for bad in ["0", "1", "7", "x"] {
            let c = Choices::read(&format!("nvidia=1\ndlss_fg={bad}\n"), "");
            assert_eq!(c.dlss_fg, 0, "{bad:?} is not offered");
        }
        // The run gets the chosen multiplier, clamped to 2..=6 for the child's env.
        let nv = Choices::default_for(Some(GpuVendor::Nvidia));
        for (chosen, sent) in [(2u8, "2"), (4, "4"), (5, "5"), (6, "6")] {
            let c = Choices { fsr: 1, framegen: true, dlss_fg: chosen, ..nv.clone() };
            assert_eq!(c.settings(false)["VICTORY_DLSS_FG_MULT"], sent);
        }
        let c = Choices { fsr: 1, framegen: true, dlss_fg: 9, ..nv };
        assert_eq!(c.settings(false)["VICTORY_DLSS_FG_MULT"], "6");
    }

    #[test]
    fn the_settings_file_carries_the_rage9_switches() {
        // Typed in the launcher and kept in its own file (`extra=`), the
        // switches are handed to the run as environment variables.
        let extra = "VICTORY_SMALL_CULL=1.35; VICTORY_LOW_SHADOWS=1024; \
                     VICTORY_SHADOW_CASCADES=2; VICTORY_SHADOW_DIST=low; \
                     VICTORY_LOW_VOLUMETRIC=1; VICTORY_TREE_TESS=0; \
                     VICTORY_WORLD_DIST_SCALE=0.75";
        let c = Choices { extra: extra.into(), ..Choices::default() };
        let read = Choices::read(&c.own(), "");
        assert_eq!(read.extra, extra, "the settings file kept them");
        let settings = read.settings(false);
        for (key, value) in [
            ("VICTORY_SMALL_CULL", "1.35"),
            ("VICTORY_LOW_SHADOWS", "1024"),
            ("VICTORY_SHADOW_CASCADES", "2"),
            ("VICTORY_SHADOW_DIST", "low"),
            ("VICTORY_LOW_VOLUMETRIC", "1"),
            ("VICTORY_TREE_TESS", "0"),
            ("VICTORY_WORLD_DIST_SCALE", "0.75"),
        ] {
            assert_eq!(settings.get(key).map(String::as_str), Some(value), "{key}");
            // And the overrides editor offers each one by the same name.
            assert!(crate::launcher::overrides::lookup(key).is_some(), "{key} is not offered");
        }
    }

    #[test]
    fn what_a_run_gets() {
        let c = Choices { fsr: 1, framegen: true, gpu_opt: false, inplace: 0, ..Choices::default() };
        let s = c.settings(false);
        assert_eq!(s["VICTORY_FSR_4K"], "quality");
        assert_eq!(s["VICTORY_FSR_VERSION"], "4");
        assert_eq!(s["VICTORY_FSR_FRAMEGEN"], "1");
        assert_eq!(s["VICTORY_JOIN_SEND"], "1");
        assert_eq!(s["VICTORY_CARD_BUFFERS_MIN_KB"], "1024");
        assert!(!s.contains_key("VICTORY_CARD_BUFFERS_MIN_MB"));
        assert!(!s.contains_key("VICTORY_LEGACY_MUL"));
        assert!(!s.contains_key("VICTORY_TARGET_BARRIERS"));
        assert!(!s.contains_key("VICTORY_JOIN_BARRIERS_MORE"));
        assert!(!s.contains_key("VICTORY_JOIN_CLAMP_BARRIERS"));
        assert!(!s.contains_key(DRED));
        // Defaults have Extra GPU optimizations and In-place Windows (1) enabled.
        let opt = Choices::default().settings(false);
        assert_eq!(opt["VICTORY_JOIN_BARRIERS_MORE"], "1");
        assert_eq!(opt["VICTORY_JOIN_CLAMP_BARRIERS"], "1");
        assert_eq!(opt["VICTORY_TARGET_BARRIERS"], "1");
        assert_eq!(opt["VICTORY_CARD_BUFFERS_MIN_KB"], "256");
        assert_eq!(opt["VICTORY_LEGACY_MUL"], "data");
        assert_eq!(opt["VICTORY_SUBMIT_PREP"], "full");
        assert_eq!(opt["VICTORY_PORT_CBV"], "1");
        assert_eq!(opt["VICTORY_SHADER_OPT"], "255");
        assert_eq!(opt["VICTORY_FAST_MATH"], "1");
        assert_eq!(opt["VICTORY_NATIVE_FP16"], "1");
        assert_eq!(opt["VICTORY_MESH_SPLIT"], "0");
        assert!(!opt.contains_key("VICTORY_INDIRECT_CLAMP"));
        assert!(!opt.contains_key("VICTORY_CARD_AWAKE"));
        assert_eq!(opt["VICTORY_RECOMP"], "2");
        assert_eq!(opt["VICTORY_RT_PRESET"], "nort");
        assert_eq!(opt["VICTORY_INPLACE"], "1");
        assert_eq!(opt["VICTORY_SMALL_CULL"], "1.35");
        assert_eq!(opt["VICTORY_LOD_SCALE"], "0.85");
        // Performance mode is on by default: sets VICTORY_PERFORMANCE_MODE=1 and
        // drops PC_QUALITY's hardcoded VICTORY_TITLE_QUALITY binary lock so the Low
        // preset applies cleanly across all knobs while staying live-editable in F1.
        assert_eq!(opt["VICTORY_PERFORMANCE_MODE"], "1");
        assert!(!opt.contains_key("VICTORY_TITLE_QUALITY"));
        // With Performance mode off and PC High quality on, VICTORY_TITLE_QUALITY applies.
        let pc_only = Choices { performance_mode: false, ..Choices::default() }.settings(false);
        assert!(!pc_only.contains_key("VICTORY_PERFORMANCE_MODE"));
        assert!(pc_only["VICTORY_TITLE_QUALITY"].contains("volumetricsRaymarchQuality=0"));
        assert!(!opt.contains_key("VICTORY_CARD_BUFFERS_MIN_MB"));
        let stock_q = Choices { pc_quality: false, performance_mode: false, ..Choices::default() }.settings(false);
        assert!(!stock_q.contains_key("VICTORY_TITLE_QUALITY"));
        assert!(!stock_q.contains_key("VICTORY_PERFORMANCE_MODE"));
        assert!(!stock_q.contains_key("VICTORY_SMALL_CULL"));
        assert!(!stock_q.contains_key("VICTORY_LOD_SCALE"));
        let opt_rt = Choices { ray_tracing: true, ..Choices::default() }.settings(false);
        assert!(!opt_rt.contains_key("VICTORY_RT_PRESET"));
        // In-place memory & CPU-scaled worker thread profiles.
        assert!(!s.contains_key("VICTORY_INPLACE"));
        let ip = Choices { inplace: 1, threads: 4, ..Choices::default() }.settings(false);
        assert_eq!(ip["VICTORY_INPLACE"], "1");
        let (max_thin, max_wide) = thread_counts(4);
        assert_eq!(ip["VICTORY_THIN_THREADS"], max_thin.to_string());
        assert_eq!(ip["VICTORY_WIDE_THREADS"], max_wide.to_string());
        // Auto (the default) leaves the thin count to the game's own CPU rule.
        assert!(!opt.contains_key("VICTORY_THIN_THREADS"));
        assert_eq!(opt["VICTORY_WIDE_THREADS"], thread_counts(0).1.to_string());
        // Scaling across smaller and larger CPUs for every preset.
        assert_eq!(threads_for(0, 8), (6, 2));
        assert_eq!(threads_for(1, 8), (3, 1));
        assert_eq!(threads_for(4, 8), (8, 4));
        assert_eq!(threads_for(0, 16), (14, 5));
        assert_eq!(threads_for(2, 16), (8, 4));
        assert_eq!(threads_for(4, 16), (16, 8));
        assert_eq!(threads_for(0, 32), (30, 10));
        assert_eq!(threads_for(3, 32), (24, 10));
        assert_eq!(threads_for(4, 32), (32, 12));
        // Auto never exceeds Max, and Low <= Medium <= High <= Max on any CPU count.
        for cpus in [4usize, 8, 12, 16, 24, 32, 64] {
            let (auto, _) = threads_for(0, cpus);
            let (low, _) = threads_for(1, cpus);
            let (med, _) = threads_for(2, cpus);
            let (high, _) = threads_for(3, cpus);
            let (max, _) = threads_for(4, cpus);
            assert!(low <= med && med <= high && high <= max, "cpus={cpus}");
            assert!(auto <= max, "Auto ({auto}) exceeded Max ({max}) on {cpus} CPUs");
        }
        // Skip intro sets VICTORY_SKIP_BINK=intro (and stays unset when off).
        assert!(!s.contains_key("VICTORY_SKIP_BINK"));
        // Extra diagnostic logging sets VICTORY_STATS_LOG=1 and VICTORY_MEM_BREAKDOWN=1 (off by default).
        assert!(!s.contains_key("VICTORY_STATS_LOG"));
        assert!(!s.contains_key("VICTORY_MEM_BREAKDOWN"));
        let diag = Choices { log_stats: true, ..Choices::default() };
        assert!(Choices::read(&diag.own(), "").log_stats);
        let diag_env = diag.settings(false);
        assert_eq!(diag_env["VICTORY_STATS_LOG"], "1");
        assert_eq!(diag_env["VICTORY_MEM_BREAKDOWN"], "1");
        let skipped = Choices { skip_intro: true, ..Choices::default() }.settings(false);
        assert_eq!(skipped["VICTORY_SKIP_BINK"], "intro");
        // Button prompts default to Auto (Dynamic) -> VICTORY_PROMPTS=auto,
        // or pinned to Xbox (unset), PlayStation, or Keyboard.
        assert_eq!(s["VICTORY_PROMPTS"], "auto");
        let xb = Choices { prompts: 1, ..Choices::default() }.settings(false);
        assert!(!xb.contains_key("VICTORY_PROMPTS"));
        let ps = Choices { prompts: 2, ..Choices::default() }.settings(false);
        assert_eq!(ps["VICTORY_PROMPTS"], "playstation");
        let kb = Choices { prompts: 3, ..Choices::default() }.settings(false);
        assert_eq!(kb["VICTORY_PROMPTS"], "keyboard");
        // Series S mode keeps the PC upscaler and frame generation, at the console's own output size.
        let ss = Choices { series_s: true, fsr: 1, framegen: true, ..Choices::default() }.settings(false);
        assert_eq!((ss["VICTORY_FSR_4K"].as_str(), ss["VICTORY_FSR_FRAMEGEN"].as_str()), ("quality", "1"));
        assert_eq!(ss["VICTORY_OUTPUT"], "1920x1080");
        // (And the output list says so for the entries that do not stand there.)
        let s_mode = Choices { series_s: true, ..Choices::default() };
        assert_eq!(s_mode.series_s_output_label("").as_deref(), Some("1920\u{00d7}1080 (Series S \u{00b7} Default)"));
        assert_eq!(s_mode.series_s_output_label("2560x1440").as_deref(), Some("2560\u{00d7}1440 (1920\u{00d7}1080 on Series S)"));
        assert_eq!(s_mode.series_s_output_label("1280x720"), None);
        assert_eq!(s_mode.series_s_output_label("1920x1080"), None);
        assert_eq!(Choices::default().series_s_output_label("2560x1440"), None);
        assert!(!Choices::default().settings(false).contains_key("VICTORY_OUTPUT"));
        // Frame generation needs the upscaler.
        let s = Choices { framegen: true, ..Choices::default() }.settings(true);
        assert_eq!((s["VICTORY_FSR_4K"].as_str(), s["VICTORY_FSR_FRAMEGEN"].as_str()), ("0", "0"));
        assert_eq!(s[DRED], "faults");
        let safe = Choices { fast: false, stream: false, soft: false, gpu_opt: false, ..Choices::default() }.settings(false);
        assert_eq!(safe["VICTORY_LAND_ECHO"], "0");
        assert!(!safe.contains_key("VICTORY_THIN"));
        // What is typed in goes over the rest; only our settings.
        let typed = Choices { extra: "victory_relay = 1; PATH=x; VICTORY_=2; VICTORY_A B=1".into(), ..Choices::default() };
        let s = typed.settings(false);
        assert_eq!(s["VICTORY_RELAY"], "1");
        assert!(s.keys().all(|k| k.starts_with("VICTORY_")));
        assert_eq!(extra(&typed.extra).len(), 1);
    }

    /// The explicit values a launcher child reads back from this env map.
    fn preset_explicit(env: &BTreeMap<String, String>) -> preset::Explicit {
        preset::Explicit::from_env(
            env.get(preset::EXPLICIT_MARKER).map(String::as_str),
            |name| env.get(name).cloned(),
        )
    }

    fn preset_file(name: preset::Preset) -> preset::PresetFile {
        preset::PresetFile {
            name,
            overrides: preset::Overrides::default(),
        }
    }

    #[test]
    fn a_default_launch_lets_the_preset_win() {
        let choices = Choices::default();
        let env = choices.settings(false);
        // The launcher still composes its defaults, for a run without a preset.
        assert_eq!(env["VICTORY_FSR_4K"], "0");
        assert_eq!(env["VICTORY_FSR_FRAMEGEN"], "0");
        assert_eq!(env["VICTORY_FRAME_INTERVAL_MS"], "33.333");
        assert_eq!(env["VICTORY_AMBIENT"], "0.8");
        // None of them is a choice, so the marker names none of them.
        assert_eq!(env[preset::EXPLICIT_MARKER], "");
        // A default launch gets the preset the renderer would receive.
        let settings = preset_file(preset::Preset::Balanced).resolve(&preset_explicit(&env));
        assert_eq!(settings, preset::Preset::Balanced.settings());
        assert_eq!(settings.upscaler, preset::Upscaler::Quality);
        assert!(settings.frame_gen);
        assert_eq!(settings.frame_cap_ms, 16.667);
    }

    #[test]
    fn an_explicit_launch_choice_beats_the_preset() {
        let choices = Choices {
            fsr: 4,
            framegen: true,
            cap: "16.667".into(),
            ..Choices::default()
        };
        let env = choices.settings(false);
        let chosen = env[preset::EXPLICIT_MARKER].clone();
        for name in [
            "VICTORY_FSR_4K",
            "VICTORY_FSR_FRAMEGEN",
            "VICTORY_FRAME_INTERVAL_MS",
        ] {
            assert!(chosen.split(',').any(|chosen| chosen == name), "{name}");
        }
        // The player's choices win over the preset's table.
        let settings = preset_file(preset::Preset::Quality).resolve(&preset_explicit(&env));
        assert_eq!(settings.upscaler, preset::Upscaler::UltraPerformance);
        assert!(settings.frame_gen);
        assert_eq!(settings.frame_cap_ms, 16.667);
        // The preset still sets what the player did not choose.
        assert!(settings.ray_tracing);
        assert_eq!(settings.standin, 1.0);
    }

    #[test]
    fn a_typed_override_is_explicit_and_the_rest_of_the_preset_still_applies() {
        let choices = Choices {
            extra: "VICTORY_AMBIENT=0.25; VICTORY_FSR_FRAMEGEN_ASYNC=0".into(),
            ..Choices::default()
        };
        let env = choices.settings(false);
        let chosen = env[preset::EXPLICIT_MARKER].clone();
        assert!(chosen.split(',').any(|name| name == "VICTORY_AMBIENT"));
        assert!(
            chosen
                .split(',')
                .any(|name| name == "VICTORY_FSR_FRAMEGEN_ASYNC")
        );
        assert!(!chosen.split(',').any(|name| name == "VICTORY_FSR_4K"));
        // Only the switches typed in beat the preset; the rest of the preset
        // still applies.
        let settings =
            preset_file(preset::Preset::Performance).resolve(&preset_explicit(&env));
        assert_eq!(settings.standin, 0.25);
        assert!(!settings.frame_gen_async);
        assert_eq!(settings.upscaler, preset::Upscaler::Performance);
        assert!(settings.frame_gen);
    }

    #[test]
    fn hdr_follows_windows_by_default() {
        // On by default: HDR10 whenever Windows HDR is on for the monitor
        // (the game checks), the monitor's own peak.
        let c = Choices::default();
        assert!(c.hdr && c.hdr_peak == 0);
        let s = c.settings(false);
        assert_eq!(s["VICTORY_HDR10"], "auto");
        assert!(!s.contains_key("VICTORY_HDR_MAX_NITS"));
        // A launcher file from before HDR was offered gets it too.
        assert!(Choices::read("borderless=1\n", "").hdr);
        // A peak chosen is passed on, and kept.
        let peak = HDR_PEAKS.iter().position(|(k, _)| *k == "1000").unwrap();
        let c = Choices { hdr_peak: peak, ..Choices::default() };
        assert_eq!(c.settings(false)["VICTORY_HDR_MAX_NITS"], "1000");
        assert_eq!(Choices::read(&c.own(), "").hdr_peak, peak);
        // Off: no HDR setting at all (an SDR run as before), peak or not.
        let off = Choices { hdr: false, hdr_peak: peak, ..Choices::default() };
        let s = off.settings(false);
        assert!(!s.contains_key("VICTORY_HDR10") && !s.contains_key("VICTORY_HDR_MAX_NITS"));
        assert!(!Choices::read(&off.own(), "").hdr);
        // A peak not offered (a hand edit) is the monitor's own.
        assert_eq!(Choices::read("hdr_peak=123\n", "").hdr_peak, 0);
        // Typed overrides still win.
        let typed = Choices { extra: "VICTORY_HDR10=0; VICTORY_HDR_PAPER_WHITE=250".into(), ..Choices::default() };
        let s = typed.settings(false);
        assert_eq!((s["VICTORY_HDR10"].as_str(), s["VICTORY_HDR_PAPER_WHITE"].as_str()), ("0", "250"));
    }

    #[test]
    fn several_settings_on_one_line_and_quoted_values() {
        // Typed on one line with a blank between them (issue #7): both are
        // read, and the quotes around the path are taken off.
        let s = extra(r#"VICTORY_DLSSG=3 VICTORY_DLSSG_DIR="D:\Games\dlss5nr""#);
        assert_eq!(s["VICTORY_DLSSG"], "3");
        assert_eq!(s["VICTORY_DLSSG_DIR"], r"D:\Games\dlss5nr");
        // A value with blanks stays whole, and one in quotes keeps its blanks.
        let s = extra(r"VICTORY_DLSSG_DIR=D:\My Games\dlss5nr; victory_x='a b'");
        assert_eq!(s["VICTORY_DLSSG_DIR"], r"D:\My Games\dlss5nr");
        assert_eq!(s["VICTORY_X"], "a b");
        let s = extra(r#"VICTORY_DLSSG_DIR="C:\My Games\dlss5nr""#);
        assert_eq!(s["VICTORY_DLSSG_DIR"], r"C:\My Games\dlss5nr");
        // The only value, with blanks in it to its end, is not cut.
        let s = extra("VICTORY_A=hello world");
        assert_eq!(s["VICTORY_A"], "hello world");
        // A blank before something that is not a setting name does not cut.
        let s = extra("VICTORY_A=1 2 VICTORY_ B=3");
        assert_eq!(s["VICTORY_A"], "1 2 VICTORY_ B=3");
        assert_eq!(s.len(), 1);
    }

    #[test]
    fn semicolons_new_lines_and_bad_fragments_read_as_before() {
        // `;` and a new line still split settings, quoted or not.
        let s = extra("VICTORY_A=1;VICTORY_B=2\nVICTORY_C=3;");
        assert_eq!((s["VICTORY_A"].as_str(), s["VICTORY_B"].as_str(), s["VICTORY_C"].as_str()), ("1", "2", "3"));
        // Lone or mismatched quotes are left as typed.
        let s = extra("VICTORY_A=\"x\nVICTORY_B=\"y'");
        assert_eq!((s["VICTORY_A"].as_str(), s["VICTORY_B"].as_str()), ("\"x", "\"y'"));
        // Names that are not ours, empty names and names with blanks are out.
        let s = extra("PATH=x; VICTORY_=2; VICTORY_A B=1; VICTORY_OK=1; VICTORY_BAD-NAME=2");
        assert_eq!(s.len(), 1);
        assert_eq!(s["VICTORY_OK"], "1");
        // Typed in any case, ours are read as before.
        assert_eq!(extra("victory_relay = 1")["VICTORY_RELAY"], "1");
    }
}
