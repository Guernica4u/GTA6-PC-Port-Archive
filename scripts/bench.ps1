<#
.SYNOPSIS
    Automated multi-location benchmark runner, coordinate bookmarker, and log summary parser.

.DESCRIPTION
    Wraps scripts\play.ps1 without modifying its settings (keeping launcher/script sync green).

    Modes:
      1. Bookmark mode (-Bookmark):
         Launches the game with VICTORY_BENCH_COORDS=1 (-SkipIntro, -Log).
         Walk/drive to heavy areas and press F9 to save [[spot]] entries to
         %LOCALAPPDATA%\ReVIctory\bench_bookmarks.toml.

      2. Automated benchmark mode (default):
         Launches the game uncapped (VICTORY_FRAME_INTERVAL_MS=0) with
         VICTORY_BENCH=<Config> (defaults to %LOCALAPPDATA%\ReVIctory\bench_bookmarks.toml
         if present, otherwise builtin:cruise). Auto-presses through menus, waits
         for the post-load world intro, frees the player from vehicles/leaning,
         locks time/weather, and for each saved spot measures BOTH idle AND a
         67 mph noclip streaming cruise in one run — then exits cleanly and prints
         a per-spot performance summary table from the log.

      3. Log-only analysis (-ParseLog <path>):
         Parses an existing play-*.log containing BENCH_SPOT_START / BENCH_SPOT_END
         markers and prints the per-spot summary table without launching the game.

.EXAMPLE
    # Bookmark heavy scenes interactively (aim down the street you want to fly and press F9):
    scripts\bench.ps1 -Exe C:\path\to\your\title.exe -Bookmark

.EXAMPLE
    # Run the full automated idle + noclip cruise benchmark across all saved spots:
    scripts\bench.ps1 -Exe C:\path\to\your\title.exe

.EXAMPLE
    # Run a custom TOML benchmark script with diag build and surgical recomp level 2:
    scripts\bench.ps1 -Exe C:\path\to\your\title.exe -Config C:\path\to\spots.toml -Build diag -Recomp 2

.EXAMPLE
    # List detected GPUs:
    scripts\bench.ps1 -ListGpus

.EXAMPLE
    # Run benchmark on a specific GPU (name substring or DXGI index) with per-shader GPU timing:
    scripts\bench.ps1 -Exe C:\path\to\your\title.exe -Gpu nvidia -GpuTiming

.EXAMPLE
    # Parse the latest log without running the game:
    scripts\bench.ps1 -ParseLog

.EXAMPLE
    # Anchor the summary to the first in-world frame and get past the start
    # screens faster on repeated launches (xmem #701):
    scripts\bench.ps1 -Exe C:\path\to\your\title.exe -WorldSeconds 120 -FastEnter
#>
param(
    [string]$Exe,
    [string]$Config,
    [switch]$Bookmark,
    [switch]$ParseLog,
    [string]$LogPath,
    [ValidateSet('diag', 'release')][string]$Build = 'diag',
    [string]$Recomp = '2',
    [Alias('Adapter')][string]$Gpu,
    [switch]$ListGpus,
    [switch]$GpuTiming,
    [switch]$Nvidia,
    [switch]$NoNvidia,
    [switch]$RayTracing,
    [switch]$Safe,
    [switch]$Report,
    [switch]$Unmute,
    # World-anchored timing (xmem #701): the countdown starts on the first
    # in-world frame instead of process start, and menu/loading frames are
    # excluded from the summary.
    [ValidateRange(15, 14400)][int]$WorldSeconds = -1,
    [switch]$FastEnter,
    [hashtable]$More = @{}
)

$ErrorActionPreference = 'Stop'
$logsDir = Join-Path $env:LOCALAPPDATA 'ReVIctory\logs'
$defaultBookmarks = Join-Path $env:LOCALAPPDATA 'ReVIctory\bench_bookmarks.toml'

function Parse-BenchLog {
    param([string]$Path)
    if (-not (Test-Path $Path)) {
        Write-Host "Log file not found: $Path" -ForegroundColor Red
        return
    }
    $lines = Get-Content -Path $Path
    $spots = [System.Collections.Generic.List[object]]::new()
    $cur = $null
    # World-anchored window (`VICTORY_BENCH_WORLD_SECONDS`): starts on the first
    # in-world frame, so its seconds are directly comparable across launches.
    $world = $null

    foreach ($line in $lines) {
        if ($line -match 'BENCH_WORLD_START') {
            $world = [PSCustomObject]@{
                WorldStartS = $null
                Draws       = $null
                SkipS       = $null
                Seconds     = $null
                ElapsedS    = $null
                Frames      = $null
                AvgFps      = $null
                P1Low       = $null
                P95Ms       = $null
                P99Ms       = $null
                MaxMs       = $null
                Gt50        = $null
                Gt100       = $null
            }
            if ($line -match 'world_start_s=([0-9.]+)') { $world.WorldStartS = [double]$Matches[1] }
            if ($line -match 'draws=([0-9]+)') { $world.Draws = [int]$Matches[1] }
            if ($line -match 'skip_s=([0-9.]+)') { $world.SkipS = [double]$Matches[1] }
            if ($line -match 'seconds=([0-9]+)') { $world.Seconds = [int]$Matches[1] }
            continue
        }
        if ($line -match 'BENCH_WORLD_END' -and $null -ne $world) {
            if ($line -match 'elapsed_s=([0-9.]+)') { $world.ElapsedS = [double]$Matches[1] }
            if ($line -match 'frames=([0-9]+)') { $world.Frames = [int]$Matches[1] }
            if ($line -match 'avg_fps=([0-9.]+)') { $world.AvgFps = [double]$Matches[1] }
            if ($line -match 'p1_low=([0-9.]+)') { $world.P1Low = [double]$Matches[1] }
            if ($line -match 'p95_ms=([0-9.]+)') { $world.P95Ms = [double]$Matches[1] }
            if ($line -match 'p99_ms=([0-9.]+)') { $world.P99Ms = [double]$Matches[1] }
            if ($line -match 'max_ms=([0-9.]+)') { $world.MaxMs = [double]$Matches[1] }
            if ($line -match 'gt50=([0-9]+)') { $world.Gt50 = [int]$Matches[1] }
            if ($line -match 'gt100=([0-9]+)') { $world.Gt100 = [int]$Matches[1] }
            continue
        }
        if ($line -match 'BENCH_SPOT_START.*spot=(\S+)' -or $line -match 'spot=(\S+).*BENCH_SPOT_START') {
            $cur = [PSCustomObject]@{
                Spot        = $Matches[1].Trim('"')
                AvgFpsEnd   = $null
                P1Low       = $null
                P95Ms       = $null
                P99Ms       = $null
                MaxMs       = $null
                Gt50        = $null
                Gt100       = $null
                DurationS   = $null
                Frames      = $null
                Fps         = [System.Collections.Generic.List[double]]::new()
                FrameMs     = [System.Collections.Generic.List[double]]::new()
                PrepMs      = [System.Collections.Generic.List[double]]::new()
                ThinStallMs = [System.Collections.Generic.List[double]]::new()
                WatchMs     = [System.Collections.Generic.List[double]]::new()
                RefreshMs   = [System.Collections.Generic.List[double]]::new()
                Draws       = [System.Collections.Generic.List[double]]::new()
            }
            continue
        }
        if ($null -eq $cur) { continue }

        if ($line -match 'BENCH_SPOT_END') {
            if ($line -match 'elapsed_s=([0-9.]+)') { $cur.DurationS = [double]$Matches[1] }
            if ($line -match 'frames=([0-9]+)') { $cur.Frames = [int]$Matches[1] }
            if ($line -match 'avg_fps=([0-9.]+)') { $cur.AvgFpsEnd = [double]$Matches[1] }
            if ($line -match 'p1_low=([0-9.]+)') { $cur.P1Low = [double]$Matches[1] }
            if ($line -match 'p95_ms=([0-9.]+)') { $cur.P95Ms = [double]$Matches[1] }
            if ($line -match 'p99_ms=([0-9.]+)') { $cur.P99Ms = [double]$Matches[1] }
            if ($line -match 'max_ms=([0-9.]+)') { $cur.MaxMs = [double]$Matches[1] }
            if ($line -match 'gt50=([0-9]+)') { $cur.Gt50 = [int]$Matches[1] }
            if ($line -match 'gt100=([0-9]+)') { $cur.Gt100 = [int]$Matches[1] }
            $spots.Add($cur)
            $cur = $null
            continue
        }

        if ($line -match '([0-9.]+)\s+fps\s+\|\s+([0-9.]+)ms\s+\(prep\s+([0-9.]+)ms.*draws=([0-9]+)') {
            $cur.Fps.Add([double]$Matches[1])
            $cur.FrameMs.Add([double]$Matches[2])
            $cur.PrepMs.Add([double]$Matches[3])
            $cur.Draws.Add([double]$Matches[4])
        }
        if ($line -match '([0-9.]+)\s+ms at lists not yet translated \(VICTORY_THIN\)') {
            $cur.ThinStallMs.Add([double]$Matches[1])
        }
        if ($line -match 'preparing per frame, the submitting thread:\s+([0-9.]+)\s+ms asking the write watch') {
            $cur.WatchMs.Add([double]$Matches[1])
        }
        if ($line -match 'refreshes\s+([0-9.]+)\s+in\s+[0-9]+\s+flushes') {
            $cur.RefreshMs.Add([double]$Matches[1])
        }
    }

    $fmt = {
        param($value, $format)
        if ($null -ne $value) { $format -f $value } else { '-' }
    }

    if ($spots.Count -eq 0) {
        if ($null -eq $world) {
            Write-Host "No BENCH_SPOT_START / BENCH_SPOT_END or BENCH_WORLD_START markers found in $Path" -ForegroundColor Yellow
            return
        }
        Write-Host ""
        Write-Host "World-anchored summary: $Path" -ForegroundColor Cyan
        [PSCustomObject]@{
            'World start (s)' = & $fmt $world.WorldStartS '{0:N1}'
            'Window (s)'      = & $fmt $world.Seconds '{0:N0}'
            'Skipped (s)'     = & $fmt $world.SkipS '{0:N1}'
            'Elapsed (s)'     = & $fmt $world.ElapsedS '{0:N1}'
            Frames            = & $fmt $world.Frames '{0:N0}'
            AvgFPS            = & $fmt $world.AvgFps '{0:N1}'
            'P1 low'          = & $fmt $world.P1Low '{0:N1}'
            'P95 ms'          = & $fmt $world.P95Ms '{0:N1}'
            'P99 ms'          = & $fmt $world.P99Ms '{0:N1}'
            'Max ms'          = & $fmt $world.MaxMs '{0:N1}'
        } | Format-Table -AutoSize
        return
    }

    $avg = {
        param($list)
        if ($list.Count -eq 0) { return '-' }
        return ('{0:N1}' -f (($list | Measure-Object -Average).Average))
    }

    Write-Host ""
    Write-Host "Benchmark summary: $Path" -ForegroundColor Cyan
    $rows = foreach ($s in $spots) {
        [PSCustomObject]@{
            Spot        = $s.Spot
            Sec         = if ($null -ne $s.DurationS) { '{0:N1}' -f $s.DurationS } else { '-' }
            AvgFPS      = if ($null -ne $s.AvgFpsEnd) { '{0:N1}' -f $s.AvgFpsEnd } else { & $avg $s.Fps }
            P1Low       = if ($null -ne $s.P1Low) { '{0:N1}' -f $s.P1Low } else { '-' }
            FrameMs     = & $avg $s.FrameMs
            P95Ms       = if ($null -ne $s.P95Ms) { '{0:N1}' -f $s.P95Ms } else { '-' }
            P99Ms       = if ($null -ne $s.P99Ms) { '{0:N1}' -f $s.P99Ms } else { '-' }
            MaxMs       = if ($null -ne $s.MaxMs) { '{0:N1}' -f $s.MaxMs } else { '-' }
            Gt50        = if ($null -ne $s.Gt50) { $s.Gt50 } else { '-' }
            PrepMs      = & $avg $s.PrepMs
            ThinStallMs = & $avg $s.ThinStallMs
            Draws       = if ($s.Draws.Count -gt 0) { '{0:N0}' -f (($s.Draws | Measure-Object -Average).Average) } else { '-' }
        }
    }
    $rows | Format-Table -AutoSize

    if ($null -ne $world) {
        Write-Host ("World-anchored window: {0} s from world start (skipped {1} s, {2} frames, {3} fps avg, 1% low {4}, p99 {5} ms)" -f
            (& $fmt $world.Seconds '{0:N0}'),
            (& $fmt $world.SkipS '{0:N1}'),
            (& $fmt $world.Frames '{0:N0}'),
            (& $fmt $world.AvgFps '{0:N1}'),
            (& $fmt $world.P1Low '{0:N1}'),
            (& $fmt $world.P99Ms '{0:N1}')) -ForegroundColor Cyan
        Write-Host ("  world_start_s={0} draws={1}" -f
            (& $fmt $world.WorldStartS '{0:N1}'),
            (& $fmt $world.Draws '{0:N0}')) -ForegroundColor DarkGray
    }

    if ($Report) {
        # A machine-readable scorecard and a zip of it with the log, for
        # attaching to a PR or a bug report.
        $stats = {
            param($list)
            if ($list.Count -eq 0) { return $null }
            $sorted = @($list | Sort-Object)
            [PSCustomObject]@{
                count = $list.Count
                avg   = [Math]::Round(($list | Measure-Object -Average).Average, 2)
                min   = [Math]::Round($sorted[0], 2)
                max   = [Math]::Round($sorted[-1], 2)
                p95   = [Math]::Round($sorted[[Math]::Min($sorted.Count - 1, [Math]::Floor($sorted.Count * 0.95))], 2)
            }
        }
        $reportSpots = foreach ($s in $spots) {
            [PSCustomObject]@{
                spot     = $s.Spot
                seconds  = $s.DurationS
                frames   = $s.Frames
                avg_fps  = $s.AvgFpsEnd
                fps      = & $stats $s.Fps
                frame_ms = & $stats $s.FrameMs
                prep_ms  = & $stats $s.PrepMs
                draws    = & $stats $s.Draws
            }
        }
        $gpu = @(Get-CimInstance Win32_VideoController -ErrorAction SilentlyContinue |
            Where-Object { $_.Name -notmatch 'Microsoft Basic' } | Select-Object -First 1)
        $report = [PSCustomObject]@{
            generated = (Get-Date).ToString('o')
            log       = (Resolve-Path -LiteralPath $Path).Path
            gpu       = if ($gpu) { $gpu.Name } else { $null }
            driver    = if ($gpu) { $gpu.DriverVersion } else { $null }
            spots     = @($reportSpots)
            world     = if ($null -ne $world) {
                [PSCustomObject]@{
                    world_start_s = $world.WorldStartS
                    seconds       = $world.Seconds
                    skip_s        = $world.SkipS
                    elapsed_s     = $world.ElapsedS
                    frames        = $world.Frames
                    avg_fps       = $world.AvgFps
                    p1_low        = $world.P1Low
                    p95_ms        = $world.P95Ms
                    p99_ms        = $world.P99Ms
                    max_ms        = $world.MaxMs
                    gt50          = $world.Gt50
                    gt100         = $world.Gt100
                }
            } else { $null }
        }
        $json = [System.IO.Path]::ChangeExtension($Path, '.scorecard.json')
        $zip = [System.IO.Path]::ChangeExtension($Path, '.scorecard.zip')
        $report | ConvertTo-Json -Depth 6 | Set-Content -LiteralPath $json -Encoding utf8
        if (Test-Path -LiteralPath $zip) { Remove-Item -LiteralPath $zip -Force }
        Compress-Archive -LiteralPath $json, $Path -DestinationPath $zip
        Write-Host "Scorecard: $json" -ForegroundColor Green
        Write-Host "Report zip: $zip" -ForegroundColor Green
    }
}

if ($ListGpus) {
    $gpus = @(Get-CimInstance Win32_VideoController -ErrorAction SilentlyContinue)
    if ($gpus.Count -eq 0) {
        Write-Host "No GPUs reported by Win32_VideoController." -ForegroundColor Yellow
    } else {
        Write-Host "Detected GPUs (pass a name substring like 'nvidia', '4070', 'amd', '9070', or a DXGI index to -Gpu):" -ForegroundColor Cyan
        $i = 0
        $rows = foreach ($g in $gpus) {
            $vendor = if ($g.PNPDeviceID -match 'VEN_10DE') { 'NVIDIA' }
                      elseif ($g.PNPDeviceID -match 'VEN_1002') { 'AMD' }
                      elseif ($g.PNPDeviceID -match 'VEN_8086') { 'Intel' }
                      else { 'Other' }
            [PSCustomObject]@{
                Index  = $i++
                Vendor = $vendor
                Name   = $g.Name
                Driver = $g.DriverVersion
            }
        }
        $rows | Format-Table -AutoSize
    }
    exit 0
}

if ($ParseLog -or $LogPath) {
    if (-not $LogPath) {
        $latest = Get-ChildItem -Path $logsDir -Filter 'play-*.log' -ErrorAction SilentlyContinue |
            Sort-Object LastWriteTime -Descending | Select-Object -First 1
        if (-not $latest) {
            Write-Host "No play-*.log files found under $logsDir" -ForegroundColor Red
            exit 1
        }
        $LogPath = $latest.FullName
    }
    Parse-BenchLog -Path $LogPath
    exit 0
}

if (-not $Exe) {
    Write-Host "-Exe <path to game_scarlett_master.exe> is required (or pass -ParseLog)." -ForegroundColor Red
    exit 1
}

$playScript = Join-Path $PSScriptRoot 'play.ps1'
$envOverrides = @{}
foreach ($k in $More.Keys) { $envOverrides[$k] = $More[$k] }
if ($WorldSeconds -ge 0) { $envOverrides['VICTORY_BENCH_WORLD_SECONDS'] = [string]$WorldSeconds }
if ($FastEnter) { $envOverrides['VICTORY_BENCH_FAST_ENTER'] = '1' }
if ($WorldSeconds -ge 0 -or $FastEnter) {
    Write-Host ("World-anchored timing: {0}{1}" -f
        $(if ($WorldSeconds -ge 0) { "window=$($WorldSeconds)s" } else { 'window=from process start' }),
        $(if ($FastEnter) { ', fast enter' } else { '' })) -ForegroundColor Cyan
}
if ($Recomp -and -not $envOverrides.ContainsKey('VICTORY_RECOMP')) {
    $envOverrides['VICTORY_RECOMP'] = $Recomp
}
if (-not $Unmute -and -not $Bookmark -and -not $envOverrides.ContainsKey('VICTORY_MUTE')) {
    $envOverrides['VICTORY_MUTE'] = '1'
}

$beforeLogs = @(Get-ChildItem -Path $logsDir -Filter 'play-*.log' -ErrorAction SilentlyContinue | ForEach-Object { $_.FullName })

if ($Bookmark) {
    $envOverrides['VICTORY_BENCH_COORDS'] = '1'
    Write-Host "Bookmark mode: walk/drive to benchmark spots and press F9." -ForegroundColor Green
    Write-Host "Bookmarks append to: $defaultBookmarks" -ForegroundColor Green
} else {
    if (-not $Config) {
        if (Test-Path $defaultBookmarks) {
            $Config = $defaultBookmarks
            Write-Host "Using saved bookmarks (idle + noclip cruise per spot): $Config" -ForegroundColor Green
        } else {
            $Config = 'builtin:cruise'
            Write-Host "No saved bookmarks at $defaultBookmarks; running builtin:cruise (use -Bookmark + F9 to save heavy spots)." -ForegroundColor Yellow
        }
    }
    $envOverrides['VICTORY_BENCH'] = $Config
    if (-not $envOverrides.ContainsKey('VICTORY_FRAME_INTERVAL_MS')) {
        $envOverrides['VICTORY_FRAME_INTERVAL_MS'] = '0'
    }
    if ($Build -eq 'diag' -and -not $envOverrides.ContainsKey('VICTORY_STATS_LOG')) {
        $envOverrides['VICTORY_STATS_LOG'] = '1'
    }
}

if ($GpuTiming) {
    if ($Build -ne 'diag') {
        Write-Host "Note: -GpuTiming requires the 'diag' build; switching -Build to diag." -ForegroundColor Yellow
        $Build = 'diag'
    }
    $envOverrides['VICTORY_GPU_TIMING'] = '1'
    $envOverrides['VICTORY_D3D12_DRED'] = '1'
    Write-Host "GPU timing enabled (VICTORY_GPU_TIMING=1, VICTORY_D3D12_DRED=1): per-shader & per-list card times will be logged." -ForegroundColor Cyan
}

$playArgs = @{
    Exe       = $Exe
    Build     = $Build
    SkipIntro = $true
    Log       = $true
    More      = $envOverrides
}
if ($RayTracing) { $playArgs['RayTracing'] = $true }
if ($Safe) { $playArgs['Safe'] = $true }
if ($Nvidia) { $playArgs['Nvidia'] = $true }
if ($NoNvidia) { $playArgs['NoNvidia'] = $true }

$prevAdapter = $env:VICTORY_D3D12_ADAPTER
$hadPrevAdapter = Test-Path Env:VICTORY_D3D12_ADAPTER
if ($Gpu) {
    $want = $Gpu.Trim()
    # Model numbers like '4070' or '9070' are all-digits, which older builds parse as a DXGI index.
    # Resolve any non-index filter (or numeric value >= 16) to the matched adapter's full name.
    $isSmallIndex = ($want -match '^\d+$') -and ([uint64]$want -lt 16)
    if (-not $isSmallIndex) {
        $gpus = @(Get-CimInstance Win32_VideoController -ErrorAction SilentlyContinue)
        $hit = $gpus | Where-Object { $_.Name -like "*$want*" } | Select-Object -First 1
        if ($hit) {
            $want = $hit.Name
        }
    }
    $env:VICTORY_D3D12_ADAPTER = $want
    Write-Host "Selected GPU: VICTORY_D3D12_ADAPTER=$($env:VICTORY_D3D12_ADAPTER)" -ForegroundColor Cyan
}

try {
    & $playScript @playArgs
} finally {
    if ($Gpu) {
        if ($hadPrevAdapter) {
            $env:VICTORY_D3D12_ADAPTER = $prevAdapter
        } else {
            Remove-Item Env:VICTORY_D3D12_ADAPTER -ErrorAction SilentlyContinue
        }
    }
}

if (-not $Bookmark) {
    $after = Get-ChildItem -Path $logsDir -Filter 'play-*.log' -ErrorAction SilentlyContinue |
        Where-Object { $beforeLogs -notcontains $_.FullName } |
        Sort-Object LastWriteTime -Descending | Select-Object -First 1
    if ($after) {
        Parse-BenchLog -Path $after.FullName
    }
}
