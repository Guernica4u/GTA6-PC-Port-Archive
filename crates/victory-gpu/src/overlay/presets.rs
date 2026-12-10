//! Named performance presets from the F1 menu: Quality, Balanced,
//! Performance and Latency. One click sets the switches they are made of —
//! the upscaler for the next start, frame generation, hardware ray tracing,
//! the no-RT stand-in level and the frame cap — and then stops.
//!
//! A preset is not a mode: after [`apply`] every one of those is still the
//! ordinary setting its own row below changes, and the values that are saved
//! for the next start (`fsr_profile`, `fsr_framegen`, `frame_interval_ms`)
//! are the same ones the launcher reads. Picking one again re-applies the
//! table; changing a single row afterwards makes it a custom setup.
//!
//! The values a click applies are not just the preset's table: [`apply`] uses
//! the resolution the launch did (`victory_core::config::preset::Launch`), so
//! `[preset.overrides]` and the values the player chose in the launcher beat
//! the table from the menu too — the menu and a launcher start cannot
//! disagree.
//!
//! The mapping is [`plan`]: it builds the list of steps first, without
//! touching anything, so the table the menu applies can be unit-tested apart
//! from the live switches.

use victory_core::config::preset::{Preset, Settings, Upscaler};

/// One thing applying a preset does, in the order it is done.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Step {
    /// Save the upscaler profile the next start reads (`fsr_profile`).
    Upscaler(Upscaler),
    /// A live on/off switch of `crate::live::entries`, by its name.
    Switch(&'static str, bool),
    /// A live number of `crate::live::entries`, by its name.
    Number(&'static str, f32),
    /// Our frame clock's cap: whether it limits frames, and the interval in
    /// milliseconds (`0` = uncapped).
    FrameCap(bool, f32),
}

/// The steps [`apply`] takes for `settings`, in order. The stand-in level is
/// given to both the indirect light's (`VICTORY_AMBIENT`) and the
/// reflections' (`VICTORY_REFLECT_STANDIN`) stand-in, as one quality tier.
pub(crate) fn plan(settings: &Settings) -> Vec<Step> {
    vec![
        Step::Upscaler(settings.upscaler),
        Step::Switch("VICTORY_FSR_FRAMEGEN", settings.frame_gen),
        Step::Switch("VICTORY_FSR_FRAMEGEN_ASYNC", settings.frame_gen_async),
        Step::Switch("VICTORY_HW_RT", settings.ray_tracing),
        Step::Number("VICTORY_AMBIENT", settings.standin),
        Step::Number("VICTORY_REFLECT_STANDIN", settings.standin),
        Step::FrameCap(true, settings.frame_cap_ms),
    ]
}

/// Applies `preset` now: the plan above through the same settings the menu's
/// own rows change, and the same saved values the next start reads. Returns
/// what it set.
pub(crate) fn apply(preset: Preset) -> Settings {
    // The same layering the launch used: the preset's table, the config
    // file's `[preset.overrides]`, then the values the player chose
    // explicitly. Before the preset layer has run (only tests see that) the
    // table is all there is.
    let settings = victory_core::config::preset::launch()
        .map_or_else(|| preset.settings(), |launch| launch.settings_for(preset));
    for step in plan(&settings) {
        match step {
            Step::Upscaler(upscaler) => super::save("fsr_profile", upscaler.name()),
            Step::Switch(name, on) => set_switch(name, on),
            Step::Number(name, value) => set_number(name, value),
            Step::FrameCap(set, millis) => {
                crate::live::FRAME_INTERVAL_SET.set(set);
                crate::live::FRAME_INTERVAL_MS.set(millis);
                crate::frame::interval_changed();
            }
        }
    }
    if settings.ray_tracing && !crate::hwrt::ready() {
        tracing::info!(
            "menu: the preset asks for hardware ray tracing, but the run did not start with Ray Tracing on (or VICTORY_HW_RT=standby): it stays paused"
        );
    }
    tracing::info!(
        preset = preset.name(),
        "menu: performance preset applied; every switch it set stays a separate setting"
    );
    settings
}

/// Sets the live on/off switch of that `crate::live` entry, running its
/// change hook (where a read alone does not take effect).
fn set_switch(name: &str, on: bool) {
    let Some(entry) = crate::live::entries().iter().find(|e| e.name() == name) else {
        tracing::warn!(name, "menu: a preset's switch is not in the menu");
        return;
    };
    match entry.kind {
        crate::live::Kind::Bool(switch) => switch.set(on),
        crate::live::Kind::Number { value, .. } => value.set(if on { 1.0 } else { 0.0 }),
    }
    if let Some(apply) = entry.apply {
        apply();
    }
}

/// Sets the live number of that `crate::live` entry.
fn set_number(name: &str, number: f32) {
    let Some(entry) = crate::live::entries().iter().find(|e| e.name() == name) else {
        tracing::warn!(name, "menu: a preset's setting is not in the menu");
        return;
    };
    match entry.kind {
        crate::live::Kind::Bool(switch) => switch.set(number > 0.0),
        crate::live::Kind::Number { value, .. } => value.set(number),
    }
    if let Some(apply) = entry.apply {
        apply();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use victory_core::config::preset::Overrides;

    #[test]
    fn the_plan_maps_every_composed_switch() {
        assert_eq!(
            plan(&Preset::Balanced.settings()),
            vec![
                Step::Upscaler(Upscaler::Quality),
                Step::Switch("VICTORY_FSR_FRAMEGEN", true),
                Step::Switch("VICTORY_FSR_FRAMEGEN_ASYNC", true),
                Step::Switch("VICTORY_HW_RT", false),
                Step::Number("VICTORY_AMBIENT", 1.0),
                Step::Number("VICTORY_REFLECT_STANDIN", 1.0),
                Step::FrameCap(true, 16.667),
            ]
        );
        assert_eq!(
            plan(&Preset::Latency.settings()),
            vec![
                Step::Upscaler(Upscaler::Performance),
                Step::Switch("VICTORY_FSR_FRAMEGEN", false),
                Step::Switch("VICTORY_FSR_FRAMEGEN_ASYNC", false),
                Step::Switch("VICTORY_HW_RT", false),
                Step::Number("VICTORY_AMBIENT", 1.0),
                Step::Number("VICTORY_REFLECT_STANDIN", 1.0),
                Step::FrameCap(true, 0.0),
            ]
        );
    }

    #[test]
    fn every_preset_plans_the_same_steps_with_its_own_values() {
        for preset in Preset::ALL {
            let settings = preset.settings();
            let steps = plan(&settings);
            assert_eq!(steps.len(), 7, "{}", preset.name());
            assert_eq!(steps[0], Step::Upscaler(settings.upscaler));
            assert_eq!(
                steps[1],
                Step::Switch("VICTORY_FSR_FRAMEGEN", settings.frame_gen)
            );
            assert_eq!(
                steps[2],
                Step::Switch("VICTORY_FSR_FRAMEGEN_ASYNC", settings.frame_gen_async)
            );
            assert_eq!(
                steps[3],
                Step::Switch("VICTORY_HW_RT", settings.ray_tracing)
            );
            assert_eq!(steps[4], Step::Number("VICTORY_AMBIENT", settings.standin));
            assert_eq!(
                steps[5],
                Step::Number("VICTORY_REFLECT_STANDIN", settings.standin)
            );
            assert_eq!(steps[6], Step::FrameCap(true, settings.frame_cap_ms));
        }
    }

    #[test]
    fn the_switches_a_plan_names_are_live_settings_the_menu_shows() {
        for preset in Preset::ALL {
            for step in plan(&preset.settings()) {
                if let Step::Switch(name, _) | Step::Number(name, _) = step {
                    assert!(
                        crate::live::entries().iter().any(|e| e.name() == name),
                        "{} plans {name}, which is not a live setting",
                        preset.name()
                    );
                }
            }
        }
    }

    #[test]
    fn an_explicit_value_beats_the_preset() {
        // `[preset.overrides]` and an explicit VICTORY_* variable both win
        // over the preset's table; the rest of the table still applies.
        let file = victory_core::config::preset::PresetFile {
            name: Preset::Performance,
            overrides: Overrides {
                frame_gen: Some(false),
                ..Overrides::default()
            },
        };
        let env = |key: &str| (key == "VICTORY_AMBIENT").then(|| "0.25".to_owned());
        let settings =
            file.resolve(&victory_core::config::preset::Explicit::from_env(None, env));
        assert_eq!(
            settings.upscaler,
            Upscaler::Performance,
            "the preset still sets the rest"
        );
        assert!(!settings.frame_gen, "the override beats the preset");
        assert_eq!(
            settings.standin, 0.25,
            "the explicit variable beats the preset"
        );
        let steps = plan(&settings);
        assert!(steps.contains(&Step::Switch("VICTORY_FSR_FRAMEGEN", false)));
        assert!(steps.contains(&Step::Number("VICTORY_AMBIENT", 0.25)));
    }

    #[test]
    fn the_menu_applies_the_same_settings_the_launch_did() {
        use victory_core::config::preset::{Explicit, Launch, PresetFile};

        let file = PresetFile {
            name: Preset::Balanced,
            overrides: Overrides {
                frame_gen: Some(false),
                ..Overrides::default()
            },
        };
        let explicit = Explicit::from_env(None, |key| {
            (key == "VICTORY_FSR_4K").then(|| "ultra-performance".to_owned())
        });
        // What the launch (the launcher's child, with this config and the
        // player's explicit upscaler) resolved.
        let launched = file.resolve(&explicit);
        // What the F1 row for the same preset applies. This is the same
        // resolution `presets::apply` runs before `plan`.
        let launch = Launch {
            preset: Some(file),
            explicit,
        };
        let from_menu = launch.settings_for(Preset::Balanced);
        assert_eq!(from_menu, launched, "the menu and the launch cannot disagree");
        // The effective values the renderer receives, either way.
        assert_eq!(
            plan(&from_menu),
            vec![
                Step::Upscaler(Upscaler::UltraPerformance),
                Step::Switch("VICTORY_FSR_FRAMEGEN", false),
                Step::Switch("VICTORY_FSR_FRAMEGEN_ASYNC", true),
                Step::Switch("VICTORY_HW_RT", false),
                Step::Number("VICTORY_AMBIENT", 1.0),
                Step::Number("VICTORY_REFLECT_STANDIN", 1.0),
                Step::FrameCap(true, 16.667),
            ],
            "the player's explicit upscaler, the override and the preset's rest"
        );
    }
}
