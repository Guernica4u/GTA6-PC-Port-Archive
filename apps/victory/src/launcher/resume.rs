//! Quick resume: the scenario of the last launcher run, kept so that the
//! launcher and `victory resume` can start the same run again in one action.
//!
//! It resumes the launcher's *run state* - the game executable, the save
//! profile, the display mode, the upscaler/frame-generation choices and the
//! launch overrides - and the cache files the run was validated against. It
//! never resumes the title's in-memory world: the game performs its own
//! normal boot and loads the same profile/save. See `README.md`,
//! "Quick resume", for the boundary and the file format.
//!
//! The record is `<launcher folder>\resume.txt` (`%LOCALAPPDATA%\revictory`),
//! written when the launcher **spawns** a run (its child process exists) and
//! by `victory resume` when it spawns the resumed run. A record therefore means
//! "spawned", not "successfully started": it is written immediately after the
//! child exists, so a title that dies during boot still leaves the record (and
//! replaces an older one) of the run that was attempted. It is versioned: a
//! record of another version is refused with a reason, never guessed at. The
//! switch `VICTORY_QUICK_RESUME=0` (`off`/`false`/`no` too) turns the record and
//! the resume off; it is on by default.
//!
//! The record logic here is pure (text in, text out; files and the clock are
//! passed in), so it is tested without a launcher window or a game.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use victory_hle::profiles;
use victory_shader::emit::host::GpuVendor;

use super::choices::{self, Choices};

/// The record format version this build reads and writes.
pub(super) const VERSION: u32 = 1;
/// The record's file name in the launcher's folder.
pub(super) const FILE: &str = "resume.txt";
/// Distinguishes the temporary files of concurrent [`save`] calls in one
/// process (the writer's process id distinguishes processes).
static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);
/// `VICTORY_QUICK_RESUME`: quick resume is on unless this is `0`/`off`.
pub(super) const SWITCH: &str = "VICTORY_QUICK_RESUME";
/// Section holding [`Choices::own`] (the launcher's `launcher.txt` side).
const SECTION_LAUNCHER: &str = "[launcher]";
/// Section holding [`Choices::menu`] (the in-game menu's `overlay.txt` side).
const SECTION_MENU: &str = "[menu]";

/// Whether quick resume is on: on by default, off with
/// `VICTORY_QUICK_RESUME=0` (`off`/`false`/`no` too; any other value is on).
pub(super) fn enabled(raw: Option<&str>) -> bool {
    let value = raw.map(str::trim).map(str::to_ascii_lowercase);
    !matches!(value.as_deref(), Some("0" | "off" | "false" | "no"))
}

/// [`enabled`] for this process.
pub(super) fn enabled_now() -> bool {
    let raw = std::env::var_os(SWITCH).map(|value| value.to_string_lossy().into_owned());
    enabled(raw.as_deref())
}

/// The current time as a Unix timestamp (0 when the clock is before 1970).
pub(super) fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

/// The translated-shader stamp and the warm-pipeline manifest on disk: what a
/// launch was validated against (`warm --check`'s `CACHE_STATUS` reads the
/// same two files).
///
/// * `last-build.txt` in `<cache>\shaders` holds `<translation key> <count>`
///   (`warm::check_status`).
/// * `warm-done.txt` in `<cache>\pipelines` holds one line per warmed pipeline:
///   `<fingerprint>[/kept] <pipeline key>` (`warm.rs`). Only its first field
///   is needed: the fingerprint lines the record was made under.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct CacheManifest {
    /// The translator key the cached shaders were built with; empty when the
    /// shader cache holds no build stamp.
    pub shader_build: String,
    /// The shader count written beside it (informational).
    pub shader_count: String,
    /// The first field of every `warm-done.txt` line, sorted and deduplicated.
    pub warm_heads: Vec<String>,
    /// The first field of the newest `warm-done.txt` line.
    pub warm_last: String,
}

impl CacheManifest {
    /// Reads the manifest under `<shaders>`/`<pipelines>`; missing files are
    /// an empty manifest (nothing warmed yet), not an error.
    pub(super) fn read(shaders: &Path, pipelines: &Path) -> Self {
        let stamp = std::fs::read_to_string(shaders.join("last-build.txt")).unwrap_or_default();
        let mut fields = stamp.split_whitespace();
        let shader_build = fields.next().unwrap_or_default().to_owned();
        let shader_count = fields.next().unwrap_or_default().to_owned();
        let done = std::fs::read_to_string(pipelines.join("warm-done.txt")).unwrap_or_default();
        let mut heads = std::collections::BTreeSet::new();
        for head in done
            .lines()
            .filter_map(|line| line.split_whitespace().next())
        {
            heads.insert(head.to_owned());
        }
        let warm_last = done
            .lines()
            .rev()
            .find_map(|line| line.split_whitespace().next())
            .unwrap_or_default()
            .to_owned();
        Self {
            shader_build,
            shader_count,
            warm_heads: heads.into_iter().collect(),
            warm_last,
        }
    }
}

/// The part of [`CacheManifest`] a record keeps: refs to the cache files the
/// run was validated against, not the cache itself.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct CacheRefs {
    pub shader_build: String,
    pub shader_count: String,
    pub warm_head: String,
}

impl CacheRefs {
    /// The refs of a manifest.
    pub(super) fn of(manifest: &CacheManifest) -> Self {
        Self {
            shader_build: manifest.shader_build.clone(),
            shader_count: manifest.shader_count.clone(),
            warm_head: manifest.warm_last.clone(),
        }
    }

    /// Whether the cache files recorded are still the ones on disk.
    pub(super) fn check(&self, now: &CacheManifest) -> CacheCheck {
        if self.shader_build.is_empty() && self.warm_head.is_empty() {
            return CacheCheck::Unrecorded;
        }
        if !self.shader_build.is_empty() && now.shader_build != self.shader_build {
            return CacheCheck::Changed(format!(
                "the translated shaders were rebuilt since (the record was made with build {} and the cache now holds {})",
                self.shader_build,
                if now.shader_build.is_empty() {
                    "none"
                } else {
                    &now.shader_build
                }
            ));
        }
        if !self.warm_head.is_empty() && !now.warm_heads.iter().any(|head| head == &self.warm_head)
        {
            return CacheCheck::Changed(
                "the warm pipeline manifest the run was made with is gone (a cache clear or another build's warm replaced it)"
                    .to_owned(),
            );
        }
        CacheCheck::Matches
    }
}

/// What a resume's cache check found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum CacheCheck {
    /// The recorded cache files are still on disk, unchanged.
    Matches,
    /// The cache changed since the record was made: nothing is lost, but the
    /// launch translates/warms before it starts (the normal launch path).
    Changed(String),
    /// The record carries no cache refs (the cache was empty when it was
    /// written, or it came from a build that did not record them).
    Unrecorded,
}

impl CacheCheck {
    /// One line for the launcher status bar / `victory resume` output.
    pub(super) fn line(&self) -> String {
        match self {
            Self::Matches => "the recorded shader and pipeline cache is still there".to_owned(),
            Self::Changed(why) => {
                format!("{why} - it is translated/warmed again before the game starts")
            }
            Self::Unrecorded => "no cache state was recorded with the run".to_owned(),
        }
    }
}

/// One launcher run, as it can be started again.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Record {
    pub version: u32,
    pub saved_unix: u64,
    /// The title executable the run used.
    pub game: String,
    /// The save profile (`""` = the built-in Default profile).
    pub profile: String,
    pub cache: CacheRefs,
    /// The launcher's settings as the run had them (both files' sides).
    pub choices: Choices,
}

/// Why a record cannot be used.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Why {
    /// `VICTORY_QUICK_RESUME=0`.
    Disabled,
    /// No `resume.txt` yet: no launcher run has started on this PC.
    Missing,
    /// The file is not the record this build writes.
    Corrupt(String),
    /// A record of another format version (`0` when it has no version line).
    UnsupportedVersion(u32),
    /// The recorded title executable is gone.
    MissingGame(String),
}

impl std::fmt::Display for Why {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Disabled => write!(f, "quick resume is off ({SWITCH}=0)"),
            Self::Missing => write!(f, "there is no previous launcher run to resume yet"),
            Self::Corrupt(reason) => write!(f, "the resume record cannot be read: {reason}"),
            Self::UnsupportedVersion(0) => write!(
                f,
                "the resume record has no version line: it was written by an older build"
            ),
            Self::UnsupportedVersion(version) => write!(
                f,
                "the resume record was written by another build (format version {version}; this build reads {VERSION})"
            ),
            Self::MissingGame(game) if game.trim().is_empty() => {
                write!(f, "the resume record names no game executable")
            }
            Self::MissingGame(game) => write!(
                f,
                "the game executable the run used is gone ({game}); locate it again and the next run records the new path"
            ),
        }
    }
}

impl std::error::Error for Why {}

impl Record {
    /// The record of `c` as a run with `cache` under it started at `saved_unix`.
    pub(super) fn of(c: &Choices, cache: &CacheManifest, saved_unix: u64) -> Self {
        Self {
            version: VERSION,
            saved_unix,
            game: c.exe.clone(),
            profile: c.save_profile.clone(),
            cache: CacheRefs::of(cache),
            choices: c.clone(),
        }
    }

    /// The record's `key=value` text (see the module docs for its shape).
    pub(super) fn text(&self) -> String {
        let line = |key: &str, value: &str| format!("{key}={}\n", value.replace(['\r', '\n'], " "));
        let mut out = String::new();
        out.push_str(&line("version", &self.version.to_string()));
        out.push_str(&line("saved_unix", &self.saved_unix.to_string()));
        out.push_str(&line("game", &self.game));
        out.push_str(&line("profile", &self.profile));
        out.push_str(&line("cache_shader_build", &self.cache.shader_build));
        out.push_str(&line("cache_shader_count", &self.cache.shader_count));
        out.push_str(&line("cache_warm_head", &self.cache.warm_head));
        out.push_str(SECTION_LAUNCHER);
        out.push('\n');
        out.push_str(&self.choices.own());
        out.push_str(SECTION_MENU);
        out.push('\n');
        out.push_str(&self.choices.menu(""));
        out
    }

    /// Reads the record back; a text of another version or of no known shape
    /// is a [`Why`], never a guess.
    pub(super) fn parse(text: &str) -> Result<Self, Why> {
        let mut header: BTreeMap<String, String> = BTreeMap::new();
        let (mut own, mut menu) = (String::new(), String::new());
        let mut section = 0u8;
        let mut saw_launcher = false;
        for (number, raw) in text.lines().enumerate() {
            let line = raw.strip_suffix('\r').unwrap_or(raw);
            match line.trim() {
                "" => continue,
                SECTION_LAUNCHER => {
                    section = 1;
                    saw_launcher = true;
                    continue;
                }
                SECTION_MENU => {
                    section = 2;
                    continue;
                }
                _ => {}
            }
            match section {
                0 => {
                    let Some((key, value)) = line.split_once('=') else {
                        return Err(Why::Corrupt(format!(
                            "line {} is not a `key=value` line",
                            number + 1
                        )));
                    };
                    header.insert(key.trim().to_owned(), value.trim().to_owned());
                }
                1 => {
                    own.push_str(line);
                    own.push('\n');
                }
                _ => {
                    menu.push_str(line);
                    menu.push('\n');
                }
            }
        }
        if !saw_launcher {
            return Err(Why::Corrupt(format!(
                "it has no {SECTION_LAUNCHER} section"
            )));
        }
        let Some(version) = header.get("version") else {
            return Err(Why::UnsupportedVersion(0));
        };
        let version: u32 = version
            .parse()
            .map_err(|_| Why::Corrupt(format!("version `{version}` is not a number")))?;
        if version != VERSION {
            return Err(Why::UnsupportedVersion(version));
        }
        let mut choices = Choices::read_for(&own, &menu, None);
        // The header's two core fields win over the choices section: they are
        // what validation checks, and a hand-edited record keeps them together.
        let game = header
            .get("game")
            .filter(|game| !game.trim().is_empty())
            .cloned();
        let profile = header.get("profile").cloned();
        if let Some(game) = game {
            choices.exe = game;
        }
        if let Some(profile) = profile {
            choices.save_profile = profile;
        }
        let field = |key: &str| header.get(key).cloned().unwrap_or_default();
        Ok(Self {
            version,
            saved_unix: field("saved_unix").parse().unwrap_or(0),
            game: choices.exe.clone(),
            profile: choices.save_profile.clone(),
            cache: CacheRefs {
                shader_build: field("cache_shader_build"),
                shader_count: field("cache_shader_count"),
                warm_head: field("cache_warm_head"),
            },
            choices,
        })
    }

    /// Whether the recorded title executable is still a file.
    pub(super) fn game_exists(&self) -> bool {
        !self.game.trim().is_empty() && Path::new(self.game.trim()).is_file()
    }

    /// The record's run state: the settings it saved, re-read through
    /// [`Choices::read_for`] (`vendor`: the current GPU's, which decides
    /// NVIDIA compatibility mode as a normal launch decides it; `None`
    /// restores the recorded value exactly).
    pub(super) fn apply(&self, vendor: Option<GpuVendor>) -> Choices {
        let mut c = Choices::read_for(&self.choices.own(), &self.choices.menu(""), vendor);
        c.exe = self.game.clone();
        c.save_profile = self.profile.clone();
        c
    }

    /// A one-line description for the status bar / CLI output.
    pub(super) fn summary(&self, now_unix: u64) -> String {
        let c = &self.choices;
        let console = if c.series_s { "Series S" } else { "Series X" };
        let output = if c.output.trim().is_empty() {
            "3840\u{00d7}2160".to_owned()
        } else {
            c.output.trim().to_owned()
        };
        let overrides = choices::extra(&c.extra).len();
        format!(
            "last run {} \u{00b7} {console} \u{00b7} {output} \u{00b7} {} \u{00b7} {} profile \u{00b7} {overrides} override{}",
            age_text(self.saved_unix, now_unix),
            upscaler_label(c),
            profiles::display_name(&self.profile),
            if overrides == 1 { "" } else { "s" }
        )
    }
}

/// `2 h ago`, `just now`: how old a record is.
fn age_text(saved_unix: u64, now_unix: u64) -> String {
    if saved_unix == 0 {
        return "at an unknown time".to_owned();
    }
    let secs = now_unix.saturating_sub(saved_unix);
    match secs {
        0..=59 => "just now".to_owned(),
        60..=3599 => format!("{} min ago", secs / 60),
        3600..=86_399 => format!("{} h ago", secs / 3600),
        _ => format!("{} days ago", secs / 86_400),
    }
}

/// `FSR 4 quality + FG 2x`, `game's own upscaler`.
fn upscaler_label(c: &Choices) -> String {
    if c.fsr == 0 {
        return "game's own upscaler".to_owned();
    }
    let engine = if c.dlss {
        "DLSS"
    } else if c.fsr4 {
        "FSR 4"
    } else {
        "FSR 3.1"
    };
    let tier = choices::PROFILES
        .get(c.fsr)
        .map_or("upscaler", |(key, _)| *key);
    let framegen = if c.framegen {
        if c.dlss_fg >= 2 {
            format!(" + FG {}x", c.dlss_fg)
        } else if c.framegen_3 {
            " + FG 3.1".to_owned()
        } else {
            " + FG".to_owned()
        }
    } else {
        String::new()
    };
    format!("{engine} {tier}{framegen}")
}

/// Reads `path`; `Missing` when there is no record there yet.
pub(super) fn load(path: &Path) -> Result<Record, Why> {
    match std::fs::read_to_string(path) {
        Ok(text) => Record::parse(&text),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Err(Why::Missing),
        Err(e) => Err(Why::Corrupt(format!("it cannot be opened ({e})"))),
    }
}

/// Writes `record` to `path` through a unique temporary file in the same
/// folder, then replaces `path` with it, so a crash halfway cannot leave a half
/// record a later resume would read, and two writers (the launcher and
/// `victory resume`, or two resumes) never share a temporary file: the last
/// complete record wins and every reader sees a whole one.
pub(super) fn save(path: &Path, record: &Record) -> std::io::Result<()> {
    let dir = path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(dir)?;
    let temporary = dir.join(format!(
        ".{FILE}.{}.{}.tmp",
        std::process::id(),
        TEMP_SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    if let Err(e) = std::fs::write(&temporary, record.text()) {
        let _ = std::fs::remove_file(&temporary);
        return Err(e);
    }
    // `rename` replaces an existing `path` (MoveFileExW with
    // MOVEFILE_REPLACE_EXISTING): a reader sees the old record or the new one.
    if let Err(e) = std::fs::rename(&temporary, path) {
        let _ = std::fs::remove_file(&temporary);
        return Err(e);
    }
    Ok(())
}

/// The record path in `folder`.
pub(super) fn path_in(folder: &Path) -> PathBuf {
    folder.join(FILE)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A run's settings, as the launcher's window can leave them: NVIDIA mode
    /// with DLSS frame generation, an ultrawide output, overrides, a profile.
    fn choices() -> Choices {
        Choices {
            exe: r"C:\Games\GTA VI\game_scarlett_master.exe".into(),
            fsr: 2,
            fsr4: false,
            dlss: true,
            framegen: true,
            framegen_3: true,
            dlss_fg: 3,
            cap: "16.667".into(),
            output: "3440x1440".into(),
            ultrawide: true,
            series_s: false,
            borderless: true,
            hdr: false,
            hdr_peak: 4,
            ray_tracing: true,
            pc_quality: false,
            performance_mode: false,
            fast: true,
            stream: false,
            soft: true,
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
            extra: "VICTORY_A=1; VICTORY_B=2".into(),
        }
    }

    fn manifest() -> CacheManifest {
        CacheManifest {
            shader_build: "0123456789abcdef".to_owned(),
            shader_count: "15000".to_owned(),
            warm_heads: vec!["4e5f6a7b8c9d0e1f/kept".to_owned()],
            warm_last: "4e5f6a7b8c9d0e1f/kept".to_owned(),
        }
    }

    fn record() -> Record {
        Record::of(&choices(), &manifest(), 1_700_000_000)
    }

    #[test]
    fn a_record_round_trips_through_its_text() {
        let record = record();
        let text = record.text();
        // The version line comes first, and the two sections hold the settings.
        assert!(text.starts_with("version=1\n"), "{text}");
        assert!(text.contains("\n[launcher]\n"));
        assert!(text.contains("\n[menu]\nfsr_profile="));
        assert!(text.contains("game=C:\\Games\\GTA VI\\game_scarlett_master.exe\n"));
        let read = Record::parse(&text).expect("the record reads back");
        assert_eq!(read, record);
        // The same run as text is the whole state: game, profile, every choice.
        assert_eq!(read.apply(None), record.choices);
        assert_eq!(read.game, record.choices.exe);
        assert_eq!(read.profile, "Testing");
        assert_eq!(
            read.choices.extra, "VICTORY_A=1; VICTORY_B=2",
            "overrides are kept"
        );
    }

    #[test]
    fn unknown_header_keys_are_left_to_their_own_builds() {
        // A newer build may add keys: this one reads what it knows and ignores
        // the rest instead of calling the record corrupt.
        let text = record()
            .text()
            .replace("version=1\n", "version=1\nfuture_key=42\n");
        let read = Record::parse(&text).expect("unknown keys are ignored");
        assert_eq!(read.apply(None), record().choices);
    }

    #[test]
    fn records_of_other_versions_are_refused_with_a_reason() {
        let older = record().text().replacen("version=1", "version=0", 1);
        assert_eq!(Record::parse(&older), Err(Why::UnsupportedVersion(0)));
        let newer = record().text().replacen("version=1", "version=2", 1);
        assert_eq!(Record::parse(&newer), Err(Why::UnsupportedVersion(2)));
        assert!(
            Why::UnsupportedVersion(2)
                .to_string()
                .contains("format version 2")
        );
        assert!(
            Why::UnsupportedVersion(0)
                .to_string()
                .contains("older build")
        );
        // A record from before versioning (no version line) is the older kind.
        let unversioned = record().text().replace("version=1\n", "");
        assert_eq!(Record::parse(&unversioned), Err(Why::UnsupportedVersion(0)));
    }

    #[test]
    fn corrupt_records_are_refused_not_guessed() {
        for text in [
            "",
            "version=1\n",
            "version=1\ngame=x\n",
            "version=1\nno equals sign\n[launcher]\nexe=x\n",
            "version=x\n[launcher]\nexe=x\n",
            "version=1\n[menu]\n",
        ] {
            let why = Record::parse(text).expect_err(&format!("{text:?} is not a record"));
            assert!(
                matches!(why, Why::Corrupt(_) | Why::UnsupportedVersion(_)),
                "{text:?}: {why:?}"
            );
        }
        // A truncated record (the launcher's own atomic write, cut short by a
        // killed process) is refused, not half-applied: the settings section
        // is missing.
        let text = record().text();
        let cut = &text[..text.find(SECTION_LAUNCHER).unwrap()];
        assert!(matches!(Record::parse(cut), Err(Why::Corrupt(_))));
    }

    #[test]
    fn a_missing_game_is_refused_and_an_existing_one_accepted() {
        let dir = tempfile::tempdir().unwrap();
        let game = dir.path().join("game_scarlett_master.exe");
        std::fs::write(&game, b"MZ").unwrap();
        let mut record = record();
        record.game = game.to_string_lossy().into_owned();
        record.choices.exe = record.game.clone();
        assert!(record.game_exists());

        record.game = dir.path().join("gone.exe").to_string_lossy().into_owned();
        assert!(!record.game_exists());
        let why = Why::MissingGame(record.game.clone());
        assert!(why.to_string().contains("gone.exe"), "{why}");
        assert!(
            Why::MissingGame(String::new())
                .to_string()
                .contains("names no game")
        );
    }

    #[test]
    fn the_cache_check_tells_a_rebuilt_cache_from_the_recorded_one() {
        let recorded = CacheRefs::of(&manifest());
        assert_eq!(recorded.check(&manifest()), CacheCheck::Matches);

        // The shader cache was rebuilt by another translator build.
        let mut rebuilt = manifest();
        rebuilt.shader_build = "ffffffffffffffff".to_owned();
        let changed = recorded.check(&rebuilt);
        assert!(matches!(changed, CacheCheck::Changed(_)));
        assert!(changed.line().contains("rebuilt since"));

        // The warm manifest the run was made under is gone (cleared cache).
        let mut cleared = manifest();
        cleared.warm_heads.clear();
        assert!(matches!(recorded.check(&cleared), CacheCheck::Changed(_)));

        // A newer warm (more pipelines, a new fingerprint) keeps the line.
        let mut warmer = manifest();
        warmer.warm_heads.push("ffffffffffffffff/kept".to_owned());
        warmer.warm_last = "ffffffffffffffff/kept".to_owned();
        assert_eq!(recorded.check(&warmer), CacheCheck::Matches);

        // A record without refs (cache empty at the time) says so.
        assert_eq!(
            CacheRefs::default().check(&manifest()),
            CacheCheck::Unrecorded
        );
    }

    #[test]
    fn the_manifest_reads_the_stamps_the_warm_writes() {
        let dir = tempfile::tempdir().unwrap();
        let shaders = dir.path().join("shaders");
        let pipelines = dir.path().join("pipelines");
        std::fs::create_dir_all(&shaders).unwrap();
        std::fs::create_dir_all(&pipelines).unwrap();
        // Nothing written yet: an empty manifest, not an error.
        assert_eq!(
            CacheManifest::read(&shaders, &pipelines),
            CacheManifest::default()
        );

        std::fs::write(shaders.join("last-build.txt"), "0123456789abcdef 15000\n").unwrap();
        std::fs::write(
            pipelines.join("warm-done.txt"),
            "0123456789abcdef/kept aaa\n0123456789abcdef/kept bbb\nfedcba9876543210/kept ccc\n",
        )
        .unwrap();
        let manifest = CacheManifest::read(&shaders, &pipelines);
        assert_eq!(manifest.shader_build, "0123456789abcdef");
        assert_eq!(manifest.shader_count, "15000");
        assert_eq!(
            manifest.warm_heads,
            [
                "0123456789abcdef/kept".to_owned(),
                "fedcba9876543210/kept".to_owned()
            ]
        );
        assert_eq!(manifest.warm_last, "fedcba9876543210/kept");
    }

    #[test]
    fn the_switch_defaults_on_and_only_a_clear_off_value_turns_it_off() {
        assert!(enabled(None), "quick resume is on by default");
        for off in ["0", " off ", "FALSE", "No"] {
            assert!(!enabled(Some(off)), "{off:?} turns it off");
        }
        for on in ["", "1", "on", "true", "yes", "anything"] {
            assert!(enabled(Some(on)), "{on:?} leaves it on");
        }
    }

    /// The names in `dir`, sorted: used to assert no temporary file is left.
    fn names(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn a_record_is_saved_atomically_and_read_back() {
        let dir = tempfile::tempdir().unwrap();
        let path = path_in(dir.path());
        assert_eq!(load(&path), Err(Why::Missing));
        save(&path, &record()).unwrap();
        assert_eq!(load(&path).unwrap(), record());
        // The record is the folder's only file: the temporary file was renamed,
        // not left beside it.
        assert_eq!(names(dir.path()), vec![FILE.to_owned()]);
        // Writing a second record replaces the first in place.
        let mut second = record();
        second.game = r"D:\elsewhere\game_scarlett_master.exe".into();
        second.choices.exe = second.game.clone();
        save(&path, &second).unwrap();
        assert_eq!(load(&path).unwrap(), second);
        assert_eq!(names(dir.path()), vec![FILE.to_owned()]);
    }

    #[test]
    fn concurrent_writers_replace_the_record_atomically() {
        // The launcher window and `victory resume` (or two resumes) can write
        // the record at the same time: each writer has its own temporary file
        // in the record's folder and replaces the record in one step, so no
        // save fails on a shared temporary name and no reader sees a half
        // record. (With one fixed `resume.new` this loses whole records: a
        // writer renames a file another writer is still writing.)
        let dir = tempfile::tempdir().unwrap();
        let path = path_in(dir.path());
        // Start from a record of the same shape as the writers': a reader must
        // only ever see one complete writer's record.
        let mut seed = record();
        seed.game = r"D:\game0\game_scarlett_master.exe".into();
        seed.choices.exe = seed.game.clone();
        save(&path, &seed).unwrap();
        let writers = 4u64;
        let rounds = 25u64;
        std::thread::scope(|scope| {
            for writer in 0..writers {
                let path = &path;
                scope.spawn(move || {
                    let mut record = record();
                    record.saved_unix = 100 + writer;
                    record.game = format!(r"D:\game{writer}\game_scarlett_master.exe");
                    record.choices.exe = record.game.clone();
                    for _ in 0..rounds {
                        save(path, &record).expect("a concurrent save must not fail");
                    }
                });
            }
            let path = &path;
            scope.spawn(move || {
                for _ in 0..writers * rounds {
                    let read = load(path).expect("a reader must always see a whole record");
                    assert!(read.game.starts_with(r"D:\game"), "{read:?}");
                }
            });
        });
        // The last complete record wins, and every temporary file is gone.
        assert_eq!(names(dir.path()), vec![FILE.to_owned()]);
        let last = load(&path).unwrap();
        assert!(last.game.starts_with(r"D:\game"), "{last:?}");
        assert!((100..100 + writers).contains(&last.saved_unix), "{last:?}");
    }

    #[test]
    fn a_corrupt_file_on_disk_is_a_reason_not_a_panic() {
        let dir = tempfile::tempdir().unwrap();
        let path = path_in(dir.path());
        std::fs::write(&path, b"\xff\xfe\x00garbage").unwrap();
        assert!(matches!(load(&path), Err(Why::Corrupt(_))));
    }

    #[test]
    fn the_summary_says_what_the_run_was() {
        let summary = record().summary(1_700_000_000 + 3 * 3600 + 120);
        assert!(summary.contains("last run 3 h ago"), "{summary}");
        assert!(summary.contains("Series X"), "{summary}");
        assert!(summary.contains("3440x1440"), "{summary}");
        assert!(summary.contains("DLSS balanced + FG 3x"), "{summary}");
        assert!(summary.contains("Testing profile"), "{summary}");
        assert!(summary.contains("2 overrides"), "{summary}");
        // A record without a time, and one from "the future" (a clock that
        // moved back): neither is a negative age.
        let mut timeless = record();
        timeless.saved_unix = 0;
        assert!(timeless.summary(0).contains("unknown time"));
        assert!(record().summary(1).contains("just now"));
    }

    #[test]
    fn applying_a_record_with_a_gpu_vendor_follows_the_card_as_a_launch_does() {
        let record = record();
        // Same NVIDIA card: exactly the record.
        assert_eq!(record.apply(Some(GpuVendor::Nvidia)), record.choices);
        // An AMD card: NVIDIA mode follows the detected vendor, as `kept` does.
        let amd = record.apply(Some(GpuVendor::Amd));
        assert!(
            !amd.nvidia && !amd.dlss && amd.dlss_fg == 0,
            "NVIDIA mode follows the card"
        );
        assert_eq!(
            amd.exe, record.choices.exe,
            "the game path is still the recorded one"
        );
    }
}
