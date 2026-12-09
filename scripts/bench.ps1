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

      4. Soak mode (-Soak <minutes>):
         Repeats the automated benchmark for that long into one dedicated
         soak-<stamp>.log, sampling the game process (working set, private
         bytes and the latest VRAM line) every -SoakEveryS seconds in the
         background. Prints first/last and a least-squares slope in MB/h and
         %/h, writes the samples next to the log as JSON, then the normal
         per-spot table from the log.

.EXAMPLE
    # Bookmark heavy scenes interactively (aim down the street you want to fly and press F9):
    scripts\bench.ps1 -Exe C:\path\to\your\title.exe -Bookmark

.EXAMPLE
    # Soak one route for 30 minutes, sampling memory every 5 seconds:
    scripts\bench.ps1 -Exe C:\path\to\your\title.exe -Soak 30 -SoakEveryS 5 -Report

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
    [double]$Soak = 0,
    [int]$SoakEveryS = 5,
    [hashtable]$More = @{}
)

$ErrorActionPreference = 'Stop'
# Human-readable numbers (-f, Format-Table, [math]::Round) follow the current
# culture: a Russian Windows otherwise prints "59,9" where the docs, the log
# parser's regexes and the JSON say "59.9". The JSON path is invariant already;
# pinning the thread culture makes the printed table read the same everywhere.
[System.Threading.Thread]::CurrentThread.CurrentCulture = [System.Globalization.CultureInfo]::InvariantCulture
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
    # The route's own honesty line (BENCH_ROUTE_STATUS, once per run): a run that
    # timed out in setup, lost a step or stopped without its exit step says so
    # here, so a table is not mistaken for a comparable measurement.
    $routeStatus = $null
    $routeFailures = $null

    foreach ($line in $lines) {
        if ($line -match 'BENCH_ROUTE_STATUS') {
            if ($line -match 'route_status=([A-Za-z_]+)') { $routeStatus = $Matches[1] }
            if ($line -match 'failures=([0-9]+)') { $routeFailures = [int]$Matches[1] }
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

    if ($spots.Count -eq 0) {
        Write-Host "No BENCH_SPOT_START / BENCH_SPOT_END markers found in $Path" -ForegroundColor Yellow
        return
    }

    $avg = {
        param($list)
        if ($list.Count -eq 0) { return '-' }
        return ('{0:N1}' -f (($list | Measure-Object -Average).Average))
    }

    Write-Host ""
    Write-Host "Benchmark summary: $Path" -ForegroundColor Cyan
    if ($routeStatus) {
        $routeColor = if ($routeStatus -eq 'ok') { 'Green' } else { 'Yellow' }
        Write-Host "Route status: $routeStatus (failures: $(if ($null -ne $routeFailures) { $routeFailures } else { '?' }))" -ForegroundColor $routeColor
    } else {
        Write-Host 'Route status: not logged (an older build)' -ForegroundColor DarkGray
    }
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
            Route       = if ($routeStatus) { $routeStatus } else { '-' }
            RouteFailed = if ($null -ne $routeFailures) { $routeFailures } else { '-' }
        }
    }
    $rows | Format-Table -AutoSize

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
            generated      = (Get-Date).ToString('o')
            log            = (Resolve-Path -LiteralPath $Path).Path
            route_status   = $routeStatus
            route_failures = $routeFailures
            gpu            = if ($gpu) { $gpu.Name } else { $null }
            driver         = if ($gpu) { $gpu.DriverVersion } else { $null }
            spots          = @($reportSpots)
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

# ------------------------------------------------------------------ soak math --
# The soak watcher samples the game process every -SoakEveryS seconds; these
# turn the samples into the first/last reading and a least-squares slope per
# hour, so a leak shows as MB/h (and %/h of the first reading), not a guess.

# Least-squares slope of `Field` over the sample times, in units per hour;
# $null when there are fewer than two readings (or all at one time).
function Get-SoakSlope {
    param([object[]]$Samples, [string]$Field)
    $points = @($Samples | Where-Object { $null -ne $_ -and $null -ne $_.$Field -and $_.at })
    if ($points.Count -lt 2) { return $null }
    $format = [System.Globalization.CultureInfo]::InvariantCulture
    $t0 = [datetime]::Parse($points[0].at, $format)
    $n = 0
    $sumX = 0.0; $sumY = 0.0; $sumXY = 0.0; $sumXX = 0.0
    foreach ($p in $points) {
        $x = ([datetime]::Parse($p.at, $format) - $t0).TotalHours
        $y = [double]$p.$Field
        if (-not [double]::IsNaN($y) -and -not [double]::IsInfinity($y)) {
            $n++
            $sumX += $x; $sumY += $y; $sumXY += $x * $y; $sumXX += $x * $x
        }
    }
    if ($n -lt 2) { return $null }
    $den = $n * $sumXX - $sumX * $sumX
    if ([math]::Abs($den) -lt 1e-12) { return $null }
    return ($n * $sumXY - $sumX * $sumY) / $den
}

# One soak line: first -> last, the slope in MB/h and as a percentage of the
# first reading per hour.
function Show-SoakField {
    param([object[]]$Samples, [string]$Label, [string]$Field)
    $points = @($Samples | Where-Object { $null -ne $_ -and $null -ne $_.$Field })
    if ($points.Count -eq 0) {
        Write-Host ("  {0}: no samples" -f $Label)
        return
    }
    $first = [double]$points[0].$Field
    $last = [double]$points[$points.Count - 1].$Field
    $slope = Get-SoakSlope $Samples $Field
    $slopeText = if ($null -ne $slope) { '{0:+0.0;-0.0;0.0} MB/h' -f $slope } else { '-' }
    $pctText = if ($null -ne $slope -and $first -gt 0) { '{0:+0.0;-0.0;0.0} %/h' -f (($slope / $first) * 100.0) } else { '-' }
    Write-Host ("  {0}: {1:N1} -> {2:N1} MB (slope {3}, {4})" -f $Label, $first, $last, $slopeText, $pctText)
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

# A soak (-Soak <minutes>) loops the single run above while a background watcher
# samples the game process; the dedicated log file is set before the loop so
# the watcher can tail it like ab.ps1's per-run logs.
$soakLog = $null
$soakSamplesFile = $null
$soakJson = $null
$soakJob = $null
$soakRuns = 0
$soakEnd = $null
if ($Soak -gt 0) {
    if ($Bookmark) {
        throw '-Soak measures the automated benchmark: -Bookmark has no fixed route to soak.'
    }
    $stamp = Get-Date -Format 'yyyyMMdd-HHmmss'
    New-Item -ItemType Directory -Force $logsDir | Out-Null
    $soakLog = Join-Path $logsDir "soak-$stamp.log"
    $soakSamplesFile = Join-Path $logsDir "soak-$stamp.samples.ndjson"
    $soakJson = Join-Path $logsDir "soak-$stamp.samples.json"
    $envOverrides['VICTORY_LOG_FILE'] = $soakLog
    $soakEnd = (Get-Date).AddMinutes($Soak)
    Remove-Item -LiteralPath $soakSamplesFile -Force -ErrorAction SilentlyContinue
    Write-Host "Soak: $Soak min of repeated runs, log $soakLog, a sample every ${SoakEveryS}s (stop early: Ctrl+C)" -ForegroundColor Cyan
    $soakJob = Start-Job -ScriptBlock {
        param([string]$LogFile, [string]$SampleFile, [int]$EveryS, [long]$UntilTicks)
        # The child PowerShell keeps the system culture: pin its numbers too.
        [System.Threading.Thread]::CurrentThread.CurrentCulture = [System.Globalization.CultureInfo]::InvariantCulture
        while ([DateTime]::UtcNow.Ticks -lt $UntilTicks) {
            $proc = Get-Process -Name victory -ErrorAction SilentlyContinue | Select-Object -First 1
            $vramMb = $null
            $vramLine = $null
            if (Test-Path -LiteralPath $LogFile) {
                $line = Get-Content -LiteralPath $LogFile -Tail 400 -ErrorAction SilentlyContinue |
                    Where-Object { $_ -match 'video memory|VRAM|the card''s memory' } |
                    Select-Object -Last 1
                if ($line) {
                    $vramLine = $line.Trim()
                    # The lines the layer writes: "local VRAM: budget=.. used=N MB",
                    # "video memory policy ... in use N MB" and the others line's
                    # "N MB of it ours"; any other N MB is a last resort.
                    if ($line -match 'used=([0-9]+)\s*MB') { $vramMb = [double]$Matches[1] }
                    elseif ($line -match 'in use ([0-9]+)\s*MB') { $vramMb = [double]$Matches[1] }
                    elseif ($line -match '([0-9]+)\s*MB of it ours') { $vramMb = [double]$Matches[1] }
                    elseif ($line -match '([0-9.]+)\s*MB') { $vramMb = [double]$Matches[1] }
                }
            }
            [PSCustomObject]@{
                at             = (Get-Date).ToString('o')
                working_set_mb = if ($proc) { [math]::Round($proc.WorkingSet64 / 1MB, 1) } else { $null }
                private_mb     = if ($proc) { [math]::Round($proc.PrivateMemorySize64 / 1MB, 1) } else { $null }
                vram_mb        = $vramMb
                vram_line      = $vramLine
            } | ConvertTo-Json -Compress | Add-Content -LiteralPath $SampleFile
            Start-Sleep -Seconds ([Math]::Max(1, $EveryS))
        }
    } -ArgumentList $soakLog, $soakSamplesFile, $SoakEveryS, $soakEnd.ToUniversalTime().Ticks
}

try {
    if ($soakLog) {
        while ((Get-Date) -lt $soakEnd) {
            $soakRuns++
            $left = [math]::Round(($soakEnd - (Get-Date)).TotalMinutes, 1)
            Write-Host "Soak run ${soakRuns} at $(Get-Date -Format 'HH:mm:ss') ($left min left)" -ForegroundColor Cyan
            & $playScript @playArgs
        }
    } else {
        & $playScript @playArgs
    }
} finally {
    if ($Gpu) {
        if ($hadPrevAdapter) {
            $env:VICTORY_D3D12_ADAPTER = $prevAdapter
        } else {
            Remove-Item Env:VICTORY_D3D12_ADAPTER -ErrorAction SilentlyContinue
        }
    }
}

if ($soakJob) {
    Stop-Job $soakJob -ErrorAction SilentlyContinue
    Remove-Job $soakJob -Force -ErrorAction SilentlyContinue
}

if ($soakLog) {
    $samples = @()
    if (Test-Path -LiteralPath $soakSamplesFile) {
        $samples = @(Get-Content -LiteralPath $soakSamplesFile | ForEach-Object {
            try { $_ | ConvertFrom-Json } catch { }
        })
    }
    Write-Host ""
    Write-Host "Soak summary: $soakRuns run(s) in $Soak min, $($samples.Count) sample(s)" -ForegroundColor Cyan
    Show-SoakField $samples 'working set' 'working_set_mb'
    Show-SoakField $samples 'private' 'private_mb'
    Show-SoakField $samples 'VRAM (latest line)' 'vram_mb'
    if ($samples.Count -gt 0) {
        $samples | ConvertTo-Json -Depth 4 | Set-Content -LiteralPath $soakJson -Encoding utf8
        Write-Host "Soak samples: $soakJson" -ForegroundColor Green
    }
    if (Test-Path -LiteralPath $soakLog) {
        Parse-BenchLog -Path $soakLog
    }
} elseif (-not $Bookmark) {
    $after = Get-ChildItem -Path $logsDir -Filter 'play-*.log' -ErrorAction SilentlyContinue |
        Where-Object { $beforeLogs -notcontains $_.FullName } |
        Sort-Object LastWriteTime -Descending | Select-Object -First 1
    if ($after) {
        Parse-BenchLog -Path $after.FullName
    }
}
