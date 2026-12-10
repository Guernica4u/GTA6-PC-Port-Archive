//! Named performance presets: Quality, Balanced, Performance and Latency.
//!
//! A preset is a base layer over the switches it composes — the PC upscaler,
//! frame generation, hardware ray tracing, the no-RT lighting stand-in and
//! frame pacing — never a mode. `[preset] name = "balanced"` in
//! `victory.toml` gives a run those values ([`apply_environment`]),
//! `[preset.overrides]` and the explicit `VICTORY_*` variables the run
//! already has beat them ([`PresetFile::resolve`], [`Settings::apply_to`]),
//! and the F1 menu's preset row only writes them once: each one stays the
//! ordinary switch its own row (or a later launch) can change.
//!
//! The table itself ([`Preset::settings`]) is the single place that says what
//! each preset means; the menu and the config file both read it, so they
//! cannot drift apart.

use std::collections::BTreeMap;

use serde::Deserialize;

use super::Config;

/// One upscaler profile, by the names the launcher's `-Fsr4K` / `-Dlss` and
/// the F1 menu's next-start `fsr_profile` take.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Upscaler {
    /// The title's own upscaler (the launcher's `-Fsr4K 0`).
    Off,
    /// Native resolution with anti-aliasing (DLAA / FSR Native AA).
    Native,
    Quality,
    Balanced,
    Performance,
    UltraPerformance,
}

impl Upscaler {
    /// Every upscaler profile, in the order the launcher lists them.
    pub const ALL: [Upscaler; 6] = [
        Upscaler::Off,
        Upscaler::Native,
        Upscaler::Quality,
        Upscaler::Balanced,
        Upscaler::Performance,
        Upscaler::UltraPerformance,
    ];

    /// The name the next-start `fsr_profile` (and the launcher's `-Fsr4K`)
    /// takes.
    pub fn name(self) -> &'static str {
        match self {
            Upscaler::Off => "off",
            Upscaler::Native => "native",
            Upscaler::Quality => "quality",
            Upscaler::Balanced => "balanced",
            Upscaler::Performance => "performance",
            Upscaler::UltraPerformance => "ultra-performance",
        }
    }

    /// What the menu calls it.
    pub fn label(self) -> &'static str {
        match self {
            Upscaler::Off => "Off (console)",
            Upscaler::Native => "Native AA",
            Upscaler::Quality => "Quality",
            Upscaler::Balanced => "Balanced",
            Upscaler::Performance => "Performance",
            Upscaler::UltraPerformance => "Ultra Performance",
        }
    }

    /// The `VICTORY_FSR_4K` value: `Off` is `"0"` there.
    pub fn variable(self) -> &'static str {
        if self == Upscaler::Off {
            "0"
        } else {
            self.name()
        }
    }

    /// Reads a name (`native_aa`, `ultraperformance` and `0` are taken as the
    /// launcher takes them).
    pub fn from_name(name: &str) -> Option<Self> {
        match name.trim().to_ascii_lowercase().as_str() {
            "off" | "0" => Some(Upscaler::Off),
            "native" | "nativeaa" | "native_aa" => Some(Upscaler::Native),
            "quality" => Some(Upscaler::Quality),
            "balanced" => Some(Upscaler::Balanced),
            "performance" => Some(Upscaler::Performance),
            "ultra-performance" | "ultra_performance" | "ultraperformance" => {
                Some(Upscaler::UltraPerformance)
            }
            _ => None,
        }
    }
}

/// The named performance presets, by the names `[preset] name` and the F1
/// menu use.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Preset {
    Quality,
    Balanced,
    Performance,
    Latency,
}

impl Preset {
    /// Every preset, in the order the menu shows them.
    pub const ALL: [Preset; 4] = [
        Preset::Quality,
        Preset::Balanced,
        Preset::Performance,
        Preset::Latency,
    ];

    /// The name `[preset] name` and the log lines take.
    pub fn name(self) -> &'static str {
        match self {
            Preset::Quality => "quality",
            Preset::Balanced => "balanced",
            Preset::Performance => "performance",
            Preset::Latency => "latency",
        }
    }

    /// What the menu calls it.
    pub fn label(self) -> &'static str {
        match self {
            Preset::Quality => "Quality",
            Preset::Balanced => "Balanced",
            Preset::Performance => "Performance",
            Preset::Latency => "Latency",
        }
    }

    /// Reads a preset name, case-insensitively (`victory.toml` deserializes
    /// through [`Deserialize`] instead, so an unknown name is an error there).
    pub fn from_name(name: &str) -> Option<Self> {
        match name.trim().to_ascii_lowercase().as_str() {
            "quality" => Some(Preset::Quality),
            "balanced" => Some(Preset::Balanced),
            "performance" => Some(Preset::Performance),
            "latency" => Some(Preset::Latency),
            _ => None,
        }
    }

    /// What this preset sets before any explicit value. This is the one
    /// table the menu, the config file and the tests read:
    ///
    /// | | Quality | Balanced | Performance | Latency |
    /// |---|---|---|---|---|
    /// | upscaler (next start) | quality | quality | performance | performance |
    /// | frame generation | off | on | on | off |
    /// | frame generation on async compute | off | on | on | off |
    /// | hardware ray tracing | on | off | off | off |
    /// | stand-in level (indirect light & reflections) | 1.0 | 1.0 | 0.5 | 1.0 |
    /// | frame cap | uncapped | 60 fps | uncapped | uncapped |
    pub const fn settings(self) -> Settings {
        match self {
            Preset::Quality => Settings {
                upscaler: Upscaler::Quality,
                frame_gen: false,
                frame_gen_async: false,
                ray_tracing: true,
                standin: 1.0,
                frame_cap_ms: 0.0,
            },
            Preset::Balanced => Settings {
                upscaler: Upscaler::Quality,
                frame_gen: true,
                frame_gen_async: true,
                ray_tracing: false,
                standin: 1.0,
                frame_cap_ms: 16.667,
            },
            Preset::Performance => Settings {
                upscaler: Upscaler::Performance,
                frame_gen: true,
                frame_gen_async: true,
                ray_tracing: false,
                standin: 0.5,
                frame_cap_ms: 0.0,
            },
            Preset::Latency => Settings {
                upscaler: Upscaler::Performance,
                frame_gen: false,
                frame_gen_async: false,
                ray_tracing: false,
                standin: 1.0,
                frame_cap_ms: 0.0,
            },
        }
    }

    /// One line naming what the preset sets, for the menu's hover text and
    /// the log.
    pub fn summary(self) -> String {
        let settings = self.settings();
        let cap = if settings.frame_cap_ms <= 0.05 {
            "uncapped frame rate".to_owned()
        } else {
            format!("{:.0} fps frame cap", 1000.0 / settings.frame_cap_ms)
        };
        format!(
            "Upscaler {} for the next start · frame generation {} · hardware ray tracing {} · stand-in {:.2}× · {cap}",
            settings.upscaler.label(),
            if settings.frame_gen { "on" } else { "off" },
            if settings.ray_tracing { "on" } else { "off" },
            settings.standin,
        )
    }
}

/// One composition of the switches a preset sets: the presets' table values
/// with the explicit values that beat them already resolved in.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Settings {
    /// The PC upscaler for the next start (`VICTORY_FSR_4K`, `fsr_profile`).
    pub upscaler: Upscaler,
    /// Frame generation (`VICTORY_FSR_FRAMEGEN`).
    pub frame_gen: bool,
    /// Frame generation's interpolation on FFX's async compute queue
    /// (`VICTORY_FSR_FRAMEGEN_ASYNC`).
    pub frame_gen_async: bool,
    /// Hardware DXR 1.1 ray tracing (`VICTORY_HW_RT`).
    pub ray_tracing: bool,
    /// The no-RT lighting stand-in's level, for the indirect light
    /// (`VICTORY_AMBIENT`) and the reflections (`VICTORY_REFLECT_STANDIN`).
    pub standin: f32,
    /// The frame cap in milliseconds (`VICTORY_FRAME_INTERVAL_MS`); `0` is
    /// uncapped.
    pub frame_cap_ms: f32,
}

impl Settings {
    /// The `VICTORY_*` variables this composition stands for, in a stable
    /// order.
    pub fn variables(&self) -> Vec<(&'static str, String)> {
        let bit = |on: bool| if on { "1" } else { "0" }.to_owned();
        vec![
            ("VICTORY_FSR_4K", self.upscaler.variable().to_owned()),
            ("VICTORY_FSR_FRAMEGEN", bit(self.frame_gen)),
            ("VICTORY_FSR_FRAMEGEN_ASYNC", bit(self.frame_gen_async)),
            ("VICTORY_HW_RT", bit(self.ray_tracing)),
            ("VICTORY_AMBIENT", format!("{:.2}", self.standin)),
            ("VICTORY_REFLECT_STANDIN", format!("{:.2}", self.standin)),
            (
                "VICTORY_FRAME_INTERVAL_MS",
                format!("{:.3}", self.frame_cap_ms),
            ),
        ]
    }

    /// Adds the values of [`Settings::variables`] to `vars` where it does not
    /// already have them. A value the run was started with wins over the
    /// preset: an explicit value beats the preset.
    pub fn apply_to(&self, vars: &mut BTreeMap<String, String>) {
        for (name, value) in self.variables() {
            vars.entry(name.to_owned()).or_insert(value);
        }
    }
}

/// The config file's `[preset]` table: the preset a run starts from and the
/// individual values that beat it.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PresetFile {
    /// The preset a run starts from. An unknown name is a parse error.
    pub name: Preset,
    /// Individual values that beat the preset.
    #[serde(default)]
    pub overrides: Overrides,
}

/// `[preset.overrides]`: each value here beats the preset's.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Overrides {
    pub upscaler: Option<Upscaler>,
    pub frame_gen: Option<bool>,
    pub frame_gen_async: Option<bool>,
    pub ray_tracing: Option<bool>,
    pub standin: Option<f32>,
    pub frame_cap_ms: Option<f32>,
}

impl PresetFile {
    /// The values a run gets: the preset's table, the overrides on top of it,
    /// and last the explicit `VICTORY_*` values `env` gives. A value set in
    /// the environment wins over both: an explicit value beats the preset.
    pub fn resolve(&self, env: impl Fn(&str) -> Option<String>) -> Settings {
        let mut settings = self.name.settings();
        if let Some(v) = self.overrides.upscaler {
            settings.upscaler = v;
        }
        if let Some(v) = self.overrides.frame_gen {
            settings.frame_gen = v;
        }
        if let Some(v) = self.overrides.frame_gen_async {
            settings.frame_gen_async = v;
        }
        if let Some(v) = self.overrides.ray_tracing {
            settings.ray_tracing = v;
        }
        if let Some(v) = self
            .overrides
            .standin
            .filter(|v| v.is_finite() && *v >= 0.0)
        {
            settings.standin = v;
        }
        if let Some(v) = self
            .overrides
            .frame_cap_ms
            .filter(|v| v.is_finite() && *v >= 0.0)
        {
            settings.frame_cap_ms = v;
        }
        let get = |key: &str| {
            env(key)
                .map(|v| v.trim().to_owned())
                .filter(|v| !v.is_empty())
        };
        if let Some(v) = get("VICTORY_FSR_4K").and_then(|v| Upscaler::from_name(&v)) {
            settings.upscaler = v;
        }
        if let Some(v) = get("VICTORY_FSR_FRAMEGEN").and_then(|v| flag(&v)) {
            settings.frame_gen = v;
        }
        if let Some(v) = get("VICTORY_FSR_FRAMEGEN_ASYNC").and_then(|v| flag(&v)) {
            settings.frame_gen_async = v;
        }
        if let Some(v) = get("VICTORY_HW_RT") {
            settings.ray_tracing =
                matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "standby");
        }
        if let Some(v) = get("VICTORY_AMBIENT").and_then(|v| amount(&v)) {
            settings.standin = v;
        }
        if let Some(v) = get("VICTORY_FRAME_INTERVAL_MS").and_then(|v| amount(&v)) {
            settings.frame_cap_ms = v;
        }
        settings
    }
}

/// `1`/`on`/`true` and `0`/`off`/`false`, as the run's switches take them.
fn flag(value: &str) -> Option<bool> {
    match value.trim().to_ascii_lowercase().as_str() {
        "1" | "on" | "true" | "yes" => Some(true),
        "0" | "off" | "false" | "no" => Some(false),
        _ => None,
    }
}

/// A non-negative number, as the run's switches take their milliseconds and
/// stand-in levels.
fn amount(value: &str) -> Option<f32> {
    value
        .trim()
        .parse::<f32>()
        .ok()
        .filter(|v| v.is_finite() && *v >= 0.0)
}

/// Applies the config file's `[preset]` layer to this process's `VICTORY_*`
/// variables, and says in the log what it applied.
///
/// Call it once, before the title or any worker thread starts (the `run`
/// command does): a variable the run already has — the launcher's own switch,
/// an environment variable, a CLI choice — is left as it is, so an explicit
/// value beats the preset. A preset value only fills a variable nobody set.
pub fn apply_environment(cfg: &Config) {
    let Some(file) = &cfg.preset else {
        return;
    };
    let settings = file.resolve(|name| std::env::var(name).ok());
    let mut applied = Vec::new();
    for (name, value) in settings.variables() {
        if std::env::var_os(name).is_some() {
            continue;
        }
        // SAFETY: called before the title runs and before any worker thread
        // starts; nothing else reads the environment at this point.
        unsafe { std::env::set_var(name, &value) };
        applied.push(format!("{name}={value}"));
    }
    if applied.is_empty() {
        tracing::info!(
            preset = file.name.name(),
            "config: performance preset set; every switch of it is already set explicitly, so the explicit values stand"
        );
    } else {
        tracing::info!(
            preset = file.name.name(),
            values = %applied.join(", "),
            "config: performance preset applied (an explicit VICTORY_* value beats the preset)"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(name: Preset, overrides: Overrides) -> PresetFile {
        PresetFile { name, overrides }
    }

    fn no_env(_: &str) -> Option<String> {
        None
    }

    #[test]
    fn each_preset_sets_its_table() {
        let quality = Preset::Quality.settings();
        assert_eq!(quality.upscaler, Upscaler::Quality);
        assert!(!quality.frame_gen);
        assert!(!quality.frame_gen_async);
        assert!(quality.ray_tracing);
        assert_eq!(quality.standin, 1.0);
        assert_eq!(quality.frame_cap_ms, 0.0);

        let balanced = Preset::Balanced.settings();
        assert_eq!(balanced.upscaler, Upscaler::Quality);
        assert!(balanced.frame_gen);
        assert!(balanced.frame_gen_async);
        assert!(!balanced.ray_tracing);
        assert_eq!(balanced.standin, 1.0);
        assert_eq!(balanced.frame_cap_ms, 16.667);

        let performance = Preset::Performance.settings();
        assert_eq!(performance.upscaler, Upscaler::Performance);
        assert!(performance.frame_gen);
        assert!(performance.frame_gen_async);
        assert!(!performance.ray_tracing);
        assert_eq!(performance.standin, 0.5);
        assert_eq!(performance.frame_cap_ms, 0.0);

        let latency = Preset::Latency.settings();
        assert_eq!(latency.upscaler, Upscaler::Performance);
        assert!(!latency.frame_gen);
        assert!(!latency.frame_gen_async);
        assert!(!latency.ray_tracing);
        assert_eq!(latency.standin, 1.0);
        assert_eq!(latency.frame_cap_ms, 0.0);
    }

    #[test]
    fn preset_names_round_trip() {
        for preset in Preset::ALL {
            assert_eq!(Preset::from_name(preset.name()), Some(preset));
            assert_eq!(
                Preset::from_name(&preset.name().to_uppercase()),
                Some(preset)
            );
        }
        assert_eq!(Preset::from_name("turbo"), None);
        for upscaler in Upscaler::ALL {
            assert_eq!(Upscaler::from_name(upscaler.name()), Some(upscaler));
        }
        assert_eq!(Upscaler::from_name("0"), Some(Upscaler::Off));
        assert_eq!(
            Upscaler::from_name("ultra_performance"),
            Some(Upscaler::UltraPerformance)
        );
    }

    #[test]
    fn overrides_beat_the_preset() {
        let overrides = Overrides {
            upscaler: Some(Upscaler::Balanced),
            frame_gen: Some(false),
            frame_gen_async: Some(false),
            ray_tracing: Some(true),
            standin: Some(0.75),
            frame_cap_ms: Some(8.333),
        };
        let settings = file(Preset::Performance, overrides).resolve(no_env);
        assert_eq!(settings.upscaler, Upscaler::Balanced);
        assert!(!settings.frame_gen);
        assert!(!settings.frame_gen_async);
        assert!(settings.ray_tracing);
        assert_eq!(settings.standin, 0.75);
        assert_eq!(settings.frame_cap_ms, 8.333);
    }

    #[test]
    fn an_explicit_variable_beats_the_preset_and_its_overrides() {
        let overrides = Overrides {
            frame_gen: Some(true),
            ..Overrides::default()
        };
        let env = |key: &str| match key {
            "VICTORY_FSR_4K" => Some("ultra-performance".to_owned()),
            "VICTORY_FSR_FRAMEGEN" => Some("0".to_owned()),
            "VICTORY_HW_RT" => Some("standby".to_owned()),
            "VICTORY_AMBIENT" => Some("0.25".to_owned()),
            "VICTORY_FRAME_INTERVAL_MS" => Some("8.333".to_owned()),
            _ => None,
        };
        let settings = file(Preset::Quality, overrides).resolve(env);
        assert_eq!(settings.upscaler, Upscaler::UltraPerformance);
        assert!(!settings.frame_gen);
        assert!(
            settings.ray_tracing,
            "standby arms DXR 1.1: an explicit value beats the preset"
        );
        assert_eq!(settings.standin, 0.25);
        assert_eq!(settings.frame_cap_ms, 8.333);
    }

    #[test]
    fn a_variable_beats_the_preset_even_when_junk_is_ignored() {
        let env = |key: &str| match key {
            "VICTORY_AMBIENT" => Some("bright".to_owned()),
            "VICTORY_FRAME_INTERVAL_MS" => Some("-5".to_owned()),
            "VICTORY_FSR_FRAMEGEN" => Some("maybe".to_owned()),
            _ => None,
        };
        let settings = file(Preset::Balanced, Overrides::default()).resolve(env);
        assert_eq!(settings.standin, Preset::Balanced.settings().standin);
        assert_eq!(
            settings.frame_cap_ms,
            Preset::Balanced.settings().frame_cap_ms
        );
        assert!(settings.frame_gen);
    }

    #[test]
    fn preset_values_do_not_replace_variables_the_run_already_has() {
        let mut vars = BTreeMap::new();
        vars.insert("VICTORY_HW_RT".to_owned(), "0".to_owned());
        vars.insert("VICTORY_FSR_4K".to_owned(), "native".to_owned());
        Preset::Quality.settings().apply_to(&mut vars);
        assert_eq!(vars["VICTORY_HW_RT"], "0");
        assert_eq!(vars["VICTORY_FSR_4K"], "native");
        assert_eq!(vars["VICTORY_FSR_FRAMEGEN"], "0");
        assert_eq!(vars["VICTORY_AMBIENT"], "1.00");
        assert_eq!(vars["VICTORY_REFLECT_STANDIN"], "1.00");
        assert_eq!(vars["VICTORY_FRAME_INTERVAL_MS"], "0.000");
    }

    #[test]
    fn a_preset_section_parses_and_an_unknown_name_is_refused() {
        let parsed: PresetFile = toml::from_str(
            "name = \"performance\"\n[overrides]\nupscaler = \"balanced\"\nframe_gen = false\n",
        )
        .unwrap();
        assert_eq!(parsed.name, Preset::Performance);
        assert_eq!(parsed.overrides.upscaler, Some(Upscaler::Balanced));
        assert_eq!(parsed.overrides.frame_gen, Some(false));
        assert!(toml::from_str::<PresetFile>("name = \"turbo\"").is_err());
        assert!(
            toml::from_str::<PresetFile>("overrides = {}").is_err(),
            "the name is required"
        );
        assert!(toml::from_str::<PresetFile>("name = \"quality\"\nextra = 1").is_err());
    }

    #[test]
    fn the_summary_names_what_the_preset_sets() {
        let summary = Preset::Balanced.summary();
        for part in [
            "Quality",
            "frame generation on",
            "ray tracing off",
            "1.00×",
            "60 fps",
        ] {
            assert!(summary.contains(part), "{summary:?} names {part:?}");
        }
        assert!(Preset::Performance.summary().contains("0.50×"));
        assert!(Preset::Quality.summary().contains("uncapped"));
    }
}
