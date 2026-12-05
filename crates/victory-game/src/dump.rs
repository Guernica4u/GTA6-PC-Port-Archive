//! Read-only audit of a console dump folder: is it complete enough to run?
//!
//! The title crashes at boot when a top-level archive is missing, an archive
//! is truncated (0 bytes), a link does not resolve, or `pack\` is absent,
//! incomplete or split across drives. This module only reads metadata
//! (`std::fs::metadata`, `read_dir`, `read_link`, `canonicalize`); it never
//! creates, moves, writes or deletes anything. The dump's own
//! `dump-manifest.log` is compared for information only: dump tools often
//! write a manifest that does not describe the files exactly, and that never
//! decides the result.

use std::path::{Path, PathBuf};

/// The title's top-level files (archives, the executable and its config).
pub const TOP: [&str; 14] = [
    "game_scarlett_master.exe",
    "MicrosoftGame.config",
    "anim.rpf",
    "appdata0.rpf",
    "audio.rpf",
    "common.rpf",
    "data.rpf",
    "levels.rpf",
    "movies.rpf",
    "navmeshes.rpf",
    "packs.rpf",
    "script.rpf",
    "shaders.rpf",
    "textures.rpf",
];

/// The packs under `pack\`, each a folder with at least one archive named
/// after it.
pub const PACKS: [&str; 9] = [
    "core_bvh4",
    "core_licenses",
    "core_restofworld",
    "core_restofworld001",
    "shared_minigame000",
    "shared_minigame000_bvh4",
    "story000",
    "story000_bvh4",
    "story000_restofworld",
];

/// The dump tool's own file list (advisory only).
pub const MANIFEST: &str = "dump-manifest.log";

/// How severe one finding is.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Level {
    Ok,
    Warn,
    Bad,
}

/// One line of the audit: what was checked, the outcome and what to do.
#[derive(Clone, Debug)]
pub struct Finding {
    pub level: Level,
    pub title: String,
    pub detail: String,
    /// What "Show me" opens in Explorer.
    pub path: Option<PathBuf>,
}

/// Everything the audit checked.
#[derive(Clone, Debug, Default)]
pub struct Report {
    pub findings: Vec<Finding>,
    /// `pack\` is missing, incomplete or partly elsewhere.
    pub pack_problem: bool,
    pub files: u64,
    pub bytes: u64,
    /// The dump's own file list, compared for information only.
    pub manifest_note: Option<ManifestNote>,
}

/// A calm, collapsed note about `dump-manifest.log`; `details` sit behind an
/// expander.
#[derive(Clone, Debug)]
pub struct ManifestNote {
    pub summary: String,
    pub details: Vec<String>,
}

impl Report {
    /// The most severe finding.
    pub fn worst(&self) -> Level {
        if self.findings.iter().any(|f| f.level == Level::Bad) {
            Level::Bad
        } else if self.findings.iter().any(|f| f.level == Level::Warn) {
            Level::Warn
        } else {
            Level::Ok
        }
    }

    /// How many findings are not `Ok`.
    pub fn problems(&self) -> usize {
        self.findings.iter().filter(|f| f.level != Level::Ok).count()
    }

    /// The finding a viewer should show first (the worst one), if any.
    pub fn worst_finding(&self) -> Option<&Finding> {
        self.findings
            .iter()
            .find(|f| f.level == Level::Bad)
            .or_else(|| self.findings.iter().find(|f| f.level == Level::Warn))
    }
}

/// One manifest line: `SHA-256 | SIZE | MODIFIED | REL_PATH`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub size: u64,
    pub path: String,
}

/// Parses a `dump-manifest.log` into its entries and the "Total entries" the
/// header states (a manifest may list only some of them).
pub fn parse_manifest(text: &str) -> (Vec<Entry>, Option<u64>) {
    let mut total = None;
    let mut out = Vec::new();
    for line in text.lines() {
        let text = line.trim();
        if let Some(rest) = text.strip_prefix('#') {
            if let Some(i) = rest.find("Total entries:") {
                let digits: String = rest[i + "Total entries:".len()..]
                    .trim_start()
                    .chars()
                    .take_while(|c| c.is_ascii_digit() || *c == ',')
                    .filter(|c| *c != ',')
                    .collect();
                total = digits.parse().ok();
            }
            continue;
        }
        let parts: Vec<&str> = text.split('|').map(str::trim).collect();
        if parts.len() == 4
            && let Ok(size) = parts[1].parse()
        {
            out.push(Entry {
                size,
                path: parts[3].replace('/', "\\"),
            });
        }
    }
    (out, total)
}

/// Size of `p` following links; `Err` says why it cannot be read.
fn resolved_len(p: &Path) -> Result<u64, String> {
    std::fs::metadata(p)
        .map(|m| if m.is_dir() { 0 } else { m.len() })
        .map_err(|e| e.to_string())
}

fn is_link(p: &Path) -> bool {
    std::fs::symlink_metadata(p).is_ok_and(|m| m.file_type().is_symlink())
}

fn same_dir(a: &Path, b: &Path) -> bool {
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(ca), Ok(cb)) => ca == cb,
        _ => a == b,
    }
}

/// True when `pack_dir` (or any link inside it) resolves into `target_dir`.
fn pack_uses_dir(pack_dir: &Path, target_dir: &Path) -> bool {
    let Ok(canon_target) = std::fs::canonicalize(target_dir) else {
        return false;
    };
    fn scan(dir: &Path, canon_target: &Path, depth: u32) -> bool {
        if let Ok(here) = std::fs::canonicalize(dir)
            && here.starts_with(canon_target)
        {
            return true;
        }
        if depth >= 4 {
            return false;
        }
        let Ok(entries) = std::fs::read_dir(dir) else {
            return false;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if is_link(&path)
                && let Ok(target) = std::fs::canonicalize(&path)
                && target.starts_with(canon_target)
            {
                return true;
            }
            if entry.file_type().is_ok_and(|t| t.is_dir()) && scan(&path, canon_target, depth + 1) {
                return true;
            }
        }
        false
    }
    scan(pack_dir, &canon_target, 0)
}

/// Walks `dir` (following links), counting files and noting empty files and
/// broken links.
fn walk(
    dir: &Path,
    report: &mut Report,
    empty: &mut Vec<PathBuf>,
    broken: &mut Vec<(PathBuf, String)>,
    depth: u32,
) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if is_link(&path)
            && let Err(error) = std::fs::metadata(&path)
        {
            broken.push((path, error.to_string()));
            continue;
        }
        match std::fs::metadata(&path) {
            Ok(m) if m.is_dir() => {
                if depth < 12 {
                    walk(&path, report, empty, broken, depth + 1);
                }
            }
            Ok(m) => {
                report.files += 1;
                report.bytes += m.len();
                if m.len() == 0 {
                    empty.push(path);
                }
            }
            Err(error) => broken.push((path, error.to_string())),
        }
    }
}

/// Folders holding the targets of the dump's top-level links (where a split
/// copy may live).
fn link_homes(dir: &Path) -> Vec<PathBuf> {
    let mut homes: Vec<PathBuf> = Vec::new();
    for name in TOP {
        let path = dir.join(name);
        if is_link(&path)
            && let Some(home) = std::fs::read_link(&path)
                .ok()
                .and_then(|target| target.parent().map(Path::to_path_buf))
            && !homes.contains(&home)
        {
            homes.push(home);
        }
    }
    homes
}

/// Audits the dump folder `dir`. Returns findings only; never writes.
pub fn audit(dir: &Path) -> Report {
    let mut report = Report::default();
    fn push(
        report: &mut Report,
        level: Level,
        title: String,
        detail: String,
        path: Option<PathBuf>,
    ) {
        report.findings.push(Finding {
            level,
            title,
            detail,
            path,
        });
    }

    // Top level.
    let mut missing = Vec::new();
    let mut top_bad = Vec::new();
    for name in TOP {
        let path = dir.join(name);
        let link = is_link(&path);
        match resolved_len(&path) {
            Ok(0) => top_bad.push((name, "is empty (0 bytes)".to_owned())),
            Ok(_) => {}
            Err(error) if link => top_bad.push((name, format!("is a link that does not resolve ({error})"))),
            Err(_) => missing.push(name),
        }
    }
    if missing.is_empty() && top_bad.is_empty() {
        push(
            &mut report,
            Level::Ok,
            format!("All {} top-level files present", TOP.len()),
            TOP[2..].join(", "),
            Some(dir.to_path_buf()),
        );
    }
    if !missing.is_empty() {
        push(
            &mut report,
            Level::Bad,
            format!("Missing {} top-level file(s)", missing.len()),
            missing.join(", "),
            Some(dir.to_path_buf()),
        );
    }
    for (name, why) in top_bad {
        push(
            &mut report,
            Level::Bad,
            format!("{name} {why}"),
            "Re-copy it from the console dump, or fix the link.".to_owned(),
            Some(dir.join(name)),
        );
    }

    // pack\.
    let pack = dir.join("pack");
    let pack_ok = std::fs::metadata(&pack).is_ok_and(|m| m.is_dir());
    let elsewhere: Vec<PathBuf> = link_homes(dir)
        .into_iter()
        .map(|home| home.join("pack"))
        .filter(|p| p.is_dir() && !same_dir(p, &pack) && !pack_uses_dir(&pack, p))
        .collect();
    if !pack_ok {
        report.pack_problem = true;
        let detail = match elsewhere.first() {
            Some(e) => format!(
                "There is no pack\\ here, but one exists at {}. The game crashes at boot without pack\\ in the game \
                 folder: copy (or link) it here yourself.",
                e.display()
            ),
            None => "The game crashes at boot without it. Copy pack\\ from the console dump into the game folder."
                .to_owned(),
        };
        push(
            &mut report,
            Level::Bad,
            "pack\\ is missing".to_owned(),
            detail,
            Some(elsewhere.first().cloned().unwrap_or_else(|| dir.to_path_buf())),
        );
    } else {
        let mut absent = Vec::new();
        for name in PACKS {
            let dir = pack.join(name);
            let has_archive = std::fs::read_dir(&dir).is_ok_and(|entries| {
                entries.flatten().any(|entry| {
                    let file = entry.file_name().to_string_lossy().to_lowercase();
                    file.starts_with(name)
                        && file.ends_with(".rpf")
                        && resolved_len(&entry.path()).is_ok_and(|len| len > 0)
                })
            });
            if !has_archive {
                absent.push(name);
            }
        }
        if absent.is_empty() {
            push(
                &mut report,
                Level::Ok,
                format!("pack\\ complete: all {} packs", PACKS.len()),
                PACKS.join(", "),
                Some(pack.clone()),
            );
            if let Some(second) = elsewhere.first() {
                push(
                    &mut report,
                    Level::Warn,
                    "A second pack\\ exists elsewhere".to_owned(),
                    format!(
                        "{} also has a pack\\ folder. The game reads only the one in the game folder; the other is \
                         unused.",
                        second.display()
                    ),
                    Some(second.clone()),
                );
            }
        } else {
            report.pack_problem = true;
            let split = elsewhere
                .first()
                .map(|e| {
                    format!(
                        " Part of it is at {}: the pack\\ is split across folders.",
                        e.display()
                    )
                })
                .unwrap_or_default();
            push(
                &mut report,
                Level::Bad,
                format!("pack\\ incomplete: {} of {} packs missing", absent.len(), PACKS.len()),
                format!(
                    "Missing {}.{split} The game crashes at boot until pack\\ is whole in the game folder.",
                    absent.join(", ")
                ),
                Some(elsewhere.first().cloned().unwrap_or_else(|| pack.clone())),
            );
        }
    }

    // Every file: empty files and broken links (the port's own `_native_port`
    // folder is not game data).
    let mut empty = Vec::new();
    let mut broken = Vec::new();
    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().to_lowercase();
            if name == "_native_port" {
                continue;
            }
            let top = TOP.iter().any(|t| t.eq_ignore_ascii_case(&name));
            match std::fs::metadata(&path) {
                Ok(m) if m.is_dir() => walk(&path, &mut report, &mut empty, &mut broken, 0),
                Ok(m) => {
                    report.files += 1;
                    report.bytes += m.len();
                    if m.len() == 0 && !top {
                        empty.push(path);
                    }
                }
                Err(error) if !top => broken.push((path, error.to_string())),
                Err(_) => {}
            }
        }
    }
    if broken.is_empty() {
        push(
            &mut report,
            Level::Ok,
            "Links resolve".to_owned(),
            "Every symbolic link points at a file that exists.".to_owned(),
            None,
        );
    } else {
        let list: Vec<String> = broken.iter().take(6).map(|(p, _)| rel(dir, p)).collect();
        push(
            &mut report,
            Level::Bad,
            format!("{} link(s) do not resolve", broken.len()),
            list.join(", "),
            broken.first().map(|(p, _)| p.clone()),
        );
    }
    // An empty archive or library is truncated; other empty files (logs,
    // markers) are normal.
    let needed = |path: &PathBuf| {
        path.extension()
            .is_some_and(|ext| ["rpf", "dll", "exe", "bin"].iter().any(|x| ext.eq_ignore_ascii_case(x)))
    };
    let (bad_empty, other_empty): (Vec<PathBuf>, Vec<PathBuf>) = empty.into_iter().partition(needed);
    if bad_empty.is_empty() {
        let mut detail = format!("{} files, {}", report.files, human_bytes(report.bytes));
        if !other_empty.is_empty() {
            detail.push_str(&format!(
                " ({} empty non-archive file(s), which is normal)",
                other_empty.len()
            ));
        }
        push(
            &mut report,
            Level::Ok,
            "No truncated archives".to_owned(),
            detail,
            None,
        );
    } else {
        let list: Vec<String> = bad_empty.iter().take(6).map(|p| rel(dir, p)).collect();
        push(
            &mut report,
            Level::Warn,
            format!("{} empty archive(s)", bad_empty.len()),
            format!("{} (0 bytes: re-copy from the console dump)", list.join(", ")),
            bad_empty.first().cloned(),
        );
    }

    // The dump's manifest: advisory only. The checks above decide the result.
    let manifest = dir.join(MANIFEST);
    if let Ok(text) = std::fs::read_to_string(&manifest) {
        let (entries, total) = parse_manifest(&text);
        let mut gone = Vec::new();
        let mut sized = Vec::new();
        for entry in &entries {
            match resolved_len(&dir.join(&entry.path)) {
                Err(_) => gone.push(entry.path.clone()),
                Ok(len) if len != entry.size => sized.push(format!(
                    "{} ({} here, {} listed)",
                    entry.path,
                    human_bytes(len),
                    human_bytes(entry.size)
                )),
                Ok(_) => {}
            }
        }
        if !gone.is_empty() || !sized.is_empty() {
            let mut details = Vec::new();
            if let Some(total) = total
                && total > entries.len() as u64
            {
                details.push(format!(
                    "{MANIFEST} lists {} of its {total} entries in this file.",
                    entries.len()
                ));
            }
            if !gone.is_empty() {
                details.push(format!(
                    "Listed but not in the folder ({}): {}",
                    gone.len(),
                    gone.join(", ")
                ));
            }
            if !sized.is_empty() {
                details.push(format!(
                    "Listed with another size ({}): {}",
                    sized.len(),
                    sized.join(", ")
                ));
            }
            report.manifest_note = Some(ManifestNote {
                summary: "Your dump's file list doesn't match these files exactly. That's common and doesn't affect \
                          the game."
                    .to_owned(),
                details,
            });
        }
    }
    report
}

fn rel(base: &Path, path: &Path) -> String {
    path.strip_prefix(base)
        .map(|r| r.display().to_string())
        .unwrap_or_else(|_| path.display().to_string())
}

/// A byte count as people read it (`12.4 GB`).
pub fn human_bytes(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else if value >= 100.0 {
        format!("{value:.0} {}", UNITS[unit])
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("victory-dump-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn full_dump(dir: &Path) {
        for name in TOP {
            std::fs::write(dir.join(name), b"x").unwrap();
        }
        for name in PACKS {
            std::fs::create_dir_all(dir.join("pack").join(name)).unwrap();
            std::fs::write(dir.join("pack").join(name).join(format!("{name}.rpf")), b"x").unwrap();
        }
    }

    #[test]
    fn human_bytes_are_readable() {
        assert_eq!(super::human_bytes(0), "0 B");
        assert_eq!(super::human_bytes(999), "999 B");
        assert_eq!(super::human_bytes(1024), "1.0 KB");
        assert_eq!(super::human_bytes(1536), "1.5 KB");
        assert_eq!(super::human_bytes(1024 * 1024 * 1024), "1.0 GB");
        assert_eq!(super::human_bytes(120 * 1024 * 1024 * 1024), "120 GB");
    }

    #[test]
    fn manifest_parse() {
        let text = "# Total entries: 24,484  |  Total size: 1 bytes\n#\n\
                    abc | 12 | 2026 | pack/story000/story000.rpf\nnot a line\n";
        let (entries, total) = parse_manifest(text);
        assert_eq!(total, Some(24484));
        assert_eq!(
            entries,
            vec![Entry {
                size: 12,
                path: "pack\\story000\\story000.rpf".into()
            }]
        );
    }

    #[test]
    fn complete_dump_passes() {
        let dir = tmp("ok");
        full_dump(&dir);
        std::fs::write(
            dir.join(MANIFEST),
            "a | 1 | t | pack\\core_bvh4\\core_bvh4.rpf\n",
        )
        .unwrap();
        let report = audit(&dir);
        assert_eq!(report.worst(), Level::Ok, "{:?}", report.findings);
        assert_eq!(report.problems(), 0);
        assert!(!report.pack_problem);
        assert!(report.files > 0);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn flags_missing_pack_and_archive() {
        let dir = tmp("nopack");
        full_dump(&dir);
        std::fs::remove_dir_all(dir.join("pack").join("story000")).unwrap();
        std::fs::remove_file(dir.join("levels.rpf")).unwrap();
        std::fs::write(dir.join("empty.bin"), b"").unwrap();
        std::fs::write(dir.join("note.txt"), b"").unwrap();
        let report = audit(&dir);
        assert!(report.pack_problem);
        assert_eq!(report.worst(), Level::Bad);
        assert!(
            report
                .findings
                .iter()
                .any(|f| f.title.contains("pack\\ incomplete") && f.detail.contains("story000"))
        );
        assert!(
            report
                .findings
                .iter()
                .any(|f| f.title.contains("top-level") && f.detail.contains("levels.rpf"))
        );
        assert!(report.findings.iter().any(|f| f.title.contains("1 empty archive")));
        std::fs::remove_dir_all(dir.join("pack")).unwrap();
        assert!(
            audit(&dir)
                .findings
                .iter()
                .any(|f| f.title == "pack\\ is missing")
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Shaped like a real dump tool's manifest: partial, listing files that are
    /// not there and sizes that differ, nothing under pack\. All synthetic.
    const LOOSE_MANIFEST: &str = r"# Dump Manifest
# Total entries: 1,200  |  Total size: 9 bytes
#
# Format: SHA-256 | SIZE_BYTES | MODIFIED_UTC | REL_PATH
aa | 288000000 | 2026-01-01T00:00:00Z | game_scarlett_master.exe
bb | 12441 | 2026-01-01T00:00:00Z | appxmanifest.xml
cc | 8206 | 2026-01-01T00:00:00Z | MicrosoftGame.config
dd | 8589934592 | 2026-01-01T00:00:00Z | data\levels\world_main.rpf
ee | 4194304 | 2026-01-01T00:00:00Z | era\runtime\runtime_bridge.dll
ff | 83886080 | 2026-01-01T00:00:00Z | saves\profile_player.sav
# ... 1,194 additional entries omitted
";

    #[test]
    fn loose_manifest_is_only_a_note() {
        let dir = tmp("loose");
        full_dump(&dir);
        std::fs::write(dir.join("appxmanifest.xml"), b"<x/>").unwrap();
        std::fs::write(dir.join(MANIFEST), LOOSE_MANIFEST).unwrap();
        let report = audit(&dir);
        assert_eq!(report.worst(), Level::Ok, "{:?}", report.findings);
        assert_eq!(report.problems(), 0);
        assert!(!report.pack_problem);
        assert!(!report.findings.iter().any(|f| f.title.contains("manifest")));
        let note = report.manifest_note.expect("a calm note");
        assert!(note.summary.contains("doesn't affect the game"));
        let all = note.details.join(" ");
        assert!(all.contains("world_main.rpf") && all.contains("profile_player.sav"));
        assert!(all.contains("Listed but not in the folder (3)") && all.contains("another size (3)"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn loose_manifest_still_flags_a_truncated_archive() {
        let dir = tmp("trunc");
        full_dump(&dir);
        std::fs::write(dir.join("levels.rpf"), b"").unwrap();
        std::fs::write(dir.join(MANIFEST), LOOSE_MANIFEST).unwrap();
        let report = audit(&dir);
        assert_eq!(report.worst(), Level::Bad);
        assert!(
            report
                .findings
                .iter()
                .any(|f| f.title.contains("levels.rpf") && f.title.contains("0 bytes"))
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn no_manifest_is_fine() {
        let dir = tmp("nomani");
        full_dump(&dir);
        let report = audit(&dir);
        assert_eq!(report.worst(), Level::Ok, "{:?}", report.findings);
        assert!(report.manifest_note.is_none());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn never_writes() {
        let dir = tmp("ro");
        full_dump(&dir);
        let before: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        let _ = audit(&dir);
        let after: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(before, after);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[cfg(windows)]
    #[test]
    fn split_storage_symlinks_pass_without_second_pack_warning() {
        let dir = tmp("split-game");
        let other = tmp("split-ssd");
        full_dump(&dir);
        std::fs::create_dir_all(other.join("pack").join("core_licenses")).unwrap();
        std::fs::write(other.join("shaders.rpf"), b"shaders").unwrap();
        std::fs::write(
            other.join("pack").join("core_licenses").join("core_licenses.rpf"),
            b"lic",
        )
        .unwrap();
        std::fs::remove_file(dir.join("shaders.rpf")).unwrap();
        std::fs::remove_file(dir.join("pack").join("core_licenses").join("core_licenses.rpf")).unwrap();
        if std::os::windows::fs::symlink_file(other.join("shaders.rpf"), dir.join("shaders.rpf")).is_ok()
            && std::os::windows::fs::symlink_file(
                other.join("pack").join("core_licenses").join("core_licenses.rpf"),
                dir.join("pack").join("core_licenses").join("core_licenses.rpf"),
            )
            .is_ok()
        {
            let report = audit(&dir);
            assert_eq!(report.problems(), 0, "{:?}", report.findings);
            assert_eq!(report.worst(), Level::Ok);
        }
        let _ = std::fs::remove_dir_all(dir);
        let _ = std::fs::remove_dir_all(other);
    }
}
