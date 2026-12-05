<#
.SYNOPSIS
    Builds victory.exe with profile-guided optimisation (PGO): the compiler is told
    which code ran, and how often, in a real session, and lays the program out and
    inlines it by that. No source differs.

.DESCRIPTION
    Three steps, each a separate invocation:

      .\scripts\pgo.ps1 instrument
          Builds target\pgo-stage1\release\victory.exe with -Cprofile-generate.
          That build is slower while it counts.

      .\scripts\pgo.ps1 record -Exe <path to the title's exe>
          Plays the instrumented build through scripts\play.ps1 with the automated
          benchmark (VICTORY_BENCH=builtin:cruise) and an uncapped frame rate: the
          bench ends the process by itself, which writes the profile. Run it again
          for another scene to widen the same profile.

      .\scripts\pgo.ps1 use
          Merges the profile (llvm-profdata from `rustup component add llvm-tools`)
          and builds target\fullrelease\release\victory.exe with -Cprofile-use.
          This build's last step works on one core for 45 to 70 minutes; if it is
          done in minutes the profile did not apply.

    The plain `cargo build --release --locked -p victory` (target\release) is not
    touched: both stages live in their own target folders. The profile stays usable
    after small source changes (a changed function loses its counts, with a warning),
    not after large ones. Delete target\pgo-data to record a new profile.

    The script appends its own `-Cprofile-...` flag to RUSTFLAGS, so flags the
    caller already set (e.g. `-C target-cpu=native`) are kept; the previous
    value is put back when the script ends.

.PARAMETER Data
    Where the profile is kept (default target\pgo-data; the path must not contain spaces).

.PARAMETER Stage1
    The instrumented build's target folder (default target\pgo-stage1).

.PARAMETER Full
    The build with the profile's target folder (default target\fullrelease).

.PARAMETER Exe
    The title's executable, needed by `record` (scripts\play.ps1 -Exe).

.EXAMPLE
    .\scripts\pgo.ps1 instrument
    .\scripts\pgo.ps1 record -Exe "D:\Games\GTAVI\Game\game_scarlett_master.exe"
    .\scripts\pgo.ps1 use

.NOTES
    Requires `rustup component add llvm-tools` for the merge step, and the profile
    folder must be a path without spaces (LLVM's flags split on them).
#>
param(
    [Parameter(Mandatory = $true, Position = 0)][ValidateSet('instrument', 'record', 'use')][string]$Step,
    [string]$Data = '',
    [string]$Stage1 = '',
    [string]$Full = '',
    [string]$Exe = ''
)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
if (-not $Data) { $Data = Join-Path $root 'target\pgo-data' }
if (-not $Stage1) { $Stage1 = Join-Path $root 'target\pgo-stage1' }
if (-not $Full) { $Full = Join-Path $root 'target\fullrelease' }
if ($Data -match '\s') { throw "the profile folder's path has a space in it ($Data): pass -Data <folder>" }
$build = @('build', '--release', '--locked', '-p', 'victory')
$stage1Exe = Join-Path $Stage1 'release\victory.exe'
$fullExe = Join-Path $Full 'release\victory.exe'

function Find-Profdata {
    $sysroot = (& rustc --print sysroot).Trim()
    $own = Get-ChildItem (Join-Path $sysroot 'lib\rustlib\*\bin\llvm-profdata.exe') -ErrorAction SilentlyContinue | Select-Object -First 1
    if ($own) { return $own.FullName }
    $onPath = Get-Command llvm-profdata -ErrorAction SilentlyContinue
    if ($onPath) { return $onPath.Source }
    $installed = Join-Path $env:ProgramFiles 'LLVM\bin\llvm-profdata.exe'
    if (Test-Path $installed) { return $installed }
    throw 'no llvm-profdata: run "rustup component add llvm-tools" (or install LLVM)'
}

# Appends the script's profile flag to RUSTFLAGS instead of replacing it: a
# flag the caller set (e.g. -C target-cpu=native) stays, and the value before
# the script is restored in the finally below.
function Add-RustFlag([string]$Flag) {
    if ([string]::IsNullOrWhiteSpace($env:RUSTFLAGS)) {
        $env:RUSTFLAGS = $Flag
    } else {
        $env:RUSTFLAGS = "$($env:RUSTFLAGS.TrimEnd()) $Flag"
    }
}

Push-Location $root
$flagsBefore = $env:RUSTFLAGS
try {
    switch ($Step) {
        'instrument' {
            New-Item -ItemType Directory -Force $Data | Out-Null
            Get-ChildItem $Data -Filter '*.profraw' -ErrorAction SilentlyContinue | Remove-Item -Force
            Remove-Item (Join-Path $Data 'merged.profdata') -Force -ErrorAction SilentlyContinue
            Add-RustFlag "-Cprofile-generate=$Data"
            & cargo @build --target-dir $Stage1
            if ($LASTEXITCODE -ne 0) { throw "the instrumented build failed ($LASTEXITCODE)" }
            # The build's own tools were instrumented too and wrote profiles of themselves.
            Get-ChildItem $Data -Filter '*.profraw' -ErrorAction SilentlyContinue | Remove-Item -Force
            "instrumented: $stage1Exe"
            "next: .\scripts\pgo.ps1 record -Exe <the title's exe>"
        }
        'record' {
            if (-not (Test-Path $stage1Exe)) { throw "no instrumented build at ${stage1Exe}: run .\scripts\pgo.ps1 instrument first" }
            if (-not $Exe) { throw 'record needs -Exe <path to the title exe> (scripts\play.ps1 -Exe)' }
            if (-not (Test-Path $Exe)) { throw "no title exe at $Exe" }
            Write-Host "playing $stage1Exe through scripts\play.ps1 for the profile..."
            # The bench exits the process by itself when its steps are done, which writes
            # the profile. Do not close the window by hand: a killed run writes none.
            $play = Join-Path $PSScriptRoot 'play.ps1'
            $more = @{ VICTORY_BENCH = 'builtin:cruise'; VICTORY_FRAME_INTERVAL_MS = '0' }
            & $play -Victory $stage1Exe -Exe $Exe -Build release -SkipIntro -Log -More $more
            $raw = @(Get-ChildItem $Data -Filter '*.profraw' -ErrorAction SilentlyContinue)
            if ($raw.Count -eq 0) { throw "no profile in ${Data}: the run did not end by the bench (a closed window writes none)" }
            "recorded $($raw.Count) profile file(s) in $Data"
            "next: .\scripts\pgo.ps1 use"
        }
        'use' {
            $raw = @(Get-ChildItem $Data -Filter '*.profraw' -ErrorAction SilentlyContinue)
            if ($raw.Count -eq 0) { throw "no profile in ${Data}: run the instrumented build with .\scripts\pgo.ps1 record first" }
            $profdata = Find-Profdata
            $merged = Join-Path $Data 'merged.profdata'
            if ((Test-Path $merged)) {
                $newest = ($raw | Measure-Object LastWriteTimeUtc -Maximum).Maximum
                if ((Get-Item $merged).LastWriteTimeUtc -ge $newest) {
                    "the profile is merged already ($merged)"
                } else {
                    & $profdata merge -o $merged @($raw.FullName)
                    if ($LASTEXITCODE -ne 0) { throw "merging the profile failed ($LASTEXITCODE), with $profdata" }
                    "merged $($raw.Count) profile file(s) with $profdata"
                }
            } else {
                & $profdata merge -o $merged @($raw.FullName)
                if ($LASTEXITCODE -ne 0) { throw "merging the profile failed ($LASTEXITCODE), with $profdata" }
                "merged $($raw.Count) profile file(s) with $profdata"
            }
            Add-RustFlag "-Cprofile-use=$merged"
            & cargo @build --target-dir $Full
            if ($LASTEXITCODE -ne 0) { throw "the build with the profile failed ($LASTEXITCODE)" }
            "built with the profile: $fullExe"
        }
    }
}
finally {
    $env:RUSTFLAGS = $flagsBefore
    Pop-Location
}


