//! Curated catalog of optional upstream `LARP_*` launch environment variables
//! that are not adjustable via the in-game F10 menu or dedicated launcher tabs,
//! together with categories, preset choices, and validation helpers for `larp-launcher`.
//!
//! Copyright (C) 2026 Larp contributors (GPL-3.0-or-later).

use larp_core::i18n;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OptionCategory {
    MemoryPerf,
    DisplayHdr,
    FrameGenGpu,
    InputController,
    ModsDiag,
}

impl OptionCategory {
    pub const ALL: &[Self] = &[
        Self::MemoryPerf,
        Self::DisplayHdr,
        Self::FrameGenGpu,
        Self::InputController,
        Self::ModsDiag,
    ];

    pub const fn i18n_key(self) -> &'static str {
        match self {
            Self::MemoryPerf => "launcher.opt.cat.memory_perf",
            Self::DisplayHdr => "launcher.opt.cat.display_hdr",
            Self::FrameGenGpu => "launcher.opt.cat.fg_gpu",
            Self::InputController => "launcher.opt.cat.input_ctrl",
            Self::ModsDiag => "launcher.opt.cat.mods_diag",
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub enum ChoiceLabel {
    Literal(&'static str),
    I18n(&'static str),
}

impl ChoiceLabel {
    pub fn resolve(self) -> &'static str {
        match self {
            Self::Literal(s) => s,
            Self::I18n(key) => i18n::text(key),
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct ChoiceItem {
    pub value: &'static str,
    pub label: ChoiceLabel,
}

#[derive(Debug, Clone, Copy)]
pub enum OptionControl {
    Choice(&'static [ChoiceItem]),
    Text { placeholder: &'static str },
    Folder,
}

#[derive(Debug, Clone, Copy)]
pub struct OptionSpec {
    pub env_key: &'static str,
    pub category: OptionCategory,
    pub label_key: &'static str,
    pub desc_key: &'static str,
    pub control: OptionControl,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EnvKeyReject {
    InvalidFormat,
    LauncherManaged,
    F10Managed,
}

const fn c_i18n(value: &'static str, key: &'static str) -> ChoiceItem {
    ChoiceItem {
        value,
        label: ChoiceLabel::I18n(key),
    }
}

const fn c_lit(value: &'static str, label: &'static str) -> ChoiceItem {
    ChoiceItem {
        value,
        label: ChoiceLabel::Literal(label),
    }
}

const CHOICE_DEFAULT_ON: &[ChoiceItem] = &[
    c_i18n("", "launcher.opt.val.default_off"),
    c_i18n("1", "launcher.opt.val.on"),
];

const CHOICE_DEFAULT_OFF: &[ChoiceItem] = &[
    c_i18n("", "launcher.opt.val.default_on"),
    c_i18n("0", "launcher.opt.val.off"),
];

const CHOICE_PIPELINE_WAIT: &[ChoiceItem] = &[
    c_i18n("", "launcher.opt.val.default_off"),
    c_lit("4", "4 ms"),
    c_i18n("8", "launcher.opt.val.ms_8_rec"),
    c_lit("16", "16 ms"),
];

const CHOICE_KEPT_MIPS: &[ChoiceItem] = &[
    c_i18n("", "launcher.opt.val.default"),
    c_lit("256", "256 MiB"),
    c_lit("512", "512 MiB"),
    c_lit("768", "768 MiB"),
    c_lit("1024", "1024 MiB"),
];

const CHOICE_PRELOAD_THREADS: &[ChoiceItem] = &[
    c_i18n("", "launcher.opt.val.default_auto"),
    c_i18n("low", "launcher.opt.val.low"),
    c_i18n("medium", "launcher.opt.val.medium"),
    c_i18n("high", "launcher.opt.val.high"),
    c_i18n("max", "launcher.opt.val.max"),
    c_lit("4", "4"),
    c_lit("8", "8"),
    c_lit("12", "12"),
    c_lit("16", "16"),
];

const CHOICE_HOLD_PRIORITY: &[ChoiceItem] = &[
    c_i18n("", "launcher.opt.val.default_below"),
    c_i18n("normal", "launcher.opt.val.normal_prio"),
];

const CHOICE_DSTORAGE_WORKERS: &[ChoiceItem] = &[
    c_i18n("", "launcher.opt.val.default_auto"),
    c_lit("4", "4"),
    c_lit("8", "8"),
    c_lit("12", "12"),
    c_lit("16", "16"),
];

const CHOICE_DSTORAGE_STAGING: &[ChoiceItem] = &[
    c_i18n("", "launcher.opt.val.default"),
    c_lit("64", "64 MiB"),
    c_lit("128", "128 MiB"),
    c_lit("256", "256 MiB"),
];

const CHOICE_OWNERLESS_VIEWS: &[ChoiceItem] = &[
    c_i18n("", "launcher.opt.val.default_1048576"),
    c_lit("524288", "524,288"),
    c_lit("262144", "262,144"),
    c_i18n("0", "launcher.opt.val.unlimited_0"),
];

const CHOICE_HDR: &[ChoiceItem] = &[
    c_i18n("", "launcher.opt.val.default_off"),
    c_i18n("1", "launcher.opt.val.hdr_on"),
];

const CHOICE_HDR_MAX_NITS: &[ChoiceItem] = &[
    c_i18n("", "launcher.opt.val.default_edid"),
    c_lit("400", "400 nits"),
    c_lit("600", "600 nits"),
    c_lit("1000", "1000 nits"),
    c_lit("1400", "1400 nits"),
];

const CHOICE_HDR_PAPER_WHITE: &[ChoiceItem] = &[
    c_i18n("", "launcher.opt.val.default"),
    c_lit("100", "100 nits"),
    c_lit("150", "150 nits"),
    c_lit("200", "200 nits"),
    c_lit("250", "250 nits"),
    c_lit("300", "300 nits"),
];

const CHOICE_DARK_TITLE: &[ChoiceItem] = &[
    c_i18n("", "launcher.opt.val.default_auto"),
    c_i18n("1", "launcher.opt.val.dark_1"),
    c_i18n("0", "launcher.opt.val.light_0"),
];

const CHOICE_SKIP_BINK: &[ChoiceItem] = &[
    c_i18n("", "launcher.opt.val.default_off"),
    c_i18n("1", "launcher.opt.val.once_1"),
    c_i18n("all", "launcher.opt.val.all_loops"),
];

const CHOICE_SL_BUFFERS: &[ChoiceItem] = &[
    c_i18n("", "launcher.opt.val.default"),
    c_lit("2", "2"),
    c_lit("3", "3"),
    c_lit("4", "4"),
    c_lit("6", "6"),
    c_lit("8", "8"),
];

const CHOICE_MOUSE_CAMERA: &[ChoiceItem] = &[
    c_i18n("", "launcher.opt.val.default_direct"),
    c_i18n("stick", "launcher.opt.val.stick"),
];

const CHOICE_NO_MODS: &[ChoiceItem] = &[
    c_i18n("", "launcher.opt.val.default_off"),
    c_i18n("1", "launcher.opt.val.skip_mods"),
];

const CHOICE_PRELOAD: &[ChoiceItem] = &[
    c_i18n("", "launcher.opt.val.default_off"),
    c_i18n("1", "launcher.opt.val.preload"),
];

const CHOICE_EXPERIMENTAL_ON: &[ChoiceItem] = &[
    c_i18n("", "launcher.opt.val.default_off"),
    c_i18n("1", "launcher.opt.val.experimental_on"),
];

const CHOICE_DISABLE_0: &[ChoiceItem] = &[
    c_i18n("", "launcher.opt.val.default_on"),
    c_i18n("0", "launcher.opt.val.disable_0"),
];

/// Variables managed directly by dedicated launcher controls or sidebar settings.
/// Custom `[env]` entries may not overwrite these.
pub const RESERVED_ENV_KEYS: &[&str] = &[
    "LARP_GAME_DIR",
    "LARP_DATA_DIR",
    "LARP_CACHE_DIR",
    "LARP_SHADER_REPLACE",
    "LARP_DLSS_PATH",
    "LARP_FSR_PATH",
    "LARP_LANGUAGE",
];

/// Variables already adjustable in the in-game F10 menu.
/// Setting these via environment locks the corresponding F10 rows, so `[env]` refuses them.
pub const F10_CONTROLLED_ENV_KEYS: &[&str] = &[
    "LARP_RESOLUTION",
    "LARP_NATIVE_OUTPUT",
    "LARP_NATIVE_SIZE",
    "LARP_FRAME_RATE",
    "LARP_UPSCALER",
    "LARP_UPSCALER_SCALE",
    "LARP_SHARPENING",
    "LARP_HUD_PLACEMENT",
    "LARP_HUD_SCALE",
    "LARP_EXPOSURE",
    "LARP_FRAME_GENERATION",
    "LARP_FRAME_GENERATOR",
    "LARP_REFLEX",
    "LARP_TEXTURE_DETAIL",
    "LARP_CVV",
    "LARP_FIRST_PERSON",
    "LARP_DISPLAY_MODE",
    "LARP_STRETCH",
    "LARP_MFG_UNLOCKER",
    "LARP_PERF_OVERLAY",
    "LARP_NO_ADVISOR",
    "LARP_PROMPTS",
    "LARP_DS_TRIGGERS",
    "LARP_DS_TRIGGER_STRENGTH",
    "LARP_DS_LIGHTBAR",
    "LARP_DS_HAPTICS",
    "LARP_HAPTICS_GAIN_DB",
    "LARP_CONTROLS",
    "LARP_MOUSE_SENS",
    "LARP_MOUSE_INVERT_Y",
    "LARP_WHEEL_SCROLL_INVERT",
    "LARP_VEHICLE_AUTO_CENTER",
    "LARP_KEYBOARD_DRIVING",
    "LARP_FG_BACKEND",
    "LARP_PANEL_CORNER",
    "LARP_PANEL_OPACITY",
    "LARP_PANEL_SMALL_DETAIL",
    "LARP_PANEL_SCALE",
    "LARP_PANEL_COLOR",
];

pub fn is_reserved_env_key(key: &str) -> bool {
    RESERVED_ENV_KEYS
        .iter()
        .any(|reserved| reserved.eq_ignore_ascii_case(key))
}

pub fn is_f10_controlled_env_key(key: &str) -> bool {
    F10_CONTROLLED_ENV_KEYS
        .iter()
        .any(|f10| f10.eq_ignore_ascii_case(key))
}

pub fn validate_env_key(key: &str) -> Result<(), EnvKeyReject> {
    if !(key.starts_with("LARP_")
        && key.len() > 5
        && key
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_'))
    {
        return Err(EnvKeyReject::InvalidFormat);
    }
    if is_reserved_env_key(key) {
        return Err(EnvKeyReject::LauncherManaged);
    }
    if is_f10_controlled_env_key(key) {
        return Err(EnvKeyReject::F10Managed);
    }
    Ok(())
}

pub fn is_allowed_env_key(key: &str) -> bool {
    validate_env_key(key).is_ok()
}

pub fn is_known_option(key: &str) -> bool {
    OPTIONS.iter().any(|opt| opt.env_key == key)
}

pub const OPTIONS: &[OptionSpec] = &[
    // Memory & Performance (9)
    OptionSpec {
        env_key: "LARP_PIPELINE_WAIT_MS",
        category: OptionCategory::MemoryPerf,
        label_key: "launcher.opt.item.pipeline_wait_ms.label",
        desc_key: "launcher.opt.item.pipeline_wait_ms.desc",
        control: OptionControl::Choice(CHOICE_PIPELINE_WAIT),
    },
    OptionSpec {
        env_key: "LARP_KEPT_MIPS_MB",
        category: OptionCategory::MemoryPerf,
        label_key: "launcher.opt.item.kept_mips_mb.label",
        desc_key: "launcher.opt.item.kept_mips_mb.desc",
        control: OptionControl::Choice(CHOICE_KEPT_MIPS),
    },
    OptionSpec {
        env_key: "LARP_AUDIO_LOCK",
        category: OptionCategory::MemoryPerf,
        label_key: "launcher.opt.item.audio_lock.label",
        desc_key: "launcher.opt.item.audio_lock.desc",
        control: OptionControl::Choice(CHOICE_DEFAULT_ON),
    },
    OptionSpec {
        env_key: "LARP_REFLEX_SLEEP",
        category: OptionCategory::MemoryPerf,
        label_key: "launcher.opt.item.reflex_sleep.label",
        desc_key: "launcher.opt.item.reflex_sleep.desc",
        control: OptionControl::Choice(CHOICE_DEFAULT_OFF),
    },
    OptionSpec {
        env_key: "LARP_PRELOAD_THREADS",
        category: OptionCategory::MemoryPerf,
        label_key: "launcher.opt.item.preload_threads.label",
        desc_key: "launcher.opt.item.preload_threads.desc",
        control: OptionControl::Choice(CHOICE_PRELOAD_THREADS),
    },
    OptionSpec {
        env_key: "LARP_PIPELINE_HOLD_PRIORITY",
        category: OptionCategory::MemoryPerf,
        label_key: "launcher.opt.item.pipeline_hold_priority.label",
        desc_key: "launcher.opt.item.pipeline_hold_priority.desc",
        control: OptionControl::Choice(CHOICE_HOLD_PRIORITY),
    },
    OptionSpec {
        env_key: "LARP_DSTORAGE_WORKERS",
        category: OptionCategory::MemoryPerf,
        label_key: "launcher.opt.item.dstorage_workers.label",
        desc_key: "launcher.opt.item.dstorage_workers.desc",
        control: OptionControl::Choice(CHOICE_DSTORAGE_WORKERS),
    },
    OptionSpec {
        env_key: "LARP_DSTORAGE_STAGING_MB",
        category: OptionCategory::MemoryPerf,
        label_key: "launcher.opt.item.dstorage_staging_mb.label",
        desc_key: "launcher.opt.item.dstorage_staging_mb.desc",
        control: OptionControl::Choice(CHOICE_DSTORAGE_STAGING),
    },
    OptionSpec {
        env_key: "LARP_OWNERLESS_VIEWS",
        category: OptionCategory::MemoryPerf,
        label_key: "launcher.opt.item.ownerless_views.label",
        desc_key: "launcher.opt.item.ownerless_views.desc",
        control: OptionControl::Choice(CHOICE_OWNERLESS_VIEWS),
    },
    OptionSpec {
        env_key: "LARP_KEEP_DRAWN_PIPELINES",
        category: OptionCategory::MemoryPerf,
        label_key: "launcher.opt.item.keep_drawn_pipelines.label",
        desc_key: "launcher.opt.item.keep_drawn_pipelines.desc",
        control: OptionControl::Choice(CHOICE_DEFAULT_OFF),
    },
    OptionSpec {
        env_key: "LARP_KEEP_GRAPHICS_PIPELINES",
        category: OptionCategory::MemoryPerf,
        label_key: "launcher.opt.item.keep_graphics_pipelines.label",
        desc_key: "launcher.opt.item.keep_graphics_pipelines.desc",
        control: OptionControl::Choice(CHOICE_DEFAULT_ON),
    },
    // HDR, Window & Movies (6)
    OptionSpec {
        env_key: "LARP_HDR",
        category: OptionCategory::DisplayHdr,
        label_key: "launcher.opt.item.hdr.label",
        desc_key: "launcher.opt.item.hdr.desc",
        control: OptionControl::Choice(CHOICE_HDR),
    },
    OptionSpec {
        env_key: "LARP_HDR_MAX_NITS",
        category: OptionCategory::DisplayHdr,
        label_key: "launcher.opt.item.hdr_max_nits.label",
        desc_key: "launcher.opt.item.hdr_max_nits.desc",
        control: OptionControl::Choice(CHOICE_HDR_MAX_NITS),
    },
    OptionSpec {
        env_key: "LARP_HDR_PAPER_WHITE",
        category: OptionCategory::DisplayHdr,
        label_key: "launcher.opt.item.hdr_paper_white.label",
        desc_key: "launcher.opt.item.hdr_paper_white.desc",
        control: OptionControl::Choice(CHOICE_HDR_PAPER_WHITE),
    },
    OptionSpec {
        env_key: "LARP_DARK_TITLE",
        category: OptionCategory::DisplayHdr,
        label_key: "launcher.opt.item.dark_title.label",
        desc_key: "launcher.opt.item.dark_title.desc",
        control: OptionControl::Choice(CHOICE_DARK_TITLE),
    },
    OptionSpec {
        env_key: "LARP_SKIP_INTRO",
        category: OptionCategory::DisplayHdr,
        label_key: "launcher.opt.item.skip_intro.label",
        desc_key: "launcher.opt.item.skip_intro.desc",
        control: OptionControl::Choice(CHOICE_DEFAULT_ON),
    },
    OptionSpec {
        env_key: "LARP_SKIP_BINK",
        category: OptionCategory::DisplayHdr,
        label_key: "launcher.opt.item.skip_bink.label",
        desc_key: "launcher.opt.item.skip_bink.desc",
        control: OptionControl::Choice(CHOICE_SKIP_BINK),
    },
    // Frame Gen Tuning & Streamline (3)
    OptionSpec {
        env_key: "LARP_FG_HUDLESS",
        category: OptionCategory::FrameGenGpu,
        label_key: "launcher.opt.item.fg_hudless.label",
        desc_key: "launcher.opt.item.fg_hudless.desc",
        control: OptionControl::Choice(CHOICE_DEFAULT_OFF),
    },
    OptionSpec {
        env_key: "LARP_FG_PACE_MADE",
        category: OptionCategory::FrameGenGpu,
        label_key: "launcher.opt.item.fg_pace_made.label",
        desc_key: "launcher.opt.item.fg_pace_made.desc",
        control: OptionControl::Choice(CHOICE_DEFAULT_OFF),
    },
    OptionSpec {
        env_key: "LARP_SL_BUFFERS",
        category: OptionCategory::FrameGenGpu,
        label_key: "launcher.opt.item.sl_buffers.label",
        desc_key: "launcher.opt.item.sl_buffers.desc",
        control: OptionControl::Choice(CHOICE_SL_BUFFERS),
    },
    // Input, Camera & Controller Low-Level (3)
    OptionSpec {
        env_key: "LARP_MOUSE_CAMERA",
        category: OptionCategory::InputController,
        label_key: "launcher.opt.item.mouse_camera.label",
        desc_key: "launcher.opt.item.mouse_camera.desc",
        control: OptionControl::Choice(CHOICE_MOUSE_CAMERA),
    },
    OptionSpec {
        env_key: "LARP_MOUSE_CAMERA_SENS",
        category: OptionCategory::InputController,
        label_key: "launcher.opt.item.mouse_camera_sens.label",
        desc_key: "launcher.opt.item.mouse_camera_sens.desc",
        control: OptionControl::Text {
            placeholder: "0.0015",
        },
    },
    OptionSpec {
        env_key: "LARP_MAP_MOUSE",
        category: OptionCategory::InputController,
        label_key: "launcher.opt.item.map_mouse.label",
        desc_key: "launcher.opt.item.map_mouse.desc",
        control: OptionControl::Choice(CHOICE_DEFAULT_OFF),
    },
    // Mods, Cache & Diagnostics (10)
    OptionSpec {
        env_key: "LARP_NO_MODS",
        category: OptionCategory::ModsDiag,
        label_key: "launcher.opt.item.no_mods.label",
        desc_key: "launcher.opt.item.no_mods.desc",
        control: OptionControl::Choice(CHOICE_NO_MODS),
    },
    OptionSpec {
        env_key: "LARP_TRAINER",
        category: OptionCategory::ModsDiag,
        label_key: "launcher.opt.item.trainer.label",
        desc_key: "launcher.opt.item.trainer.desc",
        control: OptionControl::Choice(CHOICE_DEFAULT_ON),
    },
    OptionSpec {
        env_key: "LARP_HOST_NAME",
        category: OptionCategory::ModsDiag,
        label_key: "launcher.opt.item.host_name.label",
        desc_key: "launcher.opt.item.host_name.desc",
        control: OptionControl::Text {
            placeholder: "host.exe",
        },
    },
    OptionSpec {
        env_key: "LARP_PRELOAD",
        category: OptionCategory::ModsDiag,
        label_key: "launcher.opt.item.preload.label",
        desc_key: "launcher.opt.item.preload.desc",
        control: OptionControl::Choice(CHOICE_PRELOAD),
    },
    OptionSpec {
        env_key: "LARP_PIPELINE_CACHE_DIR",
        category: OptionCategory::ModsDiag,
        label_key: "launcher.opt.item.pipeline_cache_dir.label",
        desc_key: "launcher.opt.item.pipeline_cache_dir.desc",
        control: OptionControl::Folder,
    },
    OptionSpec {
        env_key: "LARP_MEMORY_ORPHANS",
        category: OptionCategory::ModsDiag,
        label_key: "launcher.opt.item.memory_orphans.label",
        desc_key: "launcher.opt.item.memory_orphans.desc",
        control: OptionControl::Choice(CHOICE_EXPERIMENTAL_ON),
    },
    OptionSpec {
        env_key: "LARP_D3D12_DRED",
        category: OptionCategory::ModsDiag,
        label_key: "launcher.opt.item.d3d12_dred.label",
        desc_key: "launcher.opt.item.d3d12_dred.desc",
        control: OptionControl::Choice(CHOICE_DEFAULT_ON),
    },
    OptionSpec {
        env_key: "LARP_STACKS_AT_KILL",
        category: OptionCategory::ModsDiag,
        label_key: "launcher.opt.item.stacks_at_kill.label",
        desc_key: "launcher.opt.item.stacks_at_kill.desc",
        control: OptionControl::Choice(CHOICE_DEFAULT_ON),
    },
    OptionSpec {
        env_key: "LARP_TITLE_WATCHDOG",
        category: OptionCategory::ModsDiag,
        label_key: "launcher.opt.item.title_watchdog.label",
        desc_key: "launcher.opt.item.title_watchdog.desc",
        control: OptionControl::Choice(CHOICE_DISABLE_0),
    },
    OptionSpec {
        env_key: "LARP_DLSS_LOG",
        category: OptionCategory::ModsDiag,
        label_key: "launcher.opt.item.dlss_log.label",
        desc_key: "launcher.opt.item.dlss_log.desc",
        control: OptionControl::Choice(CHOICE_DEFAULT_ON),
    },
];

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn all_options_have_unique_valid_keys_and_translations() {
        let mut seen = HashSet::new();
        assert_eq!(OPTIONS.len(), 33);

        for cat in OptionCategory::ALL {
            let k = cat.i18n_key();
            assert_ne!(i18n::text(k), k, "missing category translation for {k}");
        }

        for opt in OPTIONS {
            assert_eq!(
                validate_env_key(opt.env_key),
                Ok(()),
                "option {} overlaps F10/reserved keys or has invalid format",
                opt.env_key
            );
            assert!(
                seen.insert(opt.env_key),
                "duplicate env key {}",
                opt.env_key
            );
            assert_ne!(
                i18n::text(opt.label_key),
                opt.label_key,
                "missing label translation for {}",
                opt.label_key
            );
            assert_ne!(
                i18n::text(opt.desc_key),
                opt.desc_key,
                "missing desc translation for {}",
                opt.desc_key
            );
            if let OptionControl::Choice(items) = opt.control {
                assert!(!items.is_empty(), "{} has empty choices", opt.env_key);
                for item in items {
                    if let ChoiceLabel::I18n(k) = item.label {
                        assert_ne!(i18n::text(k), k, "missing choice translation for {k}");
                    }
                }
            }
        }
    }

    #[test]
    fn env_key_validation_blocks_reserved_f10_and_non_larp_keys() {
        for reserved in RESERVED_ENV_KEYS {
            assert!(is_reserved_env_key(reserved));
            assert_eq!(validate_env_key(reserved), Err(EnvKeyReject::LauncherManaged));
            assert!(!is_allowed_env_key(reserved));
        }
        for f10 in F10_CONTROLLED_ENV_KEYS {
            assert!(is_f10_controlled_env_key(f10));
            assert_eq!(validate_env_key(f10), Err(EnvKeyReject::F10Managed));
            assert!(!is_allowed_env_key(f10));
        }
        assert_eq!(validate_env_key("PATH"), Err(EnvKeyReject::InvalidFormat));
        assert_eq!(validate_env_key("LARP_"), Err(EnvKeyReject::InvalidFormat));
        assert_eq!(
            validate_env_key("larp_hdr"),
            Err(EnvKeyReject::InvalidFormat)
        );
        assert_eq!(
            validate_env_key("LARP_BAD-KEY"),
            Err(EnvKeyReject::InvalidFormat)
        );
        assert_eq!(validate_env_key("LARP_KEPT_MIPS_MB"), Ok(()));
        assert_eq!(validate_env_key("LARP_PIPELINE_WAIT_MS"), Ok(()));
        assert_eq!(validate_env_key("LARP_SKIP_INTRO"), Ok(()));
        assert_eq!(validate_env_key("LARP_CUSTOM_TEST_1"), Ok(()));
    }
}
