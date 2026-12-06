# Starts the game with ReVictory-RDNA3.exe from the command line, as the launcher's Play does: larp's
# switches (LARP_*), ReVictory's data folder (saves carry over), the fsr\ and dlss\ folders beside the
# program. For a build of this repository or a release's ReVictory-RDNA3.exe.
#
#   scripts\play.ps1 -Exe <path of your own copy's game_scarlett_master.exe>
#
# -Program   ReVictory-RDNA3.exe to run (default: target\release\ReVictory-RDNA3.exe of this repository, else the
#            one in this folder's parent)
# -SeriesS   the title sees an Xbox Series S
# -SkipIntro skips the starting intro video (-skipToIIS)
# -More      further switches, as @{ LARP_UPSCALER = 'fsr'; LARP_FRAME_RATE = '60' }
# The output goes to %LOCALAPPDATA%\revictory\logs\play.log (written anew each run).
param(
    [Parameter(Mandatory)] [string] $Exe,
    [string] $Program,
    [switch] $SeriesS,
    [switch] $SkipIntro,
    [hashtable] $More = @{}
)
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
if (-not $Program) {
    $Program = @(
        (Join-Path $root 'target\release\ReVictory-RDNA3.exe'),
        (Join-Path $root 'ReVictory-RDNA3.exe')
    ) | Where-Object { Test-Path $_ } | Select-Object -First 1
}
if (-not $Program -or -not (Test-Path $Program)) { throw 'no ReVictory-RDNA3.exe: build it (cargo build --release -p larp) or pass -Program' }
if (-not (Test-Path $Exe)) { throw "no game at $Exe" }
$here = Split-Path -Parent (Resolve-Path $Program)
$home_ = Join-Path $env:LOCALAPPDATA 'revictory'

# Only these switches: none taken over from the shell this is started in.
Get-ChildItem env:LARP_* | ForEach-Object { Remove-Item "env:$($_.Name)" }
$env:LARP_GAME_DIR = Split-Path -Parent (Resolve-Path $Exe)
$env:LARP_DATA_DIR = Join-Path $home_ 'data'
foreach ($pair in @(@('LARP_FSR_PATH', 'fsr'), @('LARP_DLSS_PATH', 'dlss'))) {
    $dir = Join-Path $here $pair[1]
    if (Test-Path $dir) { Set-Item "env:$($pair[0])" $dir }
}
$env:LARP_DS_TRIGGERS = '1'
$env:LARP_TRAINER = '1'
foreach ($k in $More.Keys) { Set-Item "env:$k" ([string]$More[$k]) }

$logs = Join-Path $home_ 'logs'
New-Item -ItemType Directory -Force $env:LARP_DATA_DIR, $logs | Out-Null
$log = Join-Path $logs 'play.log'
$arguments = @('run', "`"$Exe`"", '--execute')
if ($SeriesS) { $arguments += @('--console', 'series-s') }
if ($SkipIntro) { $arguments += @('--', '-skipToIIS') }
Write-Host "program: $Program"
Write-Host "game:    $Exe, as an Xbox Series $(if ($SeriesS) { 'S' } else { 'X' })"
Write-Host "log:     $log"
Push-Location $here
try {
    $p = Start-Process -FilePath $Program -ArgumentList $arguments -NoNewWindow -PassThru `
        -RedirectStandardOutput $log -RedirectStandardError "$log.err"
    $null = $p.Handle
    $p.WaitForExit()
    Get-Content "$log.err" | Add-Content $log
    Remove-Item -LiteralPath "$log.err"
} finally {
    Pop-Location
}
Write-Host "exit $($p.ExitCode)"
exit $p.ExitCode
