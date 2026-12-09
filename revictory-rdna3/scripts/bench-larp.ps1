# One benchmark run of a larp-based build (ReVictory-RDNA3.exe, or larp.exe of a stock larp built with the
# LARP_FRAMETIMES patch): fixed settings, a scripted pad route (LARP_INPUT_SCRIPT), every time between
# presents written to a file, and the run's statistics, the low frames first.
#
#   scripts\bench-larp.ps1 -Program <exe> -Label <name> [-Game D:\game\game_scarlett_master.exe]
#                          [-Measure 120] [-More @{ LARP_X = '1' }] [-Out <folder>]
#
# The run: the program starts the game (Series X, 60 fps cap, no frame generation, trainer off; no
# upscaler set, so larp's default: FSR 4.1.2 at Performance, unless -More sets LARP_UPSCALER and
# LARP_UPSCALER_SCALE); the script presses A every 3 s (through the title screen and its menu into
# the story) and turns the camera slowly all along (the world streams in as the view turns). Once the
# log says the world's render phases are built, it waits 20 s (the world's first frames), then measures
# `-Measure` seconds of frames, then ends the process tree it started. Results go to
# <Out>\<label>-<stamp>\: log.txt, frames.txt (microseconds a line), stats.txt, and one line appended
# to <Out>\results.csv.
param(
    [Parameter(Mandatory)] [string] $Program,
    [Parameter(Mandatory)] [string] $Label,
    [string] $Game = 'D:\game\game_scarlett_master.exe',
    [int] $Measure = 120,
    [int] $Settle = 20,
    [int] $WorldTimeout = 1500,
    [hashtable] $More = @{},
    # From this many seconds after the start the character runs forward (left stick up, A held: sprint)
    # while the camera turns; 0 keeps the standing route.
    [int] $RunFrom = 0,
    [string] $Out = (Join-Path $env:LOCALAPPDATA 'revictory\bench')
)
$ErrorActionPreference = 'Stop'
if (-not (Test-Path $Program)) { throw "no program at $Program" }
if (-not (Test-Path $Game)) { throw "no game at $Game" }
$stamp = Get-Date -Format 'yyyyMMdd-HHmmss'
$dir = Join-Path $Out "$Label-$stamp"
New-Item -ItemType Directory -Force $dir | Out-Null
$log = Join-Path $dir 'log.txt'
$frames = Join-Path $dir 'frames.txt'
$script = Join-Path $dir 'route.txt'

# The route: A every 3 s for 25 minutes (menus, then harmless in the world), the right stick turning the
# camera from the start (the menus do not read it).
$lines = @('# bench-larp.ps1 route', '5s stick r 0.35 0')
for ($t = 10; $t -le 1500; $t += 3) {
    if ($RunFrom -gt 0 -and $t -ge $RunFrom) { break }
    $lines += "${t}s press A 120"
}
if ($RunFrom -gt 0) { $lines += "${RunFrom}s stick l 0 1"; $lines += "${RunFrom}s down A"; $lines += "${RunFrom}s stick r 0.2 0" }
Set-Content -Path $script -Value $lines -Encoding ascii

# Only these switches: none from the shell this runs in.
Get-ChildItem env: | Where-Object { $_.Name -like 'LARP_*' -or $_.Name -like 'VICTORY_*' } | ForEach-Object { Remove-Item "env:$($_.Name)" }
$here = Split-Path -Parent (Resolve-Path $Program)
$env:LARP_GAME_DIR = Split-Path -Parent (Resolve-Path $Game)
$env:LARP_DATA_DIR = Join-Path $env:LOCALAPPDATA 'revictory\data'
$env:LARP_CACHE_DIR = Join-Path $env:LOCALAPPDATA 'larp\cache'
foreach ($p in @(@('LARP_FSR_PATH', 'fsr'), @('LARP_DLSS_PATH', 'dlss'))) {
    $d = Join-Path $here $p[1]; if (Test-Path $d) { Set-Item "env:$($p[0])" $d }
}
$env:LARP_FRAME_RATE = '60'
$env:LARP_FRAME_GENERATION = '0'
$env:LARP_TRAINER = '0'
$env:LARP_INPUT_SCRIPT = $script
$env:LARP_FRAMETIMES = $frames
foreach ($k in $More.Keys) { Set-Item "env:$k" ([string]$More[$k]) }
Get-ChildItem env:LARP_* | Sort-Object Name | ForEach-Object { "$($_.Name)=$($_.Value)" } | Set-Content (Join-Path $dir 'env.txt')

$p = Start-Process -FilePath $Program -ArgumentList @('run', "`"$Game`"", '--execute') -WorkingDirectory $here `
    -RedirectStandardOutput $log -RedirectStandardError "$log.err" -PassThru -WindowStyle Normal
$null = $p.Handle
$began = Get-Date
Write-Host "[$Label] started pid $($p.Id); waiting for the world"

function Stop-Run {
    # The process tree we started: the program and any child it made.
    Get-CimInstance Win32_Process | Where-Object { $_.ParentProcessId -eq $p.Id } | ForEach-Object { Stop-Process -Id $_.ProcessId -Force -ErrorAction SilentlyContinue }
    if (-not $p.HasExited) { Stop-Process -Id $p.Id -Force -ErrorAction SilentlyContinue }
}

$world = $null
while (-not $p.HasExited -and ((Get-Date) - $began).TotalSeconds -lt $WorldTimeout) {
    Start-Sleep -Seconds 5
    if (Select-String -Path "$log.err", $log -Pattern "render phases are built" -Quiet -ErrorAction SilentlyContinue) { $world = Get-Date; break }
}
if (-not $world) {
    Stop-Run
    $code = if ($p.HasExited) { ' with code {0} (0x{0:X8})' -f $p.ExitCode } else { '' }
    throw "[$Label] no world within $WorldTimeout s (exited: $($p.HasExited)$code); see $log"
}
$worldAfter = [int]((Get-Date) - $began).TotalSeconds
Write-Host "[$Label] world after $worldAfter s; settling $Settle s, measuring $Measure s"
Start-Sleep -Seconds $Settle
$skip = if (Test-Path $frames) { (Get-Content $frames | Measure-Object -Line).Lines } else { 0 }
Start-Sleep -Seconds $Measure
$crashed = $p.HasExited
Start-Sleep -Seconds 2   # (the last second of frames flushed)
Stop-Run
Start-Sleep -Seconds 2
try { if (Test-Path "$log.err") { Get-Content "$log.err" | Add-Content $log } } catch { Write-Host "[$Label] log not merged: $_" }
& (Join-Path $PSScriptRoot 'bench-stats.ps1') -Dir $dir -Seconds $Measure -Label $Label -Csv (Join-Path $Out 'results.csv')
