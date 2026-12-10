//! Named performance presets: Quality, Balanced, Performance and Latency.
//!
//! A preset is a base layer over the switches it composes — the PC upscaler,
//! frame generation, hardware ray tracing, the no-RT lighting stand-in and
//! frame pacing — never a mode. `[preset] name = "balanced"` in
//! `victory.toml` gives a run those values ([`apply_environment`]), and
//! `[preset.overrides]` plus the values the player chose explicitly beat them
//! ([`PresetFile::resolve`], [`Explicit`]). The launcher's own defaults do not
//! count as explicit: the launcher names only the switches it passed for the
//! player ([`EXPLICIT_MARKER`]), so a default launcher launch gets the
//! preset's values. The F1 menu's preset row resolves a preset through the
//! same layering ([`Launch::settings_for`]), so it honours `[preset.overrides]`
//! and the player's explicit launcher choices too.
//!
//! The table itself ([`Preset::settings`]) is the single place that says what
//! each preset means; the menu, the launcher's child and the config file all
//! read it, so they cannot drift apart.

use std::collections::{BTreeMap, BTreeSet};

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
}

/// The variable the launcher puts in its child's environment to name the
/// switches it passed because the player chose them.
///
/// The launcher composes every switch of a run, so the child cannot tell the
/// launcher's own defaults from a choice by looking at the environment. This
/// marker lists the chosen ones (comma-separated [`CONTROLLED`] names); an
/// absent or empty marker means everything the launcher passed is its default
/// and a preset may set it. Without the marker the run was not started by the
/// launcher (a direct `victory run`, a script), and every switch it starts
/// with is explicit, as before.
pub const EXPLICIT_MARKER: &str = "VICTORY_PRESET_EXPLICIT";

/// The switches a preset composes, in [`Settings::variables`] order.
pub const CONTROLLED: [&str; 7] = [
    "VICTORY_FSR_4K",
    "VICTORY_FSR_FRAMEGEN",
    "VICTORY_FSR_FRAMEGEN_ASYNC",
    "VICTORY_HW_RT",
    "VICTORY_AMBIENT",
    "VICTORY_REFLECT_STANDIN",
    "VICTORY_FRAME_INTERVAL_MS",
];

/// The values the run was started with because the player chose them: the
/// last layer of a resolution, after the preset's table and
/// `[preset.overrides]`. A preset is a base layer, so an explicit value beats
/// both.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Explicit {
    values: BTreeMap<String, String>,
}

impl Explicit {
    /// Reads the explicit values from a run's environment (`get`).
    ///
    /// `marker` is [`EXPLICIT_MARKER`]'s value. The launcher names the
    /// switches it set for the player there, and only those count; every other
    /// value it passed is its own default, which the preset may set. Without
    /// the marker every composed value the run already has counts as explicit
    /// (the behaviour of a direct `victory run` or a script launch).
    pub fn from_env(marker: Option<&str>, get: impl Fn(&str) -> Option<String>) -> Self {
        let named = marker.map(|marker| {
            marker
                .split(',')
                .map(str::trim)
                .filter(|name| CONTROLLED.contains(name))
                .collect::<BTreeSet<_>>()
        });
        let mut values = BTreeMap::new();
        for name in CONTROLLED {
            if let Some(named) = &named
                && !named.contains(name)
            {
                continue;
            }
            if let Some(value) = get(name).map(|v| v.trim().to_owned()).filter(|v| !v.is_empty()) {
                values.insert(name.to_owned(), value);
            }
        }
        Self { values }
    }

    /// The value the player chose for `name`, if any.
    pub fn get(&self, name: &str) -> Option<&str> {
        self.values.get(name).map(String::as_str)
    }

    /// Whether the player chose `name`. A value that does not parse still
    /// counts as a choice: the preset then leaves the switch alone, as before
    /// with an explicit variable.
    pub fn contains(&self, name: &str) -> bool {
        self.values.contains_key(name)
    }

    /// The names chosen, for the log line.
    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.values.keys().map(String::as_str)
    }

    /// The stand-in level chosen: the indirect light's, else the reflections'
    /// (both name the same tier, as in [`Settings`]).
    fn standin(&self) -> Option<f32> {
        self.get("VICTORY_AMBIENT")
            .or_else(|| self.get("VICTORY_REFLECT_STANDIN"))
            .and_then(amount)
    }

    /// Puts the chosen values over `settings`.
    fn apply_to(&self, settings: &mut Settings) {
        if let Some(v) = self.get("VICTORY_FSR_4K").and_then(Upscaler::from_name) {
            settings.upscaler = v;
        }
        if let Some(v) = self.get("VICTORY_FSR_FRAMEGEN").and_then(flag) {
            settings.frame_gen = v;
        }
        if let Some(v) = self.get("VICTORY_FSR_FRAMEGEN_ASYNC").and_then(flag) {
            settings.frame_gen_async = v;
        }
        if let Some(v) = self.get("VICTORY_HW_RT") {
            settings.ray_tracing =
                matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "standby");
        }
        if let Some(v) = self.standin() {
            settings.standin = v;
        }
        if let Some(v) = self.get("VICTORY_FRAME_INTERVAL_MS").and_then(amount) {
            settings.frame_cap_ms = v;
        }
    }
}

/// The one resolution the launch and the F1 menu share: `preset`'s table,
/// then `overrides`, then the values the player chose explicitly.
fn resolve(preset: Preset, overrides: &Overrides, explicit: &Explicit) -> Settings {
    let mut settings = preset.settings();
    overrides.apply_to(&mut settings);
    explicit.apply_to(&mut settings);
    settings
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

impl Overrides {
    /// Puts this layer over `settings`: a value here beats the preset's.
    fn apply_to(&self, settings: &mut Settings) {
        if let Some(v) = self.upscaler {
            settings.upscaler = v;
        }
        if let Some(v) = self.frame_gen {
            settings.frame_gen = v;
        }
        if let Some(v) = self.frame_gen_async {
            settings.frame_gen_async = v;
        }
        if let Some(v) = self.ray_tracing {
            settings.ray_tracing = v;
        }
        if let Some(v) = self.standin.filter(|v| v.is_finite() && *v >= 0.0) {
            settings.standin = v;
        }
        if let Some(v) = self.frame_cap_ms.filter(|v| v.is_finite() && *v >= 0.0) {
            settings.frame_cap_ms = v;
        }
    }
}

impl PresetFile {
    /// The values a run gets: the preset's table, the overrides on top of it,
    /// and last the values the player chose explicitly (`explicit`). A preset
    /// is a base layer — an explicit value beats both.
    pub fn resolve(&self, explicit: &Explicit) -> Settings {
        resolve(self.name, &self.overrides, explicit)
    }
}

/// An empty [`Overrides`], for a resolution that has no config file's
/// `[preset]` to take overrides from (the F1 menu without one).
static NO_OVERRIDES: Overrides = Overrides {
    upscaler: None,
    frame_gen: None,
    frame_gen_async: None,
    ray_tracing: None,
    standin: None,
    frame_cap_ms: None,
};

/// What the `run` command found when it started, for the F1 menu: the config
/// file's `[preset]` (if it had one) and the values the player chose in the
/// launcher. The menu resolves a preset from these, so it applies what the
/// launch did.
#[derive(Debug, Clone)]
pub struct Launch {
    /// The config file's `[preset]`, whose `[preset.overrides]` beat a preset.
    pub preset: Option<PresetFile>,
    /// The launcher values the player chose (the launcher's defaults are not
    /// in here).
    pub explicit: Explicit,
}

impl Launch {
    /// The values the F1 menu's `preset` click applies: the chosen preset's
    /// table, the config file's `[preset.overrides]`, then the values the
    /// player chose. For the config's own preset this is exactly
    /// [`PresetFile::resolve`]'s result — the launch and the menu cannot
    /// disagree.
    pub fn settings_for(&self, preset: Preset) -> Settings {
        let overrides = self
            .preset
            .as_ref()
            .map_or(&NO_OVERRIDES, |file| &file.overrides);
        resolve(preset, overrides, &self.explicit)
    }
}

/// What [`apply_environment`] found, for the F1 menu: the same resolver
/// inputs the launch used. `None` until [`apply_environment`] has run.
static LAUNCH: std::sync::OnceLock<Launch> = std::sync::OnceLock::new();

/// The launch's preset and explicit values, for the F1 menu. `None` before the
/// `run` command's preset layer has been applied (only tests and commands that
/// never start the title see that).
pub fn launch() -> Option<&'static Launch> {
    LAUNCH.get()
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
/// command does). The layer it leaves is the preset's table, then
/// `[preset.overrides]`, then the values the player chose explicitly: a value
/// named in [`EXPLICIT_MARKER`] (or, for a run the launcher did not start,
/// every composed `VICTORY_*` value already present) is kept exactly as it
/// is, and the preset only fills the rest. That is what lets a default
/// launcher launch get the preset's values without losing what the player
/// chose.
pub fn apply_environment(cfg: &Config) {
    let explicit = Explicit::from_env(
        std::env::var(EXPLICIT_MARKER).ok().as_deref(),
        |name| std::env::var(name).ok(),
    );
    // The F1 menu resolves a preset from the same inputs the launch did.
    let _ = LAUNCH.set(Launch {
        preset: cfg.preset.clone(),
        explicit: explicit.clone(),
    });
    let Some(file) = &cfg.preset else {
        return;
    };
    let settings = file.resolve(&explicit);
    // "standby" arms DXR so the live Ray Tracing toggle works without
    // enabling ray tracing; a preset that wants it off keeps that arming,
    // since the switch stays off either way.
    let armed = std::env::var("VICTORY_HW_RT").is_ok_and(|v| v.eq_ignore_ascii_case("standby"));
    let mut applied = Vec::new();
    for (name, value) in settings.variables() {
        if explicit.contains(name) {
            continue;
        }
        if armed && name == "VICTORY_HW_RT" && value == "0" {
            continue;
        }
        // SAFETY: called before the title runs and before any worker thread
        // starts; nothing else reads the environment at this point.
        unsafe { std::env::set_var(name, &value) };
        applied.push(format!("{name}={value}"));
    }
    let chosen: Vec<&str> = explicit.names().collect();
    if applied.is_empty() {
        tracing::info!(
            preset = file.name.name(),
            explicit = %chosen.join(", "),
            "config: performance preset set; every switch of it was chosen explicitly, so the chosen values stand"
        );
    } else {
        tracing::info!(
            preset = file.name.name(),
            values = %applied.join(", "),
            explicit = %chosen.join(", "),
            "config: performance preset applied (a value the player chose beats the preset)"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(name: Preset, overrides: Overrides) -> PresetFile {
        PresetFile { name, overrides }
    }

    /// What the launcher puts in its child's environment: the switches it
    /// composes plus [`EXPLICIT_MARKER`] naming the ones the player chose.
    fn launcher_env(values: &[(&str, &str)], chosen: &[&str]) -> BTreeMap<String, String> {
        let mut env: BTreeMap<String, String> = values
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect();
        env.insert(EXPLICIT_MARKER.to_owned(), chosen.join(","));
        env
    }

    fn explicit(env: &BTreeMap<String, String>) -> Explicit {
        Explicit::from_env(env.get(EXPLICIT_MARKER).map(String::as_str), |name| {
            env.get(name).cloned()
        })
    }

    #[test]
    fn the_marker_names_only_the_preset_switches() {
        let explicit = Explicit::from_env(
            Some("VICTORY_FSR_4K, VICTORY_DLSS, bogus, "),
            |name| (name == "VICTORY_FSR_4K").then(|| "native".to_owned()),
        );
        assert_eq!(explicit.names().collect::<Vec<_>>(), ["VICTORY_FSR_4K"]);
        assert_eq!(explicit.get("VICTORY_FSR_4K"), Some("native"));
        // An empty marker says every launcher value is its default.
        assert!(
            Explicit::from_env(Some(""), |_| Some("1".to_owned()))
                .names()
                .next()
                .is_none()
        );
        // Without the marker (a direct `victory run`): every composed value
        // the run starts with is explicit.
        let direct = Explicit::from_env(None, |name| {
            (name == "VICTORY_HW_RT").then(|| "standby".to_owned())
        });
        assert_eq!(direct.names().collect::<Vec<_>>(), ["VICTORY_HW_RT"]);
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
        let settings = file(Preset::Performance, overrides).resolve(&Explicit::default());
        assert_eq!(settings.upscaler, Upscaler::Balanced);
        assert!(!settings.frame_gen);
        assert!(!settings.frame_gen_async);
        assert!(settings.ray_tracing);
        assert_eq!(settings.standin, 0.75);
        assert_eq!(settings.frame_cap_ms, 8.333);
    }

    #[test]
    fn an_explicit_value_beats_the_preset_and_its_overrides() {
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
        let settings = file(Preset::Quality, overrides).resolve(&Explicit::from_env(None, env));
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
        let settings =
            file(Preset::Balanced, Overrides::default()).resolve(&Explicit::from_env(None, env));
        assert_eq!(settings.standin, Preset::Balanced.settings().standin);
        assert_eq!(
            settings.frame_cap_ms,
            Preset::Balanced.settings().frame_cap_ms
        );
        assert!(settings.frame_gen);
    }

    #[test]
    fn a_launcher_default_does_not_beat_the_preset() {
        // The launcher composes every switch even when the player did not
        // choose it; only the switches its marker names are explicit, so a
        // default launch gets the preset's values.
        let env = launcher_env(
            &[
                ("VICTORY_FSR_4K", "0"),
                ("VICTORY_FSR_FRAMEGEN", "0"),
                ("VICTORY_AMBIENT", "0.8"),
                ("VICTORY_FRAME_INTERVAL_MS", "33.333"),
            ],
            &[],
        );
        let explicit = explicit(&env);
        assert!(
            explicit.names().next().is_none(),
            "a launcher default is not a choice"
        );
        let settings = file(Preset::Balanced, Overrides::default()).resolve(&explicit);
        assert_eq!(settings, Preset::Balanced.settings());
        assert_eq!(
            settings.variables(),
            Preset::Balanced.settings().variables(),
            "the renderer gets the preset's values"
        );
    }

    #[test]
    fn a_launcher_choice_beats_the_preset_and_its_overrides() {
        let env = launcher_env(
            &[
                ("VICTORY_FSR_4K", "ultra-performance"),
                ("VICTORY_FSR_FRAMEGEN", "1"),
                ("VICTORY_AMBIENT", "0.8"),
                ("VICTORY_FRAME_INTERVAL_MS", "8.333"),
            ],
            &[
                "VICTORY_FSR_4K",
                "VICTORY_FSR_FRAMEGEN",
                "VICTORY_FRAME_INTERVAL_MS",
            ],
        );
        let overrides = Overrides {
            upscaler: Some(Upscaler::Balanced),
            ..Overrides::default()
        };
        let settings = file(Preset::Quality, overrides).resolve(&explicit(&env));
        // The chosen values beat both the table and [preset.overrides]; the
        // preset still sets the rest.
        assert_eq!(settings.upscaler, Upscaler::UltraPerformance);
        assert!(settings.frame_gen);
        assert_eq!(settings.frame_cap_ms, 8.333);
        assert!(settings.ray_tracing);
        assert_eq!(settings.standin, 1.0);
    }

    #[test]
    fn the_f1_menu_resolves_a_preset_as_the_launch_did() {
        let file = file(
            Preset::Balanced,
            Overrides {
                frame_gen: Some(false),
                ..Overrides::default()
            },
        );
        let env = launcher_env(
            &[
                ("VICTORY_FSR_4K", "ultra-performance"),
                ("VICTORY_FRAME_INTERVAL_MS", "33.333"),
            ],
            &["VICTORY_FSR_4K"],
        );
        let launch_resolution = file.resolve(&explicit(&env));
        let launch = Launch {
            preset: Some(file),
            explicit: explicit(&env),
        };
        // The F1 row the player clicks for the same preset resolves the same
        // inputs: the launch and the menu cannot disagree.
        let from_menu = launch.settings_for(Preset::Balanced);
        assert_eq!(from_menu, launch_resolution);
        assert_eq!(from_menu.variables(), launch_resolution.variables());
        // The effective values the renderer would receive.
        assert_eq!(
            from_menu.upscaler,
            Upscaler::UltraPerformance,
            "the player's explicit choice wins"
        );
        assert!(!from_menu.frame_gen, "[preset.overrides] wins over the table");
        assert_eq!(from_menu.frame_cap_ms, 16.667, "the preset's frame cap");
        assert!(!from_menu.ray_tracing);
        assert_eq!(from_menu.standin, 1.0);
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
