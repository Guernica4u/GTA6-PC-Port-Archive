//! The repository's PowerShell scripts parse.
//!
//! A syntax error in a build or play script must be found before a build
//! starts, not in the middle of one. The parser is PowerShell's own
//! (`[System.Management.Automation.Language.Parser]`): the check is the same
//! parse that running the script would do. Where no PowerShell is installed
//! the check says so and passes (the Windows CI image has one).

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
    fn check(root: &Path) -> Result<()> {
        let Some(powershell) = powershell() else {
            eprintln!("scripts: no PowerShell found, the parser check is skipped");
            return Ok(());
        };
        let dir = root.join("scripts");
        let path = dir.display().to_string().replace('\'', "''");
        let parser = format!(
            r#"$errors = @()
Get-ChildItem -LiteralPath '{path}' -Filter *.ps1 | ForEach-Object {{
    $parseErrors = $null
    [void][System.Management.Automation.Language.Parser]::ParseFile($_.FullName, [ref]$null, [ref]$parseErrors)
    if ($parseErrors) {{
        $parseErrors | ForEach-Object {{ $errors += "$($_.Extent.File):$($_.Extent.StartLineNumber): $($_.Message)" }}
    }}
}}
if ($errors.Count) {{ $errors | Write-Output; exit 1 }}"#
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
        check(&crate::workspace_root()).unwrap();
    }
}
