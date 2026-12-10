//! `victory verify`: audit the configured game dump without changing it.
//!
//! The checks themselves live in `victory_game::dump` (read-only metadata
//! reads); this is only the command line around them.

use std::path::PathBuf;

use anyhow::{Context, Result};
use victory_game::dump::{self, Level};

/// The dump folder a command works on: the one given, else the configured
/// `game_dir`.
fn resolve_dir(dir: Option<PathBuf>) -> Result<PathBuf> {
    if let Some(dir) = dir {
        return Ok(dir);
    }
    let cfg = victory_core::Config::load()?;
    cfg.game_dir.context(
        "no --dir given and no game directory configured (set paths.game_dir in victory.toml or VICTORY_GAME_DIR)",
    )
}

/// Audits `dir` (the configured dump when `--dir` is not given), prints the
/// findings and fails when the dump cannot boot.
pub fn run(dir: Option<PathBuf>, verbose: bool) -> Result<()> {
    let dir = resolve_dir(dir)?;
    anyhow::ensure!(
        dir.is_dir(),
        "{} is not a folder (the dump's folder holds game_scarlett_master.exe)",
        dir.display()
    );
    let report = dump::audit(&dir);
    for finding in &report.findings {
        match finding.level {
            Level::Ok => println!("ok    {}", finding.title),
            Level::Warn => println!("warn  {}", finding.title),
            Level::Bad => println!("BAD   {}", finding.title),
        }
        if finding.level != Level::Ok || verbose {
            println!("      {}", finding.detail);
            if verbose
                && let Some(path) = &finding.path
            {
                println!("      {}", path.display());
            }
        }
    }
    if let Some(note) = &report.manifest_note {
        println!("\n{}", note.summary);
        for detail in &note.details {
            println!("  - {detail}");
        }
    }
    match report.worst() {
        Level::Ok => println!(
            "\nNo problems found: {} files, {}, all checks passed.",
            report.files,
            dump::human_bytes(report.bytes)
        ),
        Level::Warn => println!(
            "\n{} warning(s); nothing that stops the game from booting.",
            report.problems()
        ),
        Level::Bad => {
            let problems = report.problems();
            anyhow::bail!(
                "{problems} problem(s) found in {}: the game will not boot until they are fixed",
                dir.display()
            );
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;
    use std::time::SystemTime;

    fn tmp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("victory-verify-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// A readable RPF9 header: the magic, then a zero table-size word (the
    /// synthetic archives hold no table, so the pre-flight passes).
    fn rpf9_header() -> [u8; 0x40] {
        let mut header = [0u8; 0x40];
        header[..4].copy_from_slice(b"9FPR");
        header
    }

    /// A complete synthetic dump: every top-level file and every pack's
    /// archive. No game data; every byte is made up here.
    fn full_dump(dir: &Path) {
        for name in dump::TOP {
            let bytes: &[u8] = if name.ends_with(".rpf") {
                &rpf9_header()
            } else {
                b"x"
            };
            std::fs::write(dir.join(name), bytes).unwrap();
        }
        for name in dump::PACKS {
            std::fs::create_dir_all(dir.join("pack").join(name)).unwrap();
            std::fs::write(
                dir.join("pack").join(name).join(format!("{name}.rpf")),
                rpf9_header(),
            )
            .unwrap();
        }
    }

    /// Every path under `dir` with its size and modification time, sorted, so
    /// two snapshots compare equal only when nothing was created or changed.
    type Snapshot = Vec<(PathBuf, u64, Option<SystemTime>)>;

    fn snapshot(dir: &Path) -> Snapshot {
        fn walk(base: &Path, dir: &Path, out: &mut Snapshot) {
            for entry in std::fs::read_dir(dir).unwrap() {
                let entry = entry.unwrap();
                let path = entry.path();
                let meta = std::fs::symlink_metadata(&path).unwrap();
                out.push((
                    path.strip_prefix(base).unwrap().to_path_buf(),
                    meta.len(),
                    meta.modified().ok(),
                ));
                if meta.file_type().is_dir() {
                    walk(base, &path, out);
                }
            }
        }
        let mut out = Snapshot::new();
        walk(dir, dir, &mut out);
        out.sort_by(|a, b| a.0.cmp(&b.0));
        out
    }

    #[test]
    fn missing_dir_is_an_error_before_reading_anything() {
        let dir = std::env::temp_dir().join(format!("victory-verify-nope-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let error = run(Some(dir), false).unwrap_err().to_string();
        assert!(error.contains("is not a folder"), "{error}");
    }

    #[test]
    fn a_correct_dump_passes() {
        let dir = tmp("ok");
        full_dump(&dir);
        std::fs::write(
            dir.join(dump::MANIFEST),
            "a | 1 | t | pack\\core_bvh4\\core_bvh4.rpf\n",
        )
        .unwrap();
        run(Some(dir.clone()), false).expect("a complete synthetic dump passes");
        assert_eq!(dump::audit(&dir).worst(), Level::Ok);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The archive image's header says whether the file really is RPF9: a
    /// right-sized archive of zeros (an interrupted copy) starts with `XXXX`.
    #[test]
    fn a_wrong_archive_image_header_is_reported() {
        let dir = tmp("badimage");
        full_dump(&dir);
        std::fs::write(dir.join("data.rpf"), b"XXXX").unwrap();
        let error = run(Some(dir.clone()), false).unwrap_err().to_string();
        assert!(
            error.contains("problem(s)") && error.contains("will not boot"),
            "{error}"
        );
        let report = dump::audit(&dir);
        let finding = report
            .findings
            .iter()
            .find(|f| f.level == Level::Bad && f.detail.contains("data.rpf"))
            .expect("the damaged archive is named");
        assert!(finding.detail.contains("9FPR"), "{}", finding.detail);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_missing_file_is_an_error() {
        let dir = tmp("missing");
        full_dump(&dir);
        std::fs::remove_file(dir.join("levels.rpf")).unwrap();
        let error = run(Some(dir.clone()), false).unwrap_err().to_string();
        assert!(
            error.contains("problem(s)") && error.contains("will not boot"),
            "{error}"
        );
        let report = dump::audit(&dir);
        assert!(
            report.findings.iter().any(|f| f.level == Level::Bad
                && f.title.contains("top-level")
                && f.detail.contains("levels.rpf")),
            "{:?}",
            report.findings
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The audit is read-only: no file is created, removed, resized or
    /// touched (the snapshot includes sizes and modification times).
    #[test]
    fn nothing_in_the_dump_is_created_or_modified() {
        let dir = tmp("readonly");
        full_dump(&dir);
        std::fs::write(dir.join(dump::MANIFEST), "a | 1 | t | data.rpf\n").unwrap();
        let before = snapshot(&dir);
        run(Some(dir.clone()), true).expect("the dump passes");
        let after = snapshot(&dir);
        assert_eq!(before, after, "the audit must not change the dump");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
