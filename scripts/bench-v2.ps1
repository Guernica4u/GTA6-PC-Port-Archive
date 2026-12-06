# One benchmark run of ReVictory v2 (victory.exe, the old engine) with its own benchmark runner
# (VICTORY_BENCH=<steps file>): 60 fps cap, no upscaler or frame generation, its own cache folder.
# Its log has no per-frame times: the result is its BENCH_SPOT_END average and the 1% lows of its
# "frame pacing" lines over the measured stretch.
#
#   scripts\bench-v2.ps1 -Program <victory.exe> -Config <steps.toml> -Label <name>
param(
    [Parameter(Mandatory)] [string] $Program,
    [Parameter(Mandatory)] [string] $Config,
    [Parameter(Mandatory)] [string] $Label,
    [string] $Game = 'D:\game\game_scarlett_master.exe',
    [int] $Timeout = 2400,
    [string] $Out = (Join-Path $env:LOCALAPPDATA 'revictory\bench')
)
$ErrorActionPreference = 'Stop'
$stamp = Get-Date -Format 'yyyyMMdd-HHmmss'
$dir = Join-Path $Out "$Label-$stamp"
New-Item -ItemType Directory -Force $dir | Out-Null
$log = Join-Path $dir 'log.txt'
Get-ChildItem env: | Where-Object { $_.Name -like 'LARP_*' -or $_.Name -like 'VICTORY_*' } | ForEach-Object { Remove-Item "env:$($_.Name)" }
$env:VICTORY_GAME_DIR = Split-Path -Parent $Game
$env:VICTORY_CACHE_DIR = Join-Path $env:LOCALAPPDATA 'revictory\bench-cache\v2'
$env:VICTORY_DATA_DIR = Join-Path $env:LOCALAPPDATA 'revictory\data'
$env:VICTORY_FRAME_INTERVAL_MS = '16.667'
$env:VICTORY_BENCH = $Config
$here = Split-Path -Parent (Resolve-Path $Program)
$p = Start-Process -FilePath $Program -ArgumentList @('run', "`"$Game`"", '--execute') -WorkingDirectory $here `
    -RedirectStandardOutput $log -RedirectStandardError "$log.err" -PassThru
$null = $p.Handle
if (-not $p.WaitForExit($Timeout * 1000)) {
    Stop-Process -Id $p.Id -Force
    Write-Host "[$Label] did not end within $Timeout s"
}
Start-Sleep 2
$text = (Get-Content $log, "$log.err" -ErrorAction SilentlyContinue) -replace '\x1b\[[0-9;]*m', ''
$text | Set-Content (Join-Path $dir 'all.txt')
$end = $text | Select-String 'BENCH_SPOT_END' | Select-Object -Last 1
$start = $text | Select-String 'BENCH_SPOT_START' | Select-Object -Last 1
"spot start: $start"
"spot end:   $end"
# The pacing lines between the two markers.
if ($start -and $end) {
    $from = $start.LineNumber; $to = $end.LineNumber
    $pacing = $text[$from..$to] | Select-String 'frame pacing' 
    $pacing | ForEach-Object { $_.Line }
}
