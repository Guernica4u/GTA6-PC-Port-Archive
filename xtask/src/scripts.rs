//! The repository's scripts and the PGO profile they build with.
//!
//! A syntax error in a build or play script must be found before a build
//! starts, not in the middle of one. The parser is PowerShell's own
//! (`[System.Management.Automation.Language.Parser]`): the check is the same
//! parse that running the script would do. Where no PowerShell is installed
//! the check says so and passes (the Windows CI image has one).
//!
//! The second test keeps `[profile.pgo]` in the workspace `Cargo.toml`:
//! `scripts/pgo.ps1` builds both stages with `--profile pgo`, and the profile
//! must stay the release settings with `-Cprofile-use` in RUSTFLAGS — never
//! in the plain release build that the A/B compares against.

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::process::Command;

    use anyhow::{Context, Result, ensure};

    /// Runs `pwsh` (PowerShell 7+) or `powershell` (Windows PowerShell),
    /// whichever is installed; `None` when neither is.
    fn powershell() -> Option<&'static str> {
        ["pwsh", "powershell"].into_iter().find(|exe| {
            Command::new(exe)
                .args([
                    "-NoProfile",
                    "-NonInteractive",
                    "-Command",
                    "$PSVersionTable.PSVersion.Major",
                ])
                .output()
                .is_ok_and(|out| out.status.success())
        })
    }

    /// Every `scripts/*.ps1` parses with PowerShell's parser.
    fn check_scripts(root: &Path) -> Result<()> {
        let Some(powershell) = powershell() else {
            eprintln!("scripts: no PowerShell found, the parser check is skipped");
            return Ok(());
        };
        let dir = root.join("scripts");
        ensure!(dir.is_dir(), "no scripts folder at {}", dir.display());
        let path = dir.display().to_string().replace('\'', "''");
        let parser = format!(
            r#"$bad = @()
foreach ($file in Get-ChildItem -LiteralPath '{path}' -Filter *.ps1) {{
    $found = $null
    [void][System.Management.Automation.Language.Parser]::ParseFile($file.FullName, [ref]$null, [ref]$found)
    foreach ($one in @($found)) {{ $bad += "$($one.Extent.File):$($one.Extent.StartLineNumber): $($one.Message)" }}
}}
if ($bad.Count) {{ $bad | Write-Output; exit 1 }}"#
        );
        let out = Command::new(powershell)
            .args(["-NoProfile", "-NonInteractive", "-Command", &parser])
            .output()
            .with_context(|| format!("running {powershell} to parse the scripts"))?;
        ensure!(
            out.status.success(),
            "a PowerShell script does not parse:\n{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        Ok(())
    }

    #[test]
    fn the_scripts_parse() {
        check_scripts(&crate::workspace_root()).unwrap();
    }

    /// The body of the `[profile.<name>]` table in a Cargo.toml text.
    fn profile_table<'a>(cargo_toml: &'a str, name: &str) -> &'a str {
        let header = format!("[profile.{name}]");
        let start = cargo_toml
            .find(&format!("\n{header}"))
            .unwrap_or_else(|| panic!("{header} in Cargo.toml"))
            + 1
            + header.len();
        let body = &cargo_toml[start..];
        let end = body.find("\n[").unwrap_or(body.len());
        &body[..end]
    }

    /// `scripts/pgo.ps1` builds with `--profile pgo`, so that profile must
    /// exist, be the release settings, and leave the profile flag to the
    /// script's RUSTFLAGS: the plain release build is the A/B's other half.
    #[test]
    fn the_pgo_profile_is_the_release_settings() -> Result<()> {
        let root = crate::workspace_root();
        ensure!(
            root.join("scripts").join("pgo.ps1").is_file(),
            "scripts/pgo.ps1 is missing"
        );
        let cargo_toml = std::fs::read_to_string(root.join("Cargo.toml"))
            .context("reading the workspace Cargo.toml")?;
        let pgo = profile_table(&cargo_toml, "pgo");
        ensure!(
            pgo.contains("inherits = \"release\""),
            "[profile.pgo] must inherit the release settings, it is:\n{pgo}"
        );
        let release = profile_table(&cargo_toml, "release");
        for flag in ["profile-use", "profile-generate"] {
            ensure!(
                !release.contains(flag),
                "[profile.release] must not carry -C{flag}: that is the script's RUSTFLAGS"
            );
        }
        Ok(())
    }
}
