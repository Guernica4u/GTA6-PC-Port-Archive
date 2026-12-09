//! Known `VICTORY_*` launch override catalog and `Choices::extra` parser/serializer
//! for the launcher's Launch Overrides editor and searchable picker.

/// Metadata for a known `VICTORY_*` environment variable override.
#[derive(Clone, Copy, Debug)]
pub(super) struct OverrideSpec {
    pub key: &'static str,
    pub default: &'static str,
    pub category: &'static str,
    pub desc: &'static str,
    pub hints: &'static [&'static str],
}

/// Filter categories shown in the `+ Add Override` picker dropdown.
pub(super) const CATEGORIES: [&str; 7] = [
    "All Categories",
    "Display & Camera",
    "Graphics & Lighting",
    "Performance & GPU",
    "Memory & Streaming",
    "Gameplay & UI",
    "Diagnostics",
];

/// Curated catalog of real `VICTORY_*` overrides supported by ReVIctory.
pub(super) const CATALOG: &[OverrideSpec] = &[
    // --- Display & Camera ---
    OverrideSpec {
        key: "VICTORY_WINDOW_MAX",
        default: "2560x1440",
        category: "Display & Camera",
        desc: "Cap windowed client size without changing the internal render target.",
        hints: &["1920x1080", "2560x1440"],
    },
    OverrideSpec {
        key: "VICTORY_FRAME_INTERVAL_MS",
        default: "16.667",
        category: "Display & Camera",
        desc: "Exact frame-pacing interval in milliseconds (0 = uncapped, 16.667 = 60 fps).",
        hints: &["0", "16.667", "8.333"],
    },
    OverrideSpec {
        key: "VICTORY_ULTRAWIDE",
        default: "1",
        category: "Display & Camera",
        desc: "Force Hor+ ultrawide aspect-ratio patch (0 or 1).",
        hints: &["0", "1"],
    },
    OverrideSpec {
        key: "VICTORY_BORDERLESS",
        default: "1",
        category: "Display & Camera",
        desc: "Launch in borderless fullscreen over the primary display.",
        hints: &["0", "1"],
    },
    OverrideSpec {
        key: "VICTORY_OUTPUT",
        default: "3440x1440",
        category: "Display & Camera",
        desc: "Explicit presentation resolution override (WxH or native).",
        hints: &["native", "2560x1440", "3440x1440"],
    },
    OverrideSpec {
        key: "VICTORY_HDR10",
        default: "auto",
        category: "Display & Camera",
        desc: "HDR10 output when Windows HDR is on for the monitor (auto/1), or never (0). Set by the HDR10 output switch.",
        hints: &["0", "auto"],
    },
    OverrideSpec {
        key: "VICTORY_HDR_MAX_NITS",
        default: "1000",
        category: "Display & Camera",
        desc: "HDR peak brightness the game tone-maps to, in nits (200-10000), in place of what the monitor reports.",
        hints: &["600", "1000", "1500"],
    },
    OverrideSpec {
        key: "VICTORY_HDR_PAPER_WHITE",
        default: "203",
        category: "Display & Camera",
        desc: "HDR brightness of SDR white (F1/F3 overlay, Series S UI, SDR tone mapping) in nits (80-500). Live in F1.",
        hints: &["150", "203", "300"],
    },
    OverrideSpec {
        key: "VICTORY_HDR_METADATA",
        default: "0",
        category: "Display & Camera",
        desc: "0 sends no HDR10 static metadata with the swap chain (default: the monitor's own peak as mastering/MaxCLL).",
        hints: &["0", "1"],
    },
    OverrideSpec {
        key: "VICTORY_HDR_PLANE_SPACE",
        default: "0",
        category: "Display & Camera",
        desc: "0 ignores the colour space the game declares per frame; a 10-bit picture is then HDR whenever HDR mode was granted.",
        hints: &["0", "1"],
    },
    // --- Graphics & Lighting ---
    OverrideSpec {
        key: "VICTORY_AMBIENT",
        default: "0.8",
        category: "Graphics & Lighting",
        desc: "Indirect lighting stand-in strength (0.0 disables, default 0.8).",
        hints: &["0.0", "0.8", "1.2"],
    },
    OverrideSpec {
        key: "VICTORY_AMBIENT_AIR",
        default: "2.5",
        category: "Graphics & Lighting",
        desc: "Indoor air scatter limit multiplier (0 keeps stock game haze).",
        hints: &["0", "2.5", "4.0"],
    },
    OverrideSpec {
        key: "VICTORY_REFLECT_STANDIN",
        default: "1.0",
        category: "Graphics & Lighting",
        desc: "Reflection stand-in strength for non-RT indoor surfaces.",
        hints: &["0", "1.0"],
    },
    OverrideSpec {
        key: "VICTORY_LOD_SCALE",
        default: "0.85",
        category: "Graphics & Lighting",
        desc: "Geometry and world LOD distance multiplier (lower = sharper distance).",
        hints: &["0.7", "0.85", "1.0"],
    },
    OverrideSpec {
        key: "VICTORY_SMALL_CULL",
        default: "1.35",
        category: "Graphics & Lighting",
        desc: "Small-object culling distance multiplier.",
        hints: &["1.0", "1.35", "1.75"],
    },
    OverrideSpec {
        key: "VICTORY_LOW_SHADOWS",
        default: "1024",
        category: "Graphics & Lighting",
        desc: "Pin the sun's shadow map to 512, 768, 1024, 1280, 1536 or 2048 px.",
        hints: &["512", "768", "1024", "1536"],
    },
    OverrideSpec {
        key: "VICTORY_SHADOW_CASCADES",
        default: "2",
        category: "Graphics & Lighting",
        desc: "Cascades the sun's shadow is drawn in: 1 to 3 (the title's 4).",
        hints: &["1", "2", "3"],
    },
    OverrideSpec {
        key: "VICTORY_SHADOW_DIST",
        default: "low",
        category: "Graphics & Lighting",
        desc: "Both shadow distances at their minimum (low; unset leaves the title's).",
        hints: &["low"],
    },
    OverrideSpec {
        key: "VICTORY_LOW_VOLUMETRIC",
        default: "1",
        category: "Graphics & Lighting",
        desc: "Volumetric/reflection map at 128 px and 7 mips (1 = on).",
        hints: &["1"],
    },
    OverrideSpec {
        key: "VICTORY_TREE_TESS",
        default: "0",
        category: "Graphics & Lighting",
        desc: "Disable tree tessellation (0/off = off, unset/1 = title default on).",
        hints: &["0", "1"],
    },
    OverrideSpec {
        key: "VICTORY_WORLD_DIST_SCALE",
        default: "0.75",
        category: "Graphics & Lighting",
        desc: "Scale the world LOD distances: 0.05 to 1.0 (the title's 1.0).",
        hints: &["0.5", "0.75", "1.0"],
    },
    OverrideSpec {
        key: "VICTORY_VIGNETTE",
        default: "0",
        category: "Graphics & Lighting",
        desc: "Toggle PostFX screen-edge vignette (0 = off, 1 = on).",
        hints: &["0", "1"],
    },
    OverrideSpec {
        key: "VICTORY_DOF",
        default: "0",
        category: "Graphics & Lighting",
        desc: "Toggle Depth of Field blur passes (0 = off, 1 = on).",
        hints: &["0", "1"],
    },
    OverrideSpec {
        key: "VICTORY_RT_PRESET",
        default: "nort",
        category: "Graphics & Lighting",
        desc: "Ray tracing shader preset override (e.g. nort).",
        hints: &["nort", "default"],
    },
    OverrideSpec {
        key: "VICTORY_HW_RT",
        default: "1",
        category: "Graphics & Lighting",
        desc: "Enable hardware DXR 1.1 ray tracing (native BLAS/TLAS + lifted RayQuery).",
        hints: &["0", "1"],
    },
    OverrideSpec {
        key: "VICTORY_BVH_BUILDER",
        default: "1",
        category: "Graphics & Lighting",
        desc: "Enable software ray-tracing BVH builder (fallback when VICTORY_HW_RT=0).",
        hints: &["0", "1"],
    },
    // --- Performance & GPU ---
    OverrideSpec {
        key: "VICTORY_THIN_THREADS",
        default: "auto",
        category: "Performance & GPU",
        desc: "Command-list translator thin worker thread count (default: CPUs - 2, 1-32).",
        hints: &["8", "12", "16", "24"],
    },
    OverrideSpec {
        key: "VICTORY_WIDE_THREADS",
        default: "8",
        category: "Performance & GPU",
        desc: "Wide parallel command translation worker count.",
        hints: &["4", "8", "10"],
    },
    OverrideSpec {
        key: "VICTORY_PIPELINE_WAIT_MS",
        default: "5",
        category: "Performance & GPU",
        desc: "Per-frame host pipeline wait budget in milliseconds.",
        hints: &["0", "5", "50"],
    },
    OverrideSpec {
        key: "VICTORY_SHADER_OPT",
        default: "255",
        category: "Performance & GPU",
        desc: "DXIL shader optimizer pass bitmask (0 disables passes).",
        hints: &["0", "255"],
    },
    OverrideSpec {
        key: "VICTORY_NATIVE_FP16",
        default: "1",
        category: "Performance & GPU",
        desc: "Use native FP16 arithmetic in translated shaders.",
        hints: &["0", "1"],
    },
    OverrideSpec {
        key: "VICTORY_RECOMP",
        default: "2",
        category: "Performance & GPU",
        desc: "Shader recompilation optimization tier (0, 1, or 2).",
        hints: &["0", "1", "2"],
    },
    OverrideSpec {
        key: "VICTORY_D3D12_ADAPTER",
        default: "",
        category: "Performance & GPU",
        desc: "Pin a specific DXGI GPU adapter substring on multi-GPU systems.",
        hints: &[],
    },
    OverrideSpec {
        key: "VICTORY_NVIDIA",
        default: "1",
        category: "Performance & GPU",
        desc: "Force NVIDIA compatibility mode on or off (0 or 1).",
        hints: &["0", "1"],
    },
    // --- Memory & Streaming ---
    OverrideSpec {
        key: "VICTORY_INPLACE",
        default: "1",
        category: "Memory & Streaming",
        desc: "In-place memory mode: 0 = off, 1 = windows, 2 = windows + buffers.",
        hints: &["0", "1", "2"],
    },
    OverrideSpec {
        key: "VICTORY_CARD_BUFFERS_MB",
        default: "1536",
        category: "Memory & Streaming",
        desc: "VRAM budget for resident GPU buffers in MiB.",
        hints: &["1024", "1536", "2048"],
    },
    OverrideSpec {
        key: "VICTORY_TITLE_STREAM_RING",
        default: "32",
        category: "Memory & Streaming",
        desc: "Streaming texture ring capacity for title asset jobs.",
        hints: &["16", "32", "64"],
    },
    OverrideSpec {
        key: "VICTORY_POOL_BLOCK_MB",
        default: "32",
        category: "Memory & Streaming",
        desc: "Texture pool allocation block granularity in MiB.",
        hints: &["16", "32", "64"],
    },
    // --- Gameplay & UI ---
    OverrideSpec {
        key: "VICTORY_SKIP_BINK",
        default: "intro",
        category: "Gameplay & UI",
        desc: "Skip Bink movies: intro (4K boot logo only), all, or 0.",
        hints: &["intro", "all", "0"],
    },
    OverrideSpec {
        key: "VICTORY_PROMPTS",
        default: "playstation",
        category: "Gameplay & UI",
        desc: "In-game button prompt icons (xbox, playstation, or keyboard).",
        hints: &["xbox", "playstation", "keyboard"],
    },
    OverrideSpec {
        key: "VICTORY_DS_TRIGGER_STRENGTH",
        default: "3",
        category: "Gameplay & UI",
        desc: "DualSense adaptive trigger strength at start: 0 off, 1 lightest to 8 strongest, 3 the game's own (also in F1; needs PlayStation controller features).",
        hints: &["3", "1", "2", "4", "5", "6", "7", "8", "0"],
    },
    OverrideSpec {
        key: "VICTORY_DS_TRIGGER_RUMBLE",
        default: "1",
        category: "Gameplay & UI",
        desc: "The game's trigger-motor rumble on a DualSense trigger without an adaptive effect (also in F1).",
        hints: &["0", "1"],
    },
    OverrideSpec {
        key: "VICTORY_RUMBLE_GAIN",
        default: "2",
        category: "Gameplay & UI",
        desc: "Controller rumble gain over HID (2 = full strength from half the game's level; 1 = as the game asks).",
        hints: &["1", "1.5", "2"],
    },
    OverrideSpec {
        key: "VICTORY_KBM_GTA",
        default: "1",
        category: "Gameplay & UI",
        desc: "GTA V PC-style keyboard & mouse bindings (F2 or ` toggles mouse look).",
        hints: &["0", "1"],
    },
    OverrideSpec {
        key: "VICTORY_MOUSE_CAMERA",
        default: "direct",
        category: "Gameplay & UI",
        desc: "Native 1:1 mouse camera (direct = raw deltas, 0 = right-stick smoothing).",
        hints: &["direct", "0"],
    },
    OverrideSpec {
        key: "VICTORY_MOUSE_CAMERA_SENS",
        default: "0.0015",
        category: "Gameplay & UI",
        desc: "Radians per raw mouse count for direct 1:1 mouse camera.",
        hints: &["0.001", "0.0015", "0.0025"],
    },
    OverrideSpec {
        key: "VICTORY_MOUSE_RAW",
        default: "1",
        category: "Gameplay & UI",
        desc: "Use unaccelerated Win32 Raw Input mouse counts (0 forces cursor deltas).",
        hints: &["0", "1"],
    },
    OverrideSpec {
        key: "VICTORY_MOUSE_SENS",
        default: "1.0",
        category: "Gameplay & UI",
        desc: "Stick-mode mouse-look sensitivity multiplier (used in wheels/menus).",
        hints: &["0.75", "1.0", "1.5"],
    },
    OverrideSpec {
        key: "VICTORY_MOUSE_INVERT_Y",
        default: "0",
        category: "Gameplay & UI",
        desc: "Invert vertical mouse look axis (0 = normal, 1 = inverted).",
        hints: &["0", "1"],
    },
    OverrideSpec {
        key: "VICTORY_KEYBOARD_DRIVING",
        default: "1",
        category: "Gameplay & UI",
        desc: "In cars/bikes/boats: W/S gas/brake, Shift/Ctrl lean, LMB/RMB shoulders.",
        hints: &["0", "1"],
    },
    OverrideSpec {
        key: "VICTORY_VEHICLE_AUTO_CENTER",
        default: "auto",
        category: "Gameplay & UI",
        desc: "Vehicle follow camera auto-centering: 0 = free, auto = 1.5s hold, 1 = stock.",
        hints: &["0", "auto", "1"],
    },
    OverrideSpec {
        key: "VICTORY_CHEATS",
        default: "1",
        category: "Gameplay & UI",
        desc: "Show the Cheats tab in the F1 in-game overlay menu.",
        hints: &["0", "1"],
    },
    OverrideSpec {
        key: "VICTORY_DEV_MODE",
        default: "1",
        category: "Gameplay & UI",
        desc: "Enable Dev & Live Tunables tabs in the F1 overlay menu.",
        hints: &["0", "1"],
    },
    OverrideSpec {
        key: "VICTORY_OVERLAY",
        default: "1",
        category: "Gameplay & UI",
        desc: "Enable or disable the in-game F1/F3 overlay completely.",
        hints: &["0", "1"],
    },
    OverrideSpec {
        key: "VICTORY_PHONE_YOUTUBE",
        default: "1",
        category: "Gameplay & UI",
        desc: "Enable custom WebView2 apps on the in-game 3D phone.",
        hints: &["0", "1"],
    },
    OverrideSpec {
        key: "VICTORY_DISCORD_PRESENCE",
        default: "0",
        category: "Gameplay & UI",
        desc: "Toggle Discord Rich Presence reporting (0 = off, 1 = on).",
        hints: &["0", "1"],
    },
    // --- Diagnostics ---
    OverrideSpec {
        key: "VICTORY_D3D12_DRED",
        default: "1",
        category: "Diagnostics",
        desc: "Enable D3D12 DRED breadcrumbs for GPU crash triage.",
        hints: &["0", "1"],
    },
    OverrideSpec {
        key: "VICTORY_PANEL_LOG",
        default: "1",
        category: "Diagnostics",
        desc: "Log slow-present frame hitch diagnostics (>150 ms) to the run log.",
        hints: &["0", "1"],
    },
];

/// Looks up metadata for a known `VICTORY_*` variable (case-insensitive).
pub(super) fn lookup(key: &str) -> Option<&'static OverrideSpec> {
    CATALOG.iter().find(|s| s.key.eq_ignore_ascii_case(key.trim()))
}

/// Parses `Choices::extra` (`KEY=VALUE; KEY2=VALUE2`) into an ordered list of
/// `(key, value)` pairs, deduplicating repeat keys (last value wins in place).
pub(super) fn parse_extra(text: &str) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    for piece in text.split(';') {
        let Some((k, v)) = piece.split_once('=') else {
            continue;
        };
        let k = k.trim();
        if k.is_empty() {
            continue;
        }
        let v = v.trim().to_owned();
        if let Some(existing) = out.iter_mut().find(|(ek, _)| ek.eq_ignore_ascii_case(k)) {
            existing.1 = v;
        } else {
            out.push((k.to_owned(), v));
        }
    }
    out
}

/// Serializes an ordered list of `(key, value)` overrides back into the
/// semicolon-separated `Choices::extra` format.
pub(super) fn format_extra(entries: &[(String, String)]) -> String {
    entries
        .iter()
        .filter(|(k, _)| !k.trim().is_empty())
        .map(|(k, v)| format!("{}={}", k.trim(), v.trim().replace([';', '\r', '\n'], " ")))
        .collect::<Vec<_>>()
        .join("; ")
}

/// Filters `CATALOG` by optional category index (`0` = All Categories) and
/// case-insensitive search substring against key, category, or description.
pub(super) fn filter_catalog(query: &str, category_idx: usize) -> Vec<&'static OverrideSpec> {
    let cat_filter = CATEGORIES.get(category_idx).copied().filter(|_| category_idx > 0);
    let q = query.trim().to_ascii_lowercase();
    CATALOG
        .iter()
        .filter(|spec| {
            if let Some(cat) = cat_filter
                && spec.category != cat
            {
                return false;
            }
            if q.is_empty() {
                return true;
            }
            spec.key.to_ascii_lowercase().contains(&q)
                || spec.desc.to_ascii_lowercase().contains(&q)
                || spec.category.to_ascii_lowercase().contains(&q)
        })
        .collect()
}

/// If `query` looks like a custom variable name (not already an exact catalog
/// match), returns the normalized uppercase `VICTORY_*` candidate.
pub(super) fn custom_candidate(query: &str) -> Option<String> {
    let raw: String = query
        .trim()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_')
        .map(|c| c.to_ascii_uppercase())
        .collect();
    if raw.len() < 3 {
        return None;
    }
    let normalized = if raw.starts_with("VICTORY_") {
        if raw.len() <= "VICTORY_".len() {
            return None;
        }
        raw
    } else {
        format!("VICTORY_{raw}")
    };
    if lookup(&normalized).is_some() {
        return None;
    }
    Some(normalized)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_and_format_extra_roundtrip_and_deduplicate() {
        let parsed = parse_extra("VICTORY_LOD_SCALE=0.75; VICTORY_VIGNETTE=0; victory_lod_scale=0.65; junk");
        assert_eq!(
            parsed,
            vec![
                ("VICTORY_LOD_SCALE".to_owned(), "0.65".to_owned()),
                ("VICTORY_VIGNETTE".to_owned(), "0".to_owned()),
            ]
        );
        assert_eq!(format_extra(&parsed), "VICTORY_LOD_SCALE=0.65; VICTORY_VIGNETTE=0");
        assert_eq!(format_extra(&[]), "");
    }

    #[test]
    fn filter_catalog_matches_category_and_query() {
        assert_eq!(filter_catalog("", 0).len(), CATALOG.len());
        let diag = filter_catalog("", 6);
        assert!(!diag.is_empty());
        assert!(diag.iter().all(|s| s.category == "Diagnostics"));
        let lod = filter_catalog("lod", 0);
        assert!(lod.iter().any(|s| s.key == "VICTORY_LOD_SCALE"));
    }

    #[test]
    fn catalog_carries_the_rage9_switches() {
        let keys = [
            "VICTORY_SMALL_CULL",
            "VICTORY_LOW_SHADOWS",
            "VICTORY_SHADOW_CASCADES",
            "VICTORY_SHADOW_DIST",
            "VICTORY_LOW_VOLUMETRIC",
            "VICTORY_TREE_TESS",
            "VICTORY_WORLD_DIST_SCALE",
        ];
        for key in keys {
            let spec = lookup(key).unwrap_or_else(|| panic!("{key} is not offered"));
            assert_eq!(spec.category, "Graphics & Lighting", "{key}");
            assert!(!spec.desc.is_empty(), "{key}");
        }
        // The editor's text carries them into the run as they are typed.
        let text = "VICTORY_SMALL_CULL=1.35; VICTORY_LOW_SHADOWS=1024; \
                    VICTORY_SHADOW_CASCADES=2; VICTORY_SHADOW_DIST=low; \
                    VICTORY_LOW_VOLUMETRIC=1; VICTORY_TREE_TESS=1; \
                    VICTORY_WORLD_DIST_SCALE=0.75";
        let parsed = parse_extra(text);
        assert_eq!(parsed.len(), keys.len(), "{parsed:?}");
        assert_eq!(format_extra(&parsed), text);
        // And the picker finds them by their names.
        let found = filter_catalog("shadow", 0);
        assert!(found.iter().any(|s| s.key == "VICTORY_LOW_SHADOWS"));
        assert!(found.iter().any(|s| s.key == "VICTORY_SHADOW_CASCADES"));
    }

    #[test]
    fn custom_candidate_normalizes_and_skips_known_keys() {
        assert_eq!(custom_candidate("my_flag"), Some("VICTORY_MY_FLAG".to_owned()));
        assert_eq!(custom_candidate("victory_custom_1"), Some("VICTORY_CUSTOM_1".to_owned()));
        assert_eq!(custom_candidate("VICTORY_VIGNETTE"), None);
        assert_eq!(custom_candidate("vignette"), None);
        assert_eq!(custom_candidate("ab"), None);
        assert_eq!(custom_candidate("VICTORY_"), None);
    }
}
