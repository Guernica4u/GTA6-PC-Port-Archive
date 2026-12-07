//! `larp recommend`: turn a card's VRAM (and the PC's RAM and GPU vendor)
//! into the launch and `F10` settings the setup guide's VRAM table names.
//!
//! The command is offline: it reads none of the user's files, asks no driver,
//! and starts no title. Every number comes from the table in
//! `docs/setup-and-quickstart.md`, with the card budget being the one extra
//! figure (about three quarters of the card's VRAM, so Windows, overlays
//! and the driver keep their share). The result is a starting point, not a
//! promise about a particular patch, driver or scene.

use anyhow::{Result, bail};

/// The smallest and largest VRAM the command accepts, in MB.
pub const MAX_VRAM_MB: u64 = 1_048_576;

/// The graphics vendor, only as far as the upscaler choice goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Vendor {
    Nvidia,
    Amd,
    Intel,
    Unknown,
}

impl Vendor {
    /// The vendor's stable name, as the Markdown and JSON output spell it.
    pub const fn as_str(self) -> &'static str {
        match self {
            Vendor::Nvidia => "nvidia",
            Vendor::Amd => "amd",
            Vendor::Intel => "intel",
            Vendor::Unknown => "unknown",
        }
    }

    /// Case-insensitive `nvidia`, `amd`, `intel` or `unknown`; no value is
    /// unknown too, so a caller that did not ask for a vendor still works.
    pub fn parse(value: Option<&str>) -> Result<Self, String> {
        let Some(value) = value.map(str::trim).filter(|v| !v.is_empty()) else {
            return Ok(Vendor::Unknown);
        };
        match value.to_ascii_lowercase().as_str() {
            "nvidia" => Ok(Vendor::Nvidia),
            "amd" => Ok(Vendor::Amd),
            "intel" => Ok(Vendor::Intel),
            "unknown" => Ok(Vendor::Unknown),
            _ => Err(format!(
                "vendor must be nvidia, amd, intel, or unknown (got `{value}`)"
            )),
        }
    }

    /// The upscaler to choose in `F10`, in the form the menu offers.
    const fn upscaler(self) -> &'static str {
        match self {
            Vendor::Nvidia => "dlss",
            Vendor::Amd | Vendor::Intel => "fsr",
            Vendor::Unknown => "dlss if available, else fsr",
        }
    }

    /// Reflex is an NVIDIA driver feature; AMD and Intel cards leave it off.
    const fn reflex(self) -> &'static str {
        match self {
            Vendor::Nvidia | Vendor::Unknown => "on",
            Vendor::Amd | Vendor::Intel => "off (NVIDIA Reflex is NVIDIA-only)",
        }
    }
}

/// One complete recommendation, with every value the Markdown and JSON
/// outputs show.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Recommendation {
    pub vram_mb: u64,
    pub ram_gb: Option<u64>,
    pub vendor: Vendor,
    pub gpu: Option<String>,
    /// The row of the setup guide's table this VRAM falls in.
    pub tier: &'static str,
    pub launcher: &'static str,
    /// `None` means the launcher's default: leave the line unset.
    pub stream_budget_mb: Option<u64>,
    /// `None` means the launcher's native output size.
    pub resolution: Option<&'static str>,
    pub card_budget_mb: u64,
    pub upscaler: &'static str,
    pub upscaler_mode: &'static str,
    pub frame_generation: &'static str,
    pub texture_detail: &'static str,
    pub reflex: &'static str,
    pub warnings: Vec<String>,
    pub notes: Vec<String>,
}

impl Recommendation {
    /// The console name for `larp run --console`, from the launcher.
    pub fn console(&self) -> &'static str {
        if self.launcher == "series-x.cmd" {
            "series-x"
        } else {
            "series-s"
        }
    }

    /// The Markdown report: copy-paste launch blocks, the `F10` choices,
    /// then the warnings and caveats.
    pub fn to_markdown(&self) -> String {
        let mut out = String::from("# Larp settings recommendation\n\n");
        out.push_str(&format!("- **VRAM:** {} MB\n", self.vram_mb));
        match self.ram_gb {
            Some(ram) => out.push_str(&format!("- **System RAM:** {ram} GB\n")),
            None => out.push_str("- **System RAM:** not given\n"),
        }
        match &self.gpu {
            Some(gpu) => out.push_str(&format!("- **GPU:** {gpu} ({})\n", self.vendor.as_str())),
            None => out.push_str(&format!("- **GPU vendor:** {}\n", self.vendor.as_str())),
        }
        out.push_str(&format!("- **Table row:** {}\n", self.tier));

        out.push_str("\n## Launch\n\n```bat\ncd /d \"C:\\path\\to\\Larp\"\n");
        out.push_str(self.launcher);
        out.push_str("\n```\n\n");
        out.push_str(
            "Run the launcher from the `Larp\\` folder rather than starting `larp.exe` \
             directly: it sets `LARP_CACHE_DIR`, `LARP_DATA_DIR`, `LARP_DLSS_PATH` and \
             `LARP_FSR_PATH`.\n",
        );

        out.push_str("\n## `options.ini`\n\n```ini\n");
        match self.stream_budget_mb {
            Some(mb) => out.push_str(&format!("stream_budget = {mb}\n")),
            None => out.push_str("; stream_budget = default (leave it unset)\n"),
        }
        if let Some(resolution) = self.resolution {
            out.push_str(&format!("resolution = {resolution}\n"));
        }
        out.push_str("```\n");
        out.push_str(&format!(
            "\n`card_budget = {}` is set on the command line below. It is about 75% of the \
             card's VRAM, rounded down to a 256 MB step, which leaves room for Windows, \
             overlays and driver allocations.\n",
            self.card_budget_mb
        ));

        out.push_str("\n## Direct command line\n\n```powershell\n");
        out.push_str(
            "& \"C:\\path\\to\\Larp\\bin\\larp.exe\" run \
             \"C:\\path\\to\\game\\game_scarlett_master.exe\" --execute",
        );
        out.push_str(&format!(" --console {}", self.console()));
        if let Some(mb) = self.stream_budget_mb {
            out.push_str(&format!(" --stream-budget {mb}"));
        }
        out.push_str(&format!(" --card-budget {}\n", self.card_budget_mb));
        out.push_str("```\n");

        out.push_str("\n## `F10` menu\n\n| Row | Recommended |\n|---|---|\n");
        out.push_str(&format!(
            "| Upscaler | {} |\n",
            upscaler_label(self.upscaler)
        ));
        out.push_str(&format!(
            "| Upscaler mode | {} |\n",
            mode_label(self.upscaler_mode)
        ));
        out.push_str(&format!(
            "| Frame generation | {} |\n",
            frame_generation_label(self.frame_generation)
        ));
        out.push_str(&format!(
            "| Texture detail | {} |\n",
            texture_label(self.texture_detail)
        ));
        out.push_str(&format!(
            "| NVIDIA Reflex | {} |\n",
            reflex_label(self.reflex)
        ));

        if !self.warnings.is_empty() {
            out.push_str("\n## Warnings\n\n");
            for warning in &self.warnings {
                out.push_str(&format!("- {warning}\n"));
            }
        }
        out.push_str("\n## Notes\n\n");
        for note in &self.notes {
            out.push_str(&format!("- {note}\n"));
        }
        out.push_str(
            "\n> These recommendations are a starting point taken from the setup guide's \
             VRAM table, not a guarantee: patch level, driver version, CPU, output size, \
             pagefile and background apps still matter. Watch the `F9` panel and move the \
             stream budget or texture detail one step if the card's memory fills or frames \
             stutter.\n",
        );
        out
    }

    /// One stable JSON object with every field the Markdown report uses.
    pub fn to_json(&self) -> String {
        let fields = [
            ("vram_mb", self.vram_mb.to_string()),
            ("ram_gb", option_number(self.ram_gb)),
            ("vendor", json_string(self.vendor.as_str())),
            ("gpu", option_string(self.gpu.as_deref())),
            ("tier", json_string(self.tier)),
            ("launcher", json_string(self.launcher)),
            ("stream_budget_mb", option_number(self.stream_budget_mb)),
            ("resolution", option_string(self.resolution)),
            ("card_budget_mb", self.card_budget_mb.to_string()),
            ("upscaler", json_string(self.upscaler)),
            ("upscaler_mode", json_string(self.upscaler_mode)),
            ("frame_generation", json_string(self.frame_generation)),
            ("texture_detail", json_string(self.texture_detail)),
            ("reflex", json_string(self.reflex)),
            ("warnings", json_strings(&self.warnings)),
            ("notes", json_strings(&self.notes)),
        ];
        let body = fields
            .iter()
            .map(|(key, value)| format!("  {}: {value}", json_string(key)))
            .collect::<Vec<_>>()
            .join(",\n");
        format!("{{\n{body}\n}}\n")
    }
}

/// Build the recommendation for one card. `vendor` is case-insensitive and
/// missing means unknown; `gpu` is only shown, never parsed.
pub fn recommend(
    vram_mb: u64,
    ram_gb: Option<u64>,
    vendor: Option<&str>,
    gpu: Option<&str>,
) -> Result<Recommendation> {
    if vram_mb == 0 || vram_mb > MAX_VRAM_MB {
        bail!("--vram must be a positive integer in megabytes (1..={MAX_VRAM_MB}); got {vram_mb}");
    }
    let vendor = Vendor::parse(vendor).map_err(anyhow::Error::msg)?;
    let gpu = gpu
        .map(str::trim)
        .filter(|g| !g.is_empty())
        .map(str::to_owned);

    let (tier, launcher, mut stream_budget_mb, upscaler_mode, frame_generation, texture_detail) =
        if vram_mb >= 16 * 1024 {
            ("16-32 GB", "series-x.cmd", None, "quality", "2x-4x", "full")
        } else if vram_mb >= 12 * 1024 {
            (
                "12 GB",
                "series-s.cmd",
                None,
                "quality or balanced",
                "2x",
                "full",
            )
        } else if vram_mb >= 8 * 1024 {
            (
                "8-10 GB",
                "series-s.cmd",
                Some(2500),
                "quality or balanced",
                "2x",
                "1 level down",
            )
        } else if vram_mb >= 6 * 1024 {
            (
                "6 GB",
                "series-s.cmd",
                Some(1500),
                "performance",
                "off",
                "2 levels down",
            )
        } else {
            (
                "below 6 GB",
                "series-s.cmd",
                Some(1024),
                "performance",
                "off",
                "2 levels down",
            )
        };

    let mut resolution = match tier {
        "below 6 GB" if vram_mb >= 4096 => Some("1664x936"),
        "below 6 GB" => Some("1280x720"),
        _ => None,
    };

    let mut warnings = Vec::new();
    let mut notes = Vec::new();

    if let Some(ram) = ram_gb {
        if ram < 16 {
            warnings.push(format!(
                "{ram} GB system RAM is below the 16 GB minimum; expect streaming stalls, \
                 long loads and pagefile use. Close browsers and overlays and keep the \
                 Windows pagefile system-managed on an SSD."
            ));
            resolution = if launcher == "series-x.cmd" {
                Some("2560x1440")
            } else if resolution == Some("1280x720") {
                resolution
            } else {
                Some("1664x936")
            };
            stream_budget_mb = Some(stream_budget_mb.map_or(2000, |mb| mb.min(2000)));
            notes.push(
                "Low system RAM: the output size is reduced one supported step and the \
                 stream budget is capped at 2000 MB."
                    .to_owned(),
            );
        } else if ram == 16 {
            warnings.push(
                "16 GB system RAM is the minimum; keep a system-managed pagefile and close \
                 memory-heavy apps before launching."
                    .to_owned(),
            );
        }
    }

    if tier == "6 GB" {
        notes.push(
            "6 GB is tight: close browsers, Wallpaper Engine and hardware-accelerated \
             overlays before launching, and keep Texture detail at 2 levels down."
                .to_owned(),
        );
    }
    if tier == "below 6 GB" {
        warnings.push(format!(
            "{vram_mb} MB VRAM is below the setup guide's 6 GB tier; this fallback profile \
             is not a supported target and will show streaming pop-in."
        ));
    }
    if tier == "12 GB" {
        notes.push(
            "If you prefer 4K output, series-x.cmd also works on 12 GB with \
             stream_budget = 3000; the direct command below uses series-s.cmd and its \
             native 1080p output."
                .to_owned(),
        );
    }
    if tier == "8-10 GB" {
        notes.push(
            "Texture detail 1 level down is the table's default/-1 choice for this tier; \
             keep full if the F9 panel never shows the card's memory filling."
                .to_owned(),
        );
    }

    match vendor {
        Vendor::Unknown => notes.push(
            "Vendor not given: use DLSS where the card and driver have it, otherwise FSR."
                .to_owned(),
        ),
        Vendor::Amd | Vendor::Intel => notes.push(
            "NVIDIA Reflex is NVIDIA-only; on AMD/Intel use the driver's low-latency \
             (Anti-Lag / Low Latency) option instead."
                .to_owned(),
        ),
        Vendor::Nvidia => {}
    }

    let card_budget_mb = card_budget_mb(vram_mb);
    notes.push(format!(
        "Card budget {card_budget_mb} MB is about 75% of {vram_mb} MB, rounded down to a \
         256 MB step. It is a ceiling with headroom for Windows, overlays and the driver, \
         not an amount to fill."
    ));
    notes.push(
        "These figures follow the 16-32 / 12 / 8-10 / 6 GB table in \
         docs/setup-and-quickstart.md."
            .to_owned(),
    );

    Ok(Recommendation {
        vram_mb,
        ram_gb,
        vendor,
        gpu,
        tier,
        launcher,
        stream_budget_mb,
        resolution,
        card_budget_mb,
        upscaler: vendor.upscaler(),
        upscaler_mode,
        frame_generation,
        texture_detail,
        reflex: vendor.reflex(),
        warnings,
        notes,
    })
}

/// Print the report for a card, Markdown by default and one JSON object
/// with `--json`.
pub fn run(
    vram_mb: u64,
    ram_gb: Option<u64>,
    vendor: Option<&str>,
    gpu: Option<&str>,
    json: bool,
) -> Result<()> {
    let recommendation = recommend(vram_mb, ram_gb, vendor, gpu)?;
    if json {
        print!("{}", recommendation.to_json());
    } else {
        print!("{}", recommendation.to_markdown());
    }
    Ok(())
}

/// About three quarters of the card's VRAM, rounded down to a 256 MB step,
/// never above the card and never below 1 GB (for tiny inputs).
fn card_budget_mb(vram_mb: u64) -> u64 {
    let at_75_percent = vram_mb * 3 / 4;
    (at_75_percent / 256 * 256).max(1024).min(vram_mb)
}

fn upscaler_label(upscaler: &str) -> &str {
    match upscaler {
        "dlss" => "DLSS",
        "fsr" => "FSR",
        "dlss if available, else fsr" => "DLSS if available, else FSR",
        other => other,
    }
}

fn mode_label(mode: &str) -> &str {
    match mode {
        "quality" => "Quality",
        "quality or balanced" => "Quality or Balanced",
        "performance" => "Performance",
        other => other,
    }
}

fn frame_generation_label(frame_generation: &str) -> &str {
    match frame_generation {
        "2x-4x" => "2x-4x",
        "2x" => "2x",
        "off" => "Off",
        other => other,
    }
}

fn texture_label(texture: &str) -> &str {
    match texture {
        "full" => "Full",
        "1 level down" => "1 level down",
        "2 levels down" => "2 levels down",
        other => other,
    }
}

fn reflex_label(reflex: &str) -> &str {
    match reflex {
        "on" => "On",
        "off (NVIDIA Reflex is NVIDIA-only)" => "Off (NVIDIA Reflex is NVIDIA-only)",
        other => other,
    }
}

fn option_number(value: Option<u64>) -> String {
    value.map_or_else(|| "null".to_owned(), |v| v.to_string())
}

fn option_string(value: Option<&str>) -> String {
    value.map_or_else(|| "null".to_owned(), json_string)
}

fn json_string(value: &str) -> String {
    let mut out = String::from("\"");
    for ch in value.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{08}' => out.push_str("\\b"),
            '\u{0C}' => out.push_str("\\f"),
            ch if (ch as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", ch as u32)),
            ch => out.push(ch),
        }
    }
    out.push('"');
    out
}

fn json_strings(values: &[String]) -> String {
    if values.is_empty() {
        return "[]".to_owned();
    }
    let body = values
        .iter()
        .map(|value| format!("    {}", json_string(value)))
        .collect::<Vec<_>>()
        .join(",\n");
    format!("[\n{body}\n  ]")
}

#[cfg(test)]
mod tests {
    use super::{Recommendation, Vendor, recommend};
    use larp_game::settings::SETTINGS;

    fn rec(vram_mb: u64, ram_gb: Option<u64>, vendor: Option<&str>) -> Recommendation {
        recommend(vram_mb, ram_gb, vendor, None).unwrap()
    }

    fn is_choice(key: &str, text: &str) -> bool {
        SETTINGS
            .iter()
            .find(|setting| setting.key == key)
            .is_some_and(|setting| setting.choices.iter().any(|choice| choice.text == text))
    }

    #[test]
    fn tiers_follow_the_docs_table() {
        let cases = [
            (
                6144,
                "6 GB",
                "series-s.cmd",
                Some(1500),
                "performance",
                "off",
                "2 levels down",
            ),
            (
                8192,
                "8-10 GB",
                "series-s.cmd",
                Some(2500),
                "quality or balanced",
                "2x",
                "1 level down",
            ),
            (
                10240,
                "8-10 GB",
                "series-s.cmd",
                Some(2500),
                "quality or balanced",
                "2x",
                "1 level down",
            ),
            (
                12288,
                "12 GB",
                "series-s.cmd",
                None,
                "quality or balanced",
                "2x",
                "full",
            ),
            (
                16384,
                "16-32 GB",
                "series-x.cmd",
                None,
                "quality",
                "2x-4x",
                "full",
            ),
            (
                24576,
                "16-32 GB",
                "series-x.cmd",
                None,
                "quality",
                "2x-4x",
                "full",
            ),
        ];
        for (vram, tier, launcher, stream, mode, fg, texture) in cases {
            let r = rec(vram, None, None);
            assert_eq!(r.tier, tier, "{vram} MB");
            assert_eq!(r.launcher, launcher, "{vram} MB");
            assert_eq!(r.stream_budget_mb, stream, "{vram} MB");
            assert_eq!(r.upscaler_mode, mode, "{vram} MB");
            assert_eq!(r.frame_generation, fg, "{vram} MB");
            assert_eq!(r.texture_detail, texture, "{vram} MB");
            assert_eq!(r.card_budget_mb, vram * 3 / 4 / 256 * 256, "{vram} MB");
            assert_eq!(r.resolution, None, "{vram} MB");
        }
    }

    #[test]
    fn below_six_gigabytes_gets_a_720p_or_936p_fallback() {
        let four = rec(4096, None, None);
        assert_eq!(four.tier, "below 6 GB");
        assert_eq!(four.resolution, Some("1664x936"));
        assert_eq!(four.stream_budget_mb, Some(1024));

        let two = rec(2048, None, None);
        assert_eq!(two.resolution, Some("1280x720"));
        assert!(
            two.warnings
                .iter()
                .any(|w| w.contains("below the setup guide"))
        );
    }

    #[test]
    fn vendors_choose_the_upscaler_case_insensitively() {
        let cases = [
            ("NVIDIA", Vendor::Nvidia, "dlss", "on"),
            (
                "amd",
                Vendor::Amd,
                "fsr",
                "off (NVIDIA Reflex is NVIDIA-only)",
            ),
            (
                "Intel",
                Vendor::Intel,
                "fsr",
                "off (NVIDIA Reflex is NVIDIA-only)",
            ),
            (
                "unknown",
                Vendor::Unknown,
                "dlss if available, else fsr",
                "on",
            ),
        ];
        for (name, vendor, upscaler, reflex) in cases {
            let r = rec(16384, None, Some(name));
            assert_eq!(r.vendor, vendor, "{name}");
            assert_eq!(r.upscaler, upscaler, "{name}");
            assert_eq!(r.reflex, reflex, "{name}");
        }
        assert_eq!(rec(16384, None, None).vendor, Vendor::Unknown);
        assert!(recommend(16384, None, Some("matrox"), None).is_err());
    }

    #[test]
    fn low_ram_reduces_the_output_and_stream_budget() {
        let r = rec(16384, Some(8), Some("nvidia"));
        assert_eq!(r.resolution, Some("2560x1440"));
        assert_eq!(r.stream_budget_mb, Some(2000));
        assert!(
            r.warnings
                .iter()
                .any(|w| w.contains("below the 16 GB minimum"))
        );

        let six = rec(6144, Some(8), Some("nvidia"));
        assert_eq!(six.resolution, Some("1664x936"));
        assert_eq!(six.stream_budget_mb, Some(1500));

        let cautious = rec(16384, Some(16), Some("nvidia"));
        assert_eq!(cautious.resolution, None);
        assert_eq!(cautious.stream_budget_mb, None);
        assert!(cautious.warnings.iter().any(|w| w.contains("minimum")));
    }

    #[test]
    fn json_has_a_stable_shape_and_escapes_the_gpu_name() {
        let r = recommend(
            8192,
            Some(32),
            Some("nvidia"),
            Some("RTX \"3070\" \\ test\nline"),
        )
        .unwrap();
        let json = r.to_json();
        assert!(json.starts_with("{\n  \"vram_mb\": 8192,\n  \"ram_gb\": 32,\n"));
        assert!(json.contains("\"vendor\": \"nvidia\""));
        assert!(json.contains("\"gpu\": \"RTX \\\"3070\\\" \\\\ test\\nline\""));
        assert!(json.contains("\"stream_budget_mb\": 2500"));
        assert!(json.contains("\"card_budget_mb\": 6144"));
        assert!(json.contains("\"warnings\": []"));
        assert!(json.ends_with("}\n"));
    }

    #[test]
    fn json_keeps_absent_values_as_null() {
        let json = rec(12288, None, None).to_json();
        assert!(json.contains("\"ram_gb\": null"));
        assert!(json.contains("\"gpu\": null"));
        assert!(json.contains("\"resolution\": null"));
    }

    #[test]
    fn zero_vram_is_an_error() {
        let error = recommend(0, None, None, None).unwrap_err().to_string();
        assert!(error.contains("positive integer in megabytes"), "{error}");
    }

    #[test]
    fn recommended_f10_values_are_real_larp_options() {
        for vram in [6144, 8192, 12288, 16384] {
            let r = rec(vram, None, Some("nvidia"));
            assert!(is_choice("upscaler", r.upscaler), "upscaler {}", r.upscaler);
            assert!(
                is_choice("texture_detail", r.texture_detail),
                "texture {}",
                r.texture_detail
            );
            assert!(is_choice("reflex", r.reflex), "reflex {}", r.reflex);
            // A range ("quality or balanced", "2x-4x") names two menu
            // choices rather than one value of the file.
            if !r.upscaler_mode.contains(" or ") {
                assert!(
                    is_choice("upscaler_mode", r.upscaler_mode),
                    "mode {}",
                    r.upscaler_mode
                );
            }
            if !r.frame_generation.contains('-') {
                assert!(
                    is_choice("frame_generation", r.frame_generation),
                    "fg {}",
                    r.frame_generation
                );
            }
        }
        assert!(is_choice(
            "resolution",
            rec(2048, None, None).resolution.unwrap()
        ));
        assert!(is_choice(
            "resolution",
            rec(4096, None, None).resolution.unwrap()
        ));
    }
}
