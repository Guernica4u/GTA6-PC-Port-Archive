<#
.SYNOPSIS
    Builds victory.exe with profile-guided optimisation (PGO): the compiler is
    told which code a real session ran, and how often, and lays the program out
    and inlines it by that. No source differs.

.DESCRIPTION
    Four steps, one run, each printed before it starts:

      1. instrument  builds victory.exe with -Cprofile-generate in its own
                     target folder.
      2. record      runs that build against the title (-Game) through
                     scripts\play.ps1, so the profile is of a real session.
                     Quit the title from its own menu when done: a killed
                     process writes no profile, and the script stops if none
                     appeared.
      3. merge       merges the session's .profraw files with llvm-profdata
                     into target\pgo-data\merged.profdata.
      4. use         builds victory.exe again with -Cprofile-use, and copies it
                     to -Output (default target\pgo\victory.exe).

    The plain `cargo build --release` is not touched: this build has its own
    target folder (-TargetDir) and its own Cargo profile ([profile.pgo] in the
    workspace Cargo.toml, the release settings). Both stages use that profile,
    so the profile-use build compiles everything again: it is the slow one
    (thin LTO, one codegen unit, as a release build is).

    The profile flags go in RUSTFLAGS, so a value the caller already set (e.g.
    `-C target-cpu=native`) is kept: the script appends its flag and puts the
    previous value back when it ends.

    The profile stays usable after small source changes (a changed function
    loses its counts, with a warning), not after large ones.

    llvm-profdata and llvm-cov are the LLVM toolset's own: found under the
    Visual Studio LLVM install (VC\Tools\Llvm\x64\bin, from vswhere) or an
    LLVM install, not from PATH only. -LlvmBin names the folder when several
    are installed. A PGO profile is not coverage data, so nothing here reads a
    coverage report; llvm-cov is resolved and checked together with
    llvm-profdata because one install ships the pair, and a folder holding one
    without the other is an incomplete install (and fails here, clearly).

.PARAMETER Game
    The title's executable: the workload the profile is recorded from. Passed
    to scripts\play.ps1 -Exe.

.PARAMETER Output
    Where the profile-built victory.exe is written (default
    target\pgo\victory.exe).

.PARAMETER TargetDir
    The private cargo target folder of both builds (default
    target\pgo-build). The instrumented build is <TargetDir>\pgo\victory.exe,
    replaced by the profile-use build.

.PARAMETER ProfileData
    Where the .profraw files and merged.profdata are kept (default
    target\pgo-data). The path must not contain spaces: LLVM splits its flags
    on them. Deleted after a successful build unless -KeepProfiles.

.PARAMETER LlvmBin
    The folder holding llvm-profdata.exe and llvm-cov.exe, for a machine with
    several LLVM installs (or a test). Found automatically otherwise.

.PARAMETER Jobs
    cargo -j (default 2: release links are memory hungry).

.PARAMETER DryRun
    Print each step and its exact commands; build and run nothing.

.PARAMETER KeepProfiles
    Keep the .profraw files and merged.profdata after the build (they are
    deleted otherwise).

.EXAMPLE
    .\scripts\pgo.ps1 -Game "D:\Games\GTAVI\Game\game_scarlett_master.exe" -DryRun
    # the steps and commands, without building or playing

.EXAMPLE
    .\scripts\pgo.ps1 -Game "D:\Games\GTAVI\Game\game_scarlett_master.exe"
    # instrument, play, merge, build with the profile: target\pgo\victory.exe

.EXAMPLE
    .\scripts\pgo.ps1 -Game ... -Output target\pgo\native\victory.exe -KeepProfiles
    # another name for the binary, and the profile data kept
#>
param(
    [Parameter(Mandatory = $true, Position = 0)][string]$Game,
    [string]$Output = '',
    [string]$TargetDir = '',
    [string]$ProfileData = '',
    [string]$LlvmBin = '',
    [int]$Jobs = 2,
    [switch]$DryRun,
    [switch]$KeepProfiles
)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
if (-not $Output) { $Output = Join-Path $root 'target\pgo\victory.exe' }
if (-not $TargetDir) { $TargetDir = Join-Path $root 'target\pgo-build' }
if (-not $ProfileData) { $ProfileData = Join-Path $root 'target\pgo-data' }
if ($ProfileData -match '\s') {
    throw "the profile folder's path has a space in it ($ProfileData): LLVM splits its flags on spaces, so pass -ProfileData <a folder without spaces>"
}
$instrumented = Join-Path $TargetDir 'pgo\victory.exe'
$merged = Join-Path $ProfileData 'merged.profdata'
$play = Join-Path $PSScriptRoot 'play.ps1'
$build = @('build', '--locked', '-j', "$Jobs", '--profile', 'pgo', '--target-dir', $TargetDir, '-p', 'victory')
$flagsBefore = $env:RUSTFLAGS

function Test-LlvmBin([string]$Dir) {
    if (-not $Dir) { return $false }
    (Test-Path (Join-Path $Dir 'llvm-profdata.exe')) -and (Test-Path (Join-Path $Dir 'llvm-cov.exe'))
}

# Resolves the two tools from one install: a folder with one and not the other
# is an incomplete LLVM, and the merge step would fail later instead of here.
function Find-LlvmTools {
    if ($LlvmBin) {
        if (-not (Test-LlvmBin $LlvmBin)) {
            throw "-LlvmBin '$LlvmBin' must hold llvm-profdata.exe and llvm-cov.exe: one of the two is missing there"
        }
        return [pscustomobject]@{
            Profdata = (Join-Path $LlvmBin 'llvm-profdata.exe')
            Cov = (Join-Path $LlvmBin 'llvm-cov.exe')
        }
    }
    $dirs = [System.Collections.Generic.List[string]]::new()
    $programFilesX86 = ${env:ProgramFiles(x86)}
    if ($programFilesX86) {
        $vswhere = Join-Path $programFilesX86 'Microsoft Visual Studio\Installer\vswhere.exe'
        if (Test-Path $vswhere) {
            # The LLVM toolset the Visual Studio installer puts beside clang-cl.
            foreach ($install in @(& $vswhere -latest -products * -property installationPath 2>$null)) {
                if ([string]::IsNullOrWhiteSpace($install)) { continue }
                [void]$dirs.Add((Join-Path $install 'VC\Tools\Llvm\x64\bin'))
                [void]$dirs.Add((Join-Path $install 'VC\Tools\Llvm\bin'))
            }
        }
    }
    foreach ($base in @(${env:ProgramFiles}, $programFilesX86)) {
        if ($base) { [void]$dirs.Add((Join-Path $base 'LLVM\bin')) }
    }
    $onPath = Get-Command llvm-profdata.exe -ErrorAction SilentlyContinue
    if ($onPath) { [void]$dirs.Add((Split-Path -Parent $onPath.Source)) }

    $tried = [System.Collections.Generic.List[string]]::new()
    foreach ($dir in $dirs) {
        if (Test-LlvmBin $dir) {
            return [pscustomobject]@{
                Profdata = (Join-Path $dir 'llvm-profdata.exe')
                Cov = (Join-Path $dir 'llvm-cov.exe')
            }
        }
        if (-not $tried.Contains($dir)) { [void]$tried.Add($dir) }
    }
    $where = if ($tried.Count) { $tried -join '; ' } else { '(nothing to search)' }
    throw ("no llvm-profdata.exe and llvm-cov.exe found in: $where. Install the Visual Studio " +
        "component 'C++ Clang tools for Windows' (it puts the LLVM toolset in VC\Tools\Llvm), " +
        "or LLVM from llvm.org, or pass -LlvmBin <the folder that holds the two>.")
}

function Add-RustFlag([string]$Flag) {
    if ([string]::IsNullOrWhiteSpace($env:RUSTFLAGS)) {
        $env:RUSTFLAGS = $Flag
    } else {
        $env:RUSTFLAGS = "$($env:RUSTFLAGS.TrimEnd()) $Flag"
    }
}

function Show-RustFlags([string]$Flag) {
    if ($flagsBefore) { Write-Host "    `$env:RUSTFLAGS = '$flagsBefore $Flag'" }
    else { Write-Host "    `$env:RUSTFLAGS = '$Flag'" }
}

function Show-Build {
    Write-Host ('    cargo build --locked -j ' + $Jobs + ' --profile pgo --target-dir "' + $TargetDir + '" -p victory')
}

$tools = Find-LlvmTools
Write-Host 'PGO build of victory.exe'
Write-Host "  llvm-profdata: $($tools.Profdata)"
Write-Host "  llvm-cov:      $($tools.Cov)"

if ($DryRun) {
    Write-Host ''
    Write-Host 'Dry run: nothing is built or run.'
    Write-Host "  title:    $Game"
    Write-Host "  profiles: $ProfileData"
    Write-Host "  build:    $TargetDir (own target folder, profile pgo, cargo -j $Jobs)"
    Write-Host "  output:   $Output"
    Write-Host ''
    Write-Host '  1/4 instrument'
    Show-RustFlags "-Cprofile-generate=$ProfileData"
    Show-Build
    Write-Host "    delete $ProfileData\*.profraw (the build's own tools profile themselves)"
    Write-Host '  2/4 record'
    Write-Host ('    pwsh -NoProfile -File "' + $play + '" -Victory "' + $instrumented + '" -Exe "' +
        $Game + '" -SkipIntro -Log -More ''@{ VICTORY_FRAME_INTERVAL_MS = "0" }''')
    Write-Host "    the profile is $ProfileData\*.profraw; quit the title normally (a killed run writes none)"
    Write-Host '  3/4 merge'
    Write-Host ('    "' + $tools.Profdata + '" merge -o "' + $merged + '" "' + $ProfileData + '\*.profraw"')
    Write-Host '  4/4 use'
    Show-RustFlags "-Cprofile-use=$merged"
    Show-Build
    Write-Host ('    copy "' + $instrumented + '" -> "' + $Output + '"')
    if ($KeepProfiles) {
        Write-Host "    keep $ProfileData (the .profraw files and merged.profdata)"
    } else {
        Write-Host "    delete $ProfileData (with -KeepProfiles it stays)"
    }
    return
}

Push-Location $root
try {
    Write-Host '1/4 instrument: building with -Cprofile-generate'
    New-Item -ItemType Directory -Force $ProfileData | Out-Null
    Get-ChildItem $ProfileData -Filter '*.profraw' -ErrorAction SilentlyContinue | Remove-Item -Force
    Remove-Item $merged -Force -ErrorAction SilentlyContinue
    Add-RustFlag "-Cprofile-generate=$ProfileData"
    Show-RustFlags "-Cprofile-generate=$ProfileData"
    Show-Build
    & cargo @build
    if ($LASTEXITCODE -ne 0) { throw "the instrumented build failed (cargo exit $LASTEXITCODE)" }
    # The build's own tools (build scripts, proc macros) ran instrumented and
    # wrote profiles of themselves: they would count code the title never runs.
    Get-ChildItem $ProfileData -Filter '*.profraw' -ErrorAction SilentlyContinue | Remove-Item -Force
    $env:RUSTFLAGS = $flagsBefore
    Write-Host "  instrumented: $instrumented"
    if (-not (Test-Path $instrumented)) {
        throw "the instrumented build said it succeeded, but there is no $instrumented"
    }

    Write-Host '2/4 record: playing the title for the profile'
    if (-not (Test-Path $Game)) { throw "no title at ${Game}: -Game is the title's executable" }
    Write-Host ('  ' + $play + ' -Victory "' + $instrumented + '" -Exe "' + $Game + '" -SkipIntro -Log -More @{ VICTORY_FRAME_INTERVAL_MS = "0" }')
    & $play -Victory $instrumented -Exe $Game -SkipIntro -Log -More @{ VICTORY_FRAME_INTERVAL_MS = '0' }
    $raw = @(Get-ChildItem $ProfileData -Filter '*.profraw' -ErrorAction SilentlyContinue)
    if ($raw.Count -eq 0) {
        throw ("no .profraw in ${ProfileData}: the title has to end normally for the profile writer to run " +
            "(quit it from its own menu; a killed process or a crash writes none). If VICTORY_BENCH is set, " +
            "the bench ends the process through ExitProcess and writes none either: unset it for the session.")
    }
    Write-Host "  recorded $($raw.Count) profile file(s) in $ProfileData"

    Write-Host '3/4 merge: merging the profile'
    & $tools.Profdata merge -o $merged @($raw.FullName)
    if ($LASTEXITCODE -ne 0) {
        throw ("merging the profile failed (llvm-profdata exit $LASTEXITCODE, $($tools.Profdata)). If it " +
            "reports the profile's version, this tool is not the compiler's own LLVM: 'rustup component add " +
            "llvm-tools' and -LlvmBin <sysroot>\lib\rustlib\x86_64-pc-windows-msvc\bin is the version-matched pair.")
    }
    Write-Host "  merged: $merged"

    Write-Host '4/4 use: building with the profile'
    Add-RustFlag "-Cprofile-use=$merged"
    Show-RustFlags "-Cprofile-use=$merged"
    Show-Build
    & cargo @build
    if ($LASTEXITCODE -ne 0) { throw "the build with the profile failed (cargo exit $LASTEXITCODE)" }
    if (-not (Test-Path $instrumented)) {
        throw "the profile-use build said it succeeded, but there is no $instrumented"
    }

    $outDir = Split-Path -Parent $Output
    if ($outDir) { New-Item -ItemType Directory -Force $outDir | Out-Null }
    Copy-Item -LiteralPath $instrumented -Destination $Output -Force
    Write-Host "  built with the profile: $Output"
    Write-Host '  the plain release build is untouched: A/B this binary against `cargo build --release -p victory`'
    if ($KeepProfiles) {
        Write-Host "  profiles kept: $ProfileData"
    } else {
        Remove-Item $ProfileData -Recurse -Force -ErrorAction SilentlyContinue
    }
}
finally {
    $env:RUSTFLAGS = $flagsBefore
    Pop-Location
}
