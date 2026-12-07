//! Safe Mode for `larp run` (`--safe`, `--safe-strict`, `LARP_SAFE_MODE=1`,
//! `LARP_SAFE_STRICT=1`): a start with the optional pieces that are the
//! usual suspects in a crash loop turned off, and with conservative
//! budgets, so a title that crashed with them can be told from one that
//! cannot start here at all.
//!
//! [`plan`] is pure: it decides the overrides, budgets and console from
//! what was asked and what the command line already gave, so every choice
//! is testable without touching the process' environment. [`apply`] puts
//! the overrides in place, before the settings menu, a mod, the advisor
//! or the title reads the environment, and prints the banner that also
//! goes to `play.log`.

use std::path::{Path, PathBuf};

use crate::Console;

/// The stream budget Safe Mode assumes when the command line gave none: an
/// 8 GB card's, where the menu or the title's own choice may be larger.
pub const STREAM_BUDGET_MB: u64 = 2000;

/// The card budget Safe Mode assumes when the command line gave none.
pub const CARD_BUDGET_MB: u64 = 4096;

/// One environment variable Safe Mode sets, its value and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Override {
    pub var: &'static str,
    pub value: String,
    pub why: &'static str,
}

/// What the command line already chose. Safe Mode keeps these; env
/// overrides are its point, but arguments are the user's.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Given {
    pub console: Option<Console>,
    pub stream_budget: Option<u64>,
    pub card_budget: Option<u64>,
}

/// What a Safe Mode start does, decided without reading or writing the
/// environment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    pub safe: bool,
    pub strict: bool,
    pub console: Option<Console>,
    pub stream_budget: Option<u64>,
    pub card_budget: Option<u64>,
    /// The variables [`apply`] sets, in the order the banner lists them.
    pub overrides: Vec<Override>,
    /// What Safe Mode leaves alone, with the reason it cannot be applied
    /// early enough.
    pub left_alone: Vec<(&'static str, &'static str)>,
    /// The command line's choices, for the banner's "the command line's".
    pub given: Given,
}

/// `LARP_SAFE_MODE` and `LARP_SAFE_STRICT` as booleans: `1`, `true`, `on`
/// or `yes`, in any case and with surrounding whitespace. A strict value
/// also asks for the safe one.
pub fn env_flags(safe: Option<&str>, strict: Option<&str>) -> (bool, bool) {
    let strict = is_on(strict);
    (is_on(safe) || strict, strict)
}

/// [`env_flags`] from the process' environment.
pub fn from_env() -> (bool, bool) {
    env_flags(
        std::env::var("LARP_SAFE_MODE").ok().as_deref(),
        std::env::var("LARP_SAFE_STRICT").ok().as_deref(),
    )
}

fn is_on(value: Option<&str>) -> bool {
    value.is_some_and(|v| {
        matches!(
            v.trim().to_ascii_lowercase().as_str(),
            "1" | "true" | "on" | "yes"
        )
    })
}

/// The folder Safe Mode keeps compiled pipelines in, beside the normal
/// one: a cache left over from a non-safe run (or a corrupt one) is not
/// read.
pub fn pipelines_dir(cache_dir: &Path) -> PathBuf {
    cache_dir.join("safe-pipelines")
}

/// The overrides a Safe Mode start makes. `strict` implies `safe`.
///
/// Budgets and the console come from `given` where the command line set
/// them; where it did not, Safe Mode takes the conservative values. Safe
/// Mode is applied before the settings menu's choices, so it wins over
/// those (and over the environment) as intended.
pub fn plan(safe: bool, strict: bool, cache_dir: &Path, given: Given) -> Plan {
    let safe = safe || strict;
    if !safe {
        return Plan {
            safe: false,
            strict: false,
            console: given.console,
            stream_budget: given.stream_budget,
            card_budget: given.card_budget,
            overrides: Vec::new(),
            left_alone: Vec::new(),
            given,
        };
    }

    let mut overrides = vec![
        Override {
            var: "LARP_NO_MODS",
            value: "1".to_owned(),
            why: "no mods are loaded; a mod can crash the title",
        },
        Override {
            var: "LARP_MFG_UNLOCKER",
            value: "0".to_owned(),
            why: "MFG Unlocker off: its loader is not asked",
        },
        Override {
            var: "LARP_MFG_UNLOCKER_DLL",
            value: String::new(),
            why: "no external MFG Unlocker DLL is named",
        },
        Override {
            var: "LARP_FRAME_GENERATION",
            value: "off".to_owned(),
            why: "frame generation off; its path touches the upscaler and reflex hooks",
        },
        Override {
            var: "LARP_DISPLAY_MODE",
            value: "windowed".to_owned(),
            why: "windowed, so a swap-chain or fullscreen mode is not the cause",
        },
        Override {
            var: "LARP_PIPELINE_CACHE_DIR",
            value: pipelines_dir(cache_dir).to_string_lossy().into_owned(),
            why: "a separate pipeline cache; stale or corrupt normal caches are not read",
        },
    ];
    if strict {
        overrides.extend([
            Override {
                var: "LARP_UPSCALER",
                value: "off".to_owned(),
                why: "the title's own upscaler path; DLSS/FSR is off",
            },
            Override {
                var: "LARP_SHADER_REPLACE",
                value: "0".to_owned(),
                why: "every shader as translated, no replacement shaders",
            },
        ]);
    }

    // Chosen in `main` before the arguments are parsed, so `--safe-strict`
    // cannot set it; leave it out rather than move `agility::choose`.
    let mut left_alone = Vec::new();
    if strict {
        left_alone.push((
            "LARP_AGILITY",
            "the Agility SDK runtime is chosen before the command line is read",
        ));
    }

    Plan {
        safe: true,
        strict,
        console: given.console.or(Some(Console::SeriesS)),
        stream_budget: given.stream_budget.or(Some(STREAM_BUDGET_MB)),
        card_budget: given.card_budget.or(Some(CARD_BUDGET_MB)),
        overrides,
        left_alone,
        given,
    }
}

/// Puts the plan's variables in place and prints its banner to stdout and
/// the log. Call at the start of `run`, before the settings menu reads or
/// writes the environment and before a mod, the advisor or the title does.
pub fn apply(plan: &Plan) {
    if !plan.safe {
        return;
    }
    for o in &plan.overrides {
        // SAFETY: at the start of `run`, before any thread of ours reads
        // the environment.
        unsafe { std::env::set_var(o.var, &o.value) };
    }
    for line in banner(plan).lines() {
        println!("{line}");
        tracing::info!("{line}");
    }
}

/// The banner: every override and why, the budgets and console in effect,
/// and anything Safe Mode could not turn off. Empty when not in Safe Mode.
pub fn banner(plan: &Plan) -> String {
    if !plan.safe {
        return String::new();
    }
    let mut text = String::new();
    text.push_str(if plan.strict {
        "SAFE MODE (strict): crash-recovery overrides for this run only\n"
    } else {
        "SAFE MODE: crash-recovery overrides for this run only\n"
    });
    for o in &plan.overrides {
        let shown = if o.value.is_empty() {
            format!("{}=", o.var)
        } else {
            format!("{}={}", o.var, o.value)
        };
        text.push_str(&format!("  {shown:<32}  {}\n", o.why));
    }
    let from = |given: bool| {
        if given {
            "the command line's"
        } else {
            "the command line gave none"
        }
    };
    if let Some(mb) = plan.stream_budget {
        text.push_str(&format!(
            "  {:<32}  {} MB ({})\n",
            "stream budget",
            mb,
            from(plan.given.stream_budget.is_some())
        ));
    }
    if let Some(mb) = plan.card_budget {
        text.push_str(&format!(
            "  {:<32}  {} MB ({})\n",
            "card budget",
            mb,
            from(plan.given.card_budget.is_some())
        ));
    }
    if let Some(console) = plan.console {
        text.push_str(&format!(
            "  {:<32}  {} ({})\n",
            "console",
            console_name(console),
            from(plan.given.console.is_some())
        ));
    }
    for (var, why) in &plan.left_alone {
        text.push_str(&format!("  {:<32}  not changed: {why}\n", var));
    }
    text
}

fn console_name(console: Console) -> &'static str {
    match console {
        Console::SeriesX => "Series X",
        Console::SeriesS => "Series S",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cache() -> PathBuf {
        std::env::temp_dir().join("larp-safe-mode-cache")
    }

    fn value<'a>(plan: &'a Plan, var: &str) -> Option<&'a str> {
        plan.overrides
            .iter()
            .find(|o| o.var == var)
            .map(|o| o.value.as_str())
    }

    fn safe_plan() -> Plan {
        plan(true, false, &cache(), Given::default())
    }

    #[test]
    fn without_safe_mode_nothing_is_overridden() {
        let given = Given {
            console: Some(Console::SeriesX),
            stream_budget: Some(3000),
            card_budget: Some(5000),
        };
        let plan = plan(false, false, &cache(), given);
        assert!(!plan.safe);
        assert!(plan.overrides.is_empty());
        assert!(plan.left_alone.is_empty());
        assert_eq!(plan.console, Some(Console::SeriesX));
        assert_eq!(plan.stream_budget, Some(3000));
        assert_eq!(plan.card_budget, Some(5000));
        assert_eq!(banner(&plan), "");
    }

    #[test]
    fn safe_turns_off_the_optional_pieces() {
        let plan = safe_plan();
        assert_eq!(value(&plan, "LARP_NO_MODS"), Some("1"));
        assert_eq!(value(&plan, "LARP_MFG_UNLOCKER"), Some("0"));
        assert_eq!(value(&plan, "LARP_MFG_UNLOCKER_DLL"), Some(""));
        assert_eq!(value(&plan, "LARP_FRAME_GENERATION"), Some("off"));
        assert_eq!(value(&plan, "LARP_DISPLAY_MODE"), Some("windowed"));
        assert_eq!(
            value(&plan, "LARP_PIPELINE_CACHE_DIR"),
            Some(cache().join("safe-pipelines").to_string_lossy().as_ref())
        );
        // The upscaler and the replacement shaders are strict's.
        assert_eq!(value(&plan, "LARP_UPSCALER"), None);
        assert_eq!(value(&plan, "LARP_SHADER_REPLACE"), None);
        assert!(plan.left_alone.is_empty());
    }

    #[test]
    fn strict_adds_no_upscaler_and_no_replacement_shaders() {
        let plan = plan(true, true, &cache(), Given::default());
        assert!(plan.strict);
        assert_eq!(value(&plan, "LARP_UPSCALER"), Some("off"));
        assert_eq!(value(&plan, "LARP_SHADER_REPLACE"), Some("0"));
        // Already safe's, not a duplicate.
        assert_eq!(
            plan.overrides
                .iter()
                .filter(|o| o.var == "LARP_MFG_UNLOCKER")
                .count(),
            1
        );
        // The one thing strict cannot apply early enough is said.
        assert_eq!(plan.left_alone.len(), 1);
        assert_eq!(plan.left_alone[0].0, "LARP_AGILITY");
    }

    #[test]
    fn strict_alone_is_safe_too() {
        let plan = plan(false, true, &cache(), Given::default());
        assert!(plan.safe && plan.strict);
        assert_eq!(value(&plan, "LARP_NO_MODS"), Some("1"));
        assert_eq!(value(&plan, "LARP_UPSCALER"), Some("off"));
    }

    #[test]
    fn safe_defaults_the_budgets_and_the_console() {
        let plan = safe_plan();
        assert_eq!(plan.stream_budget, Some(STREAM_BUDGET_MB));
        assert_eq!(plan.card_budget, Some(CARD_BUDGET_MB));
        assert_eq!(plan.console, Some(Console::SeriesS));
        assert_eq!(STREAM_BUDGET_MB, 2000);
        assert_eq!(CARD_BUDGET_MB, 4096);
    }

    #[test]
    fn the_command_lines_budgets_and_console_are_kept() {
        let given = Given {
            console: Some(Console::SeriesX),
            stream_budget: Some(3000),
            card_budget: Some(5000),
        };
        let plan = plan(true, false, &cache(), given);
        assert_eq!(plan.stream_budget, Some(3000));
        assert_eq!(plan.card_budget, Some(5000));
        assert_eq!(plan.console, Some(Console::SeriesX));
        // Every safe override is still applied.
        assert_eq!(value(&plan, "LARP_NO_MODS"), Some("1"));
        assert_eq!(value(&plan, "LARP_FRAME_GENERATION"), Some("off"));
    }

    #[test]
    fn the_safe_pipeline_cache_is_beside_the_normal_one_and_outside_the_tree() {
        let safe = pipelines_dir(&cache());
        assert_eq!(safe, cache().join("safe-pipelines"));
        assert_ne!(safe, cache().join("pipelines"));
        assert!(!safe.starts_with(env!("CARGO_MANIFEST_DIR")));
        assert!(larp_core::ensure_outside_repo(&safe).is_ok());
    }

    #[test]
    fn the_banner_lists_every_override_budget_and_console() {
        let text = banner(&safe_plan());
        for important in [
            "SAFE MODE",
            "LARP_NO_MODS=1",
            "LARP_MFG_UNLOCKER=0",
            "LARP_FRAME_GENERATION=off",
            "LARP_DISPLAY_MODE=windowed",
            "safe-pipelines",
            "2000 MB",
            "4096 MB",
            "Series S",
        ] {
            assert!(text.contains(important), "{important} not in:\n{text}");
        }
        assert!(!text.contains("LARP_UPSCALER=off"), "{text}");
    }

    #[test]
    fn the_strict_banner_names_what_it_adds_and_what_it_leaves_alone() {
        let text = banner(&plan(true, true, &cache(), Given::default()));
        assert!(text.contains("SAFE MODE (strict)"), "{text}");
        assert!(text.contains("LARP_UPSCALER=off"), "{text}");
        assert!(text.contains("LARP_SHADER_REPLACE=0"), "{text}");
        assert!(text.contains("LARP_AGILITY"), "{text}");
        assert!(text.contains("not changed"), "{text}");
    }

    #[test]
    fn the_banner_says_when_the_command_line_gave_a_value() {
        let given = Given {
            console: Some(Console::SeriesX),
            stream_budget: Some(3000),
            card_budget: Some(5000),
        };
        let text = banner(&plan(true, false, &cache(), given));
        assert!(text.contains("3000 MB (the command line's)"), "{text}");
        assert!(text.contains("5000 MB (the command line's)"), "{text}");
        assert!(text.contains("Series X (the command line's)"), "{text}");
        assert!(
            !text.contains("2000 MB"),
            "the default replaced the command line's: {text}"
        );
    }

    #[test]
    fn safe_mode_and_strict_mode_come_from_the_environment() {
        for on in ["1", "true", "on", "yes", " TRUE "] {
            assert_eq!(env_flags(Some(on), None), (true, false), "{on:?}");
            assert_eq!(env_flags(None, Some(on)), (true, true), "{on:?}");
        }
        for off in ["", "0", "false", "no", "off"] {
            assert_eq!(env_flags(Some(off), Some(off)), (false, false), "{off:?}");
        }
        assert_eq!(env_flags(None, None), (false, false));
    }
}
