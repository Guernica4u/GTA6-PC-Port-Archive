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

    #[test]
    fn missing_dir_is_an_error_before_reading_anything() {
        let dir = std::env::temp_dir().join(format!("victory-verify-nope-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let error = run(Some(dir), false).unwrap_err().to_string();
        assert!(error.contains("is not a folder"), "{error}");
    }
}
