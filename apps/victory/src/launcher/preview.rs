//! The text of the launch preview: the title build, the save profile, the
//! renderer choices, and the exact `VICTORY_*` environment the next start
//! gets. Built from the same [`Choices`] the start uses, so what is shown is
//! what will run.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::io::Read;

use victory_hle::profiles;

use super::choices::{CAPS, Choices, PROFILES, THREAD_PROFILES, logical_cpus};
use super::overrides;

/// What the chosen executable is: its identity (BLAKE3, which is what
/// [`victory_game::KNOWN_BUILDS`] is keyed by) and its file facts.
pub(super) struct BuildInfo {
    pub path: String,
    pub bytes: Option<u64>,
    /// `YYYY-MM-DD HH:MM UTC`, when the platform gives a modification time.
    pub modified: Option<String>,
    pub blake3: Option<String>,
    pub label: Option<&'static str>,
}

/// Reads the executable's metadata and hashes it. A missing file leaves the
/// build fields empty rather than failing: the preview still shows what would
/// be launched.
pub(super) fn build_info(exe: &str) -> BuildInfo {
    let path = exe.trim().to_owned();
    let meta = std::fs::metadata(&path).ok();
    let bytes = meta.as_ref().map(std::fs::Metadata::len);
    let modified = meta
        .as_ref()
        .and_then(|m| m.modified().ok())
        .map(format_time);
    let blake3 = hash_file(&path);
    let label = blake3.as_deref().and_then(victory_game::identify).map(|b| b.label);
    BuildInfo {
        path,
        bytes,
        modified,
        blake3,
        label,
    }
}

fn hash_file(path: &str) -> Option<String> {
    if path.is_empty() {
        return None;
    }
    let mut file = std::fs::File::open(path).ok()?;
    let mut hasher = blake3::Hasher::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = file.read(&mut buf).ok()?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Some(hasher.finalize().to_hex().to_string())
}

fn format_time(time: std::time::SystemTime) -> String {
    let secs = time
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    civil(secs)
}

/// Seconds since the epoch as `YYYY-MM-DD HH:MM UTC` (Howard Hinnant's
/// `civil_from_days`, so no date dependency is needed).
fn civil(secs: u64) -> String {
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let (hour, minute) = (rem / 3_600, (rem % 3_600) / 60);
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let year = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if month <= 2 { year + 1 } else { year };
    format!("{year:04}-{month:02}-{day:02} {hour:02}:{minute:02} UTC")
}

fn mib(bytes: u64) -> f64 {
    bytes as f64 / (1024.0 * 1024.0)
}

/// The preview text. `env` is the map [`super::job_env`] builds for a play
/// job (only `VICTORY_*` entries are shown); `error` is why it could not be
/// built, when that happened.
pub(super) fn render(
    c: &Choices,
    build: &BuildInfo,
    profile: Option<&profiles::ProfileInfo>,
    env: &BTreeMap<String, (String, String)>,
    error: Option<&str>,
) -> String {
    let mut out = String::new();
    out.push_str("ReVIctory launch preview\n");
    out.push_str("========================\n\n");

    out.push_str("BUILD\n");
    if build.path.is_empty() {
        out.push_str("  Executable : (none chosen)\n");
    } else {
        let _ = writeln!(out, "  Executable : {}", build.path);
        match (build.bytes, build.modified.as_deref()) {
            (Some(bytes), Some(modified)) => {
                let _ = writeln!(out, "  File       : {:.1} MB, modified {modified}", mib(bytes));
            }
            (Some(bytes), None) => {
                let _ = writeln!(out, "  File       : {:.1} MB", mib(bytes));
            }
            _ => out.push_str("  File       : not readable\n"),
        }
    }
    match (&build.blake3, build.label) {
        (Some(hash), Some(label)) => {
            let _ = writeln!(out, "  BLAKE3     : {hash}");
            let _ = writeln!(out, "  Known build: {label}");
        }
        (Some(hash), None) => {
            let _ = writeln!(out, "  BLAKE3     : {hash}");
            out.push_str("  Known build: unrecognised (not in this build's KNOWN_BUILDS)\n");
        }
        (None, _) => out.push_str("  BLAKE3     : (file not readable)\n"),
    }
    out.push('\n');

    out.push_str("PROFILE\n");
    let name = profiles::display_name(&c.save_profile);
    let _ = writeln!(
        out,
        "  Save profile : {name} (gamertag {})",
        profiles::gamertag_for(&c.save_profile)
    );
    if let Some(profile) = profile {
        let _ = writeln!(
            out,
            "  Saves        : {:.1} MB, {} files",
            mib(profile.bytes),
            profile.files
        );
    }
    let upscaler = PROFILES.get(c.fsr).map_or("Game's own upscaler", |p| p.1);
    let version = if c.fsr4 { "FSR 4" } else { "FSR 3.1" };
    let _ = writeln!(out, "  Upscaler     : {upscaler} ({version})");
    let workers = THREAD_PROFILES.get(c.threads).map_or("Auto", |t| t.1);
    let _ = writeln!(
        out,
        "  Workers      : {workers} ({} logical CPUs)",
        logical_cpus()
    );
    out.push('\n');

    out.push_str("RENDERER\n");
    let target = if c.series_s {
        "Xbox Series S"
    } else {
        "Xbox Series X"
    };
    let _ = writeln!(out, "  Target       : {target}");
    out.push_str("  API          : Direct3D 12\n");
    let adapter = c.adapter.trim();
    let _ = writeln!(
        out,
        "  Adapter      : {}",
        if adapter.is_empty() { "Auto (preferred)" } else { adapter }
    );
    let preset = if c.safe() {
        "Safe mode"
    } else if c.fast {
        "Fast renderer (recommended)"
    } else {
        "Defaults"
    };
    let mut extras = Vec::new();
    if c.stream {
        extras.push("streaming limits");
    }
    if c.soft {
        extras.push("soft page table");
    }
    if c.gpu_opt {
        extras.push("GPU optimizations");
    }
    let _ = writeln!(
        out,
        "  Preset       : {preset}{}",
        if extras.is_empty() {
            String::new()
        } else {
            format!(" + {}", extras.join(", "))
        }
    );
    let (width, height) = c.effective_output();
    let cap = CAPS
        .iter()
        .find(|(value, _)| *value == c.cap)
        .map_or(c.cap.as_str(), |(_, label)| label);
    let _ = writeln!(
        out,
        "  Output       : {width}\u{00d7}{height} \u{00b7} {cap}{}",
        if c.ultrawide { " \u{00b7} ultrawide Hor+" } else { "" }
    );
    let upscaling = if c.fsr == 0 {
        "Game's own upscaler".to_owned()
    } else if c.nvidia && c.dlss {
        "DLSS".to_owned()
    } else {
        format!("AMD FSR \u{00b7} {}", PROFILES[c.fsr].1)
    };
    let _ = writeln!(out, "  Upscaling    : {upscaling}");
    let frame_gen = if c.framegen {
        if c.nvidia && c.dlss_fg >= 2 {
            format!("DLSS frame generation {}x", c.dlss_fg.clamp(2, 6))
        } else {
            "FSR frame generation".to_owned()
        }
    } else {
        "off".to_owned()
    };
    let _ = writeln!(out, "  Frame gen    : {frame_gen}");
    let _ = writeln!(
        out,
        "  Ray tracing  : {}",
        if c.ray_tracing { "on" } else { "off" }
    );
    let _ = writeln!(
        out,
        "  HDR10        : {}",
        if c.hdr {
            "auto (when Windows HDR is on)"
        } else {
            "off"
        }
    );
    out.push('\n');

    let custom = overrides::parse_extra(&c.extra);
    let keys: Vec<&String> = env
        .keys()
        .filter(|key| key.starts_with("VICTORY_"))
        .collect();
    let _ = writeln!(out, "SETTINGS ({} VICTORY_* variables)", keys.len());
    for key in keys {
        if let Some((name, value)) = env.get(key) {
            let _ = writeln!(out, "  {name}={value}");
        }
    }
    let _ = writeln!(out, "\nCUSTOM OVERRIDES ({})", custom.len());
    for (key, value) in &custom {
        let _ = writeln!(out, "  {key}={value}");
    }
    if let Some(error) = error {
        let _ = writeln!(out, "\nENVIRONMENT ERROR\n  {error}");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build() -> BuildInfo {
        BuildInfo {
            path: r"C:\games\VI\game_scarlett_master.exe".into(),
            bytes: Some(300 * 1024 * 1024),
            modified: Some("2026-11-04 12:31 UTC".into()),
            blake3: Some("0f".repeat(32)),
            label: Some("1.0.2.1 retail"),
        }
    }

    fn env(pairs: &[(&str, &str)]) -> BTreeMap<String, (String, String)> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), (k.to_string(), v.to_string())))
            .collect()
    }

    #[test]
    fn every_section_names_its_values() {
        let mut c = Choices::default();
        c.fast = true;
        c.save_profile = "Story".into();
        let profile = profiles::ProfileInfo {
            name: "Story".into(),
            gamertag: "Story".into(),
            is_default: false,
            saves_dir: "C:\\saves".into(),
            bytes: 12 * 1024 * 1024,
            files: 8,
            modified_secs: None,
        };
        let text = render(
            &c,
            &build(),
            Some(&profile),
            &env(&[("VICTORY_FAST", "1"), ("VICTORY_FRAME_INTERVAL_MS", "33.333")]),
            None,
        );
        for section in ["BUILD", "PROFILE", "RENDERER", "SETTINGS", "CUSTOM OVERRIDES"] {
            assert!(text.contains(section), "missing {section} in:\n{text}");
        }
        assert!(text.contains("1.0.2.1 retail"), "{text}");
        assert!(text.contains("game_scarlett_master.exe"), "{text}");
        assert!(text.contains("Save profile : Story"), "{text}");
        assert!(text.contains("12.0 MB, 8 files"), "{text}");
        assert!(text.contains("VICTORY_FRAME_INTERVAL_MS=33.333"), "{text}");
    }

    #[test]
    fn settings_are_sorted_and_include_custom_overrides() {
        let mut c = Choices::default();
        c.extra = "VICTORY_VIGNETTE=0;VICTORY_LOD_SCALE=0.75".into();
        let text = render(
            &c,
            &build(),
            None,
            &env(&[("VICTORY_ZED", "1"), ("VICTORY_ALPHA", "2")]),
            None,
        );
        let alpha = text.find("VICTORY_ALPHA=2").expect("alpha row");
        let zed = text.find("VICTORY_ZED=1").expect("zed row");
        assert!(alpha < zed, "settings must be sorted:\n{text}");
        assert!(text.contains("CUSTOM OVERRIDES (2)"), "{text}");
        assert!(text.contains("VICTORY_VIGNETTE=0"), "{text}");
    }

    #[test]
    fn an_unreadable_build_is_still_previewed() {
        let missing = build_info(r"C:\definitely\not\here\game.exe");
        assert!(missing.blake3.is_none());
        assert!(missing.label.is_none());
        let text = render(&Choices::default(), &missing, None, &env(&[]), Some("no game dir"));
        assert!(text.contains("file not readable"), "{text}");
        assert!(text.contains("ENVIRONMENT ERROR"), "{text}");
    }

    #[test]
    fn the_build_hash_is_the_known_build_key() {
        let dir = std::env::temp_dir().join(format!("victory-preview-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("game.exe");
        std::fs::write(&exe, b"not really a game").unwrap();
        let info = build_info(&exe.to_string_lossy());
        let expected = blake3::hash(b"not really a game").to_hex().to_string();
        assert_eq!(info.blake3.as_deref(), Some(expected.as_str()));
        assert_eq!(info.bytes, Some(b"not really a game".len() as u64));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_epoch_formats_as_a_utc_date() {
        assert_eq!(civil(0), "1970-01-01 00:00 UTC");
        assert_eq!(civil(1_767_225_600), "2026-01-01 00:00 UTC");
    }
}
