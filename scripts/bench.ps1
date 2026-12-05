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
         67 mph noclip streaming cruise in one run, then exits cleanly and prints
         a per-spot performance summary table from the log.

         -Repeats N runs the measured lap N times (default 1) and prints an aggregate
         table: every spot's per-lap values and the median across the laps for avg fps,
         p95/p99, 1%-low and frame/prep ms. A lap that translated shaders during the
         spots or lost the device is flagged and left out of the median (its numbers are
         still shown). -TimeoutMin bounds a measured lap (default 20 minutes): each lap
         runs in a child pwsh, and when it overruns its process tree and the title are
         killed, whatever log exists is parsed, the lap is marked timed_out and the exit
         code is 5. -WarmRetry: when a measured lap translated shaders during the spots,
         run the -Warm pre-steps once and repeat that lap once; a clean retry replaces
         the lap (the warnings say what happened).

      A measured lap is only comparable if it did not translate shaders or make pipelines
      while it ran: a new VICTORY_* switch (or a new build) changes the shader cache key,
      so the first lap with it does that work during loading (black frames, compile stalls).
      The summary warns when shaders were translated while the spots were measured. Pass
      -Warm to translate every shader for these settings (play.ps1 -Shaders) and make the
      pipelines earlier runs drew with (play.ps1 -Warm) before the measured laps.

      Note: play.ps1 turns on -GpuOpt by default, which sets VICTORY_SHADER_OPT=255.
      Passing -More @{VICTORY_SHADER_OPT='...'} replaces that value entirely, so include
      the bits you want (255 + the pass) rather than the bare translator default; the
      preflight prints this note when -More carries VICTORY_SHADER_OPT.

      Preflight (before launching; warnings only, it always continues): a running
      game_scarlett_master/victory process; a power plan that is not High
      performance/Ultimate; with -Warm, a missing known-pipelines.bin (then
      "victory warm --used" may do nothing until a run with VICTORY_PIPELINE_BOOK=1
      has written it), and -More with VICTORY_SHADER_OPT as above.

      3. Log-only analysis (-ParseLog <path>):
         Parses an existing play-*.log containing BENCH_SPOT_START / BENCH_SPOT_END
         markers and prints the per-spot summary table without launching the game.

      4. Log comparison (-Compare <base.log> <other.log>):
         Parses two logs (the same parser as the summary), matches the spots by name and
         prints base / other / delta for avg fps, p95, p99 and 1%-low. A spot is marked
         when a lap translated shaders while the spots ran (or lost the device), since
         its numbers are then not comparable. No game is launched.

    Exit codes: 0 clean; 1 usage error; 2 no spots parsed; 3 shaders translated during
    the spots; 4 device removed; 5 a measured lap timed out.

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
    # Three measured laps of the same spots; the aggregate reports the median of the clean ones:
    scripts\bench.ps1 -Exe C:\path\to\your\title.exe -Repeats 3

.EXAMPLE
    # Bound every measured lap at 10 minutes and retry a lap that translates shaders:
    scripts\bench.ps1 -Exe C:\path\to\your\title.exe -Warm -Repeats 2 -TimeoutMin 10 -WarmRetry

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
    # Compare two logs offline (base first, other second); no game run:
    scripts\bench.ps1 -Compare old.log new.log

.EXAMPLE
    # Translate shaders and warm pipelines for the same switches first, then measure
    # (avoids a first lap that compiles while it loads):
    scripts\bench.ps1 -Exe C:\path\to\your\title.exe -Warm
#>
param(
    [string]$Exe,
    [string]$Config,
    [switch]$Bookmark,
    [switch]$ParseLog,
    [string]$LogPath,
    [switch]$Compare,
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
    [switch]$Warm,
    [switch]$WarmRetry,
    [ValidateRange(1, 100)][int]$Repeats = 1,
    [double]$TimeoutMin = 20,
    [hashtable]$More = @{}
)

$ErrorActionPreference = 'Stop'
$script:exitCode = 0   # 0 clean, 2 no spots parsed, 3 shaders translated during spots, 4 device removed, 5 timed out
$script:gpuAsked = $Gpu
$logsDir = Join-Path $env:LOCALAPPDATA 'ReVIctory\logs'
$defaultBookmarks = Join-Path $env:LOCALAPPDATA 'ReVIctory\bench_bookmarks.toml'
$playScript = Join-Path $PSScriptRoot 'play.ps1'

if ($TimeoutMin -le 0) {
    Write-Host "-TimeoutMin must be a positive number of minutes (fractional allowed)." -ForegroundColor Red
    exit 1
}

# Exit codes only ever grow: 5 (timed out) > 4 (device removed) > 3 (shaders translated
# during the spots) > 2 (no spots parsed) > 0.
function Set-BenchExitCode {
    param([int]$Code)
    if ($Code -gt $script:exitCode) { $script:exitCode = $Code }
}

function Get-BenchMedian {
    param($Values)
    $v = @($Values | Where-Object { $null -ne $_ } | Sort-Object)
    if ($v.Count -eq 0) { return $null }
    $n = $v.Count
    if ($n % 2 -eq 1) {
        $x = $v[[int](($n - 1) / 2)]
        return [double]$x
    }
    $a = $v[[int]($n / 2) - 1]
    $b = $v[[int]($n / 2)]
    return ([double]$a + [double]$b) / 2.0
}

function Get-BenchAverage {
    param($Values)
    $v = @($Values | Where-Object { $null -ne $_ })
    if ($v.Count -eq 0) { return $null }
    return [double](($v | Measure-Object -Average).Average)
}

function Format-BenchNumber {
    param($Value, [string]$Format = 'N1')
    if ($null -eq $Value) { return '-' }
    return (('{0:' + $Format + '}') -f $Value)
}

# Parse one play-*.log. Everything downstream (-ParseLog, the per-lap summary,
# -Compare, -Repeats and the scorecard) goes through this one parser, so all of
# them count shader translations during the spots the same way.
function Get-BenchSpots {
    param([string]$Path)

    $result = [PSCustomObject]@{
        Path                    = $Path
        Exists                  = $false
        Spots                   = @()
        TranslationsDuringSpots = 0
        DeviceRemoved           = $false
    }
    if (-not (Test-Path -LiteralPath $Path)) { return $result }
    $result.Exists = $true
    $lines = Get-Content -Path $Path
    $spots = [System.Collections.Generic.List[object]]::new()
    $cur = $null
    $lineNo = 0
    $firstSpotLine = $null
    $lastSpotEndLine = $null
    $cacheSamples = [System.Collections.Generic.List[object]]::new()
    $deviceRemoved = $false

    foreach ($line in $lines) {
        $lineNo++
        if ($line -match 'shaders from the cache and translated so far.*misses=(\d+)') {
            $cacheSamples.Add([PSCustomObject]@{ Line = $lineNo; Misses = [int]$Matches[1] })
        }
        if ($line -match 'BENCH_SPOT_START.*spot=(\S+)' -or $line -match 'spot=(\S+).*BENCH_SPOT_START') {
            if ($null -eq $firstSpotLine) { $firstSpotLine = $lineNo }
            $cur = [PSCustomObject]@{
                Spot        = $Matches[1].Trim('"')
                AvgFpsEnd   = $null
                DurationS   = $null
                Frames      = $null
                Fps         = [System.Collections.Generic.List[double]]::new()
                FrameMs     = [System.Collections.Generic.List[double]]::new()
                PrepMs      = [System.Collections.Generic.List[double]]::new()
                ThinStallMs = [System.Collections.Generic.List[double]]::new()
                WatchMs     = [System.Collections.Generic.List[double]]::new()
                RefreshMs   = [System.Collections.Generic.List[double]]::new()
                Draws       = [System.Collections.Generic.List[double]]::new()
                Pacing      = [System.Collections.Generic.List[object]]::new()
            }
            continue
        }
        if ($null -eq $cur) { continue }

        if ($line -match 'BENCH_SPOT_END') {
            if ($line -match 'elapsed_s=([0-9.]+)') { $cur.DurationS = [double]$Matches[1] }
            if ($line -match 'frames=([0-9]+)') { $cur.Frames = [int]$Matches[1] }
            if ($line -match 'avg_fps=([0-9.]+)') { $cur.AvgFpsEnd = [double]$Matches[1] }
            $lastSpotEndLine = $lineNo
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
        if ($line -match 'frame pacing: n=([0-9]+) p50=([0-9.]+)ms p95=([0-9.]+)ms p99=([0-9.]+)ms .*1%low=([0-9.]+)fps') {
            $cur.Pacing.Add([PSCustomObject]@{ n = [int]$Matches[1]; p95 = [double]$Matches[3]; p99 = [double]$Matches[4]; low1 = [double]$Matches[5] })
        }
        if ($line -match 'device removed|DXGI_ERROR_DEVICE_REMOVED|0x887A000[0-9A-Fa-f]|0x887A0006') {
            $deviceRemoved = $true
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

    if ($spots.Count -eq 0) { return $result }

    # Shader/pipeline work during the measured lap (a new VICTORY_* switch or build
    # changes the cache key) makes its numbers incomparable: report how many shaders
    # were translated between the first spot start and the last spot end.
    $translationsDuringSpots = 0
    if ($null -ne $firstSpotLine -and $cacheSamples.Count -gt 0) {
        $before = @($cacheSamples | Where-Object { $_.Line -le $firstSpotLine } | Select-Object -Last 1)
        if ($before.Count -eq 0) { $before = @($cacheSamples | Select-Object -First 1) }
        $after = @($cacheSamples | Where-Object { $_.Line -le $lastSpotEndLine } | Select-Object -Last 1)
        if ($before.Count -gt 0 -and $after.Count -gt 0) {
            $translationsDuringSpots = [Math]::Max(0, [int]$after[0].Misses - [int]$before[0].Misses)
        }
    }
    $result.Spots = @($spots)
    $result.DeviceRemoved = $deviceRemoved
    $result.TranslationsDuringSpots = $translationsDuringSpots
    return $result
}

# Raw numbers of one spot (the summary formats these, -Compare and -Repeats
# need them as numbers to subtract and to take medians across laps).
function Get-BenchSpotStats {
    param($Spot)
    [PSCustomObject]@{
        Spot        = $Spot.Spot
        Sec         = $Spot.DurationS
        AvgFps      = if ($null -ne $Spot.AvgFpsEnd) { [double]$Spot.AvgFpsEnd } else { Get-BenchAverage $Spot.Fps }
        FrameMs     = Get-BenchAverage $Spot.FrameMs
        PrepMs      = Get-BenchAverage $Spot.PrepMs
        ThinStallMs = Get-BenchAverage $Spot.ThinStallMs
        WatchMs     = Get-BenchAverage $Spot.WatchMs
        RefreshMs   = Get-BenchAverage $Spot.RefreshMs
        Draws       = Get-BenchAverage $Spot.Draws
        P95ms       = Get-BenchMedian @($Spot.Pacing | ForEach-Object { $_.p95 })
        P99ms       = Get-BenchMedian @($Spot.Pacing | ForEach-Object { $_.p99 })
        Low1Fps     = Get-BenchMedian @($Spot.Pacing | ForEach-Object { $_.low1 })
    }
}

function Format-BenchStatsRow {
    param($Stats)
    [PSCustomObject]@{
        Spot        = $Stats.Spot
        Sec         = Format-BenchNumber $Stats.Sec
        AvgFPS      = Format-BenchNumber $Stats.AvgFps
        FrameMs     = Format-BenchNumber $Stats.FrameMs
        PrepMs      = Format-BenchNumber $Stats.PrepMs
        ThinStallMs = Format-BenchNumber $Stats.ThinStallMs
        WatchMs     = Format-BenchNumber $Stats.WatchMs
        RefreshMs   = Format-BenchNumber $Stats.RefreshMs
        Draws       = Format-BenchNumber $Stats.Draws 'N0'
        P95ms       = Format-BenchNumber $Stats.P95Ms
        P99ms       = Format-BenchNumber $Stats.P99Ms
        Low1Fps     = Format-BenchNumber $Stats.Low1Fps
    }
}

# The one-lap table. Returns the exit code this lap alone stands for: 2 no spots,
# 3 shaders translated during the spots, 4 device removed, else 0.
function Write-BenchSummary {
    param($Parse, [string]$LapLabel = '')

    if (-not $Parse.Exists) {
        Write-Host "Log file not found: $($Parse.Path)" -ForegroundColor Red
        return 0
    }
    if ($Parse.Spots.Count -eq 0) {
        Write-Host "No BENCH_SPOT_START / BENCH_SPOT_END markers found in $($Parse.Path)" -ForegroundColor Yellow
        return 2
    }

    $code = 0
    if ($Parse.DeviceRemoved) { $code = 4 }
    if ($Parse.TranslationsDuringSpots -gt 0) {
        if ($code -eq 0) { $code = 3 }
        Write-Host ""
        Write-Host ("WARNING: {0} shaders were translated while the spots ran - this lap's numbers are not comparable. " -f $Parse.TranslationsDuringSpots) -ForegroundColor Yellow
        Write-Host "A new VICTORY_* switch (or a new build) changes the shader cache key; re-run, or pass -Warm." -ForegroundColor Yellow
    }

    $title = if ($LapLabel) { "Benchmark summary ($LapLabel): " } else { "Benchmark summary: " }
    Write-Host ""
    Write-Host ($title + $Parse.Path) -ForegroundColor Cyan
    $rows = foreach ($s in $Parse.Spots) { Format-BenchStatsRow (Get-BenchSpotStats $s) }
    $rows | Format-Table -AutoSize | Out-Host
    return $code
}

# A machine-readable scorecard and a zip of it with the log, for attaching to a
# PR or a bug report. Called once per parsed lap (one log each) for -Repeats.
function Write-BenchReport {
    param($Parse)
    if (-not $Report -or $Parse.Spots.Count -eq 0) { return }
    $Path = $Parse.Path
    $translationsDuringSpots = $Parse.TranslationsDuringSpots
    $spots = $Parse.Spots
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
    $gpuInfo = @(Get-CimInstance Win32_VideoController -ErrorAction SilentlyContinue |
        Where-Object { $_.Name -notmatch 'Microsoft Basic' } | Select-Object -First 1)
    $hashOf = { param($p) if ($p -and (Test-Path -LiteralPath $p)) { (Get-FileHash -LiteralPath $p -Algorithm SHA256).Hash } else { $null } }
    $layer = Join-Path (Split-Path -Parent $PSScriptRoot) ('target\' + $Build + '\victory.exe')
    $git = try { (git -C (Split-Path -Parent $PSScriptRoot) rev-parse --short HEAD 2>$null) } catch { $null }
    $envs = @{}
    Get-ChildItem Env: | Where-Object { $_.Name -like 'VICTORY_*' } | ForEach-Object { $envs[$_.Name] = $_.Value }
    foreach ($k in $More.Keys) { $envs[$k] = $More[$k] }
    $os = try { (Get-CimInstance Win32_OperatingSystem -ErrorAction SilentlyContinue) } catch { $null }
    $cpu = try { (Get-CimInstance Win32_Processor -ErrorAction SilentlyContinue | Select-Object -First 1) } catch { $null }
    $report = [PSCustomObject]@{
        generated = (Get-Date).ToString('o')
        log       = (Resolve-Path -LiteralPath $Path).Path
        title     = if ($Exe) { $Exe } else { $null }
        title_sha256 = & $hashOf $Exe
        layer     = $layer
        layer_sha256 = & $hashOf $layer
        git       = $git
        build     = $Build
        config    = if ($Config) { $Config } else { $null }
        gpu       = if ($gpuInfo) { $gpuInfo.Name } else { $null }
        driver    = if ($gpuInfo) { $gpuInfo.DriverVersion } else { $null }
        gpu_requested = if ($script:gpuAsked) { $script:gpuAsked } else { $null }
        os        = if ($os) { $os.Caption + ' ' + $os.Version } else { $null }
        cpu       = if ($cpu) { $cpu.Name.Trim() } else { $null }
        ram_gb    = if ($os) { [Math]::Round($os.TotalVisibleMemorySize / 1MB, 1) } else { $null }
        switches  = $envs
        spots     = @($reportSpots)
        translations_during_spots = $translationsDuringSpots
        exit_code = $script:exitCode
    }
    $json = [System.IO.Path]::ChangeExtension($Path, '.scorecard.json')
    $zip = [System.IO.Path]::ChangeExtension($Path, '.scorecard.zip')
    $report | ConvertTo-Json -Depth 6 | Set-Content -LiteralPath $json -Encoding utf8
    if (Test-Path -LiteralPath $zip) { Remove-Item -LiteralPath $zip -Force }
    Compress-Archive -LiteralPath $json, $Path -DestinationPath $zip
    Write-Host "Scorecard: $json" -ForegroundColor Green
    Write-Host "Report zip: $zip" -ForegroundColor Green
}

function Format-BenchDelta {
    param($Base, $Other)
    if ($null -eq $Base -or $null -eq $Other) { return '-' }
    return ('{0:+0.0;-0.0;0.0}' -f ([double]$Other - [double]$Base))
}

# Offline -Compare: the same parser as the summary, spots matched by name.
function Show-BenchComparison {
    param([string]$BasePath, [string]$OtherPath)

    $base = Get-BenchSpots -Path $BasePath
    $other = Get-BenchSpots -Path $OtherPath
    $bad = $false
    if (-not $base.Exists) { Write-Host "Log file not found: $BasePath" -ForegroundColor Red; $bad = $true }
    if (-not $other.Exists) { Write-Host "Log file not found: $OtherPath" -ForegroundColor Red; $bad = $true }
    if ($bad) { return 1 }
    if ($base.Spots.Count -eq 0) {
        Write-Host "No BENCH_SPOT_START / BENCH_SPOT_END markers found in $BasePath" -ForegroundColor Yellow
        $bad = $true
    }
    if ($other.Spots.Count -eq 0) {
        Write-Host "No BENCH_SPOT_START / BENCH_SPOT_END markers found in $OtherPath" -ForegroundColor Yellow
        $bad = $true
    }
    if ($bad) { return 2 }

    $dirty = $false
    if ($base.TranslationsDuringSpots -gt 0) {
        Write-Host ("WARNING: the base lap translated {0} shaders while the spots ran - its numbers are not comparable." -f $base.TranslationsDuringSpots) -ForegroundColor Yellow
        $dirty = $true
    }
    if ($other.TranslationsDuringSpots -gt 0) {
        Write-Host ("WARNING: the other lap translated {0} shaders while the spots ran - its numbers are not comparable." -f $other.TranslationsDuringSpots) -ForegroundColor Yellow
        $dirty = $true
    }
    if ($base.DeviceRemoved) { Write-Host "WARNING: the base lap had a device removal." -ForegroundColor Yellow }
    if ($other.DeviceRemoved) { Write-Host "WARNING: the other lap had a device removal." -ForegroundColor Yellow }
    $markDirty = $dirty -or $base.DeviceRemoved -or $other.DeviceRemoved

    $baseStats = @{}
    foreach ($s in $base.Spots) {
        if (-not $baseStats.ContainsKey($s.Spot)) { $baseStats[$s.Spot] = Get-BenchSpotStats $s }
    }
    $otherStats = @{}
    foreach ($s in $other.Spots) {
        if (-not $otherStats.ContainsKey($s.Spot)) { $otherStats[$s.Spot] = Get-BenchSpotStats $s }
    }
    $names = [System.Collections.Generic.List[string]]::new()
    foreach ($s in $base.Spots) { if (-not $names.Contains($s.Spot)) { $names.Add($s.Spot) } }
    foreach ($s in $other.Spots) { if (-not $names.Contains($s.Spot)) { $names.Add($s.Spot) } }

    $metrics = @(
        [PSCustomObject]@{ Key = 'AvgFps'; Label = 'avg fps' }
        [PSCustomObject]@{ Key = 'P95ms'; Label = 'p95 ms' }
        [PSCustomObject]@{ Key = 'P99ms'; Label = 'p99 ms' }
        [PSCustomObject]@{ Key = 'Low1Fps'; Label = '1%-low fps' }
    )
    Write-Host ""
    Write-Host "Benchmark comparison:" -ForegroundColor Cyan
    Write-Host "  base:  $BasePath" -ForegroundColor Cyan
    Write-Host "  other: $OtherPath" -ForegroundColor Cyan
    Write-Host ""
    $rows = [System.Collections.Generic.List[object]]::new()
    foreach ($name in $names) {
        $b = $baseStats[$name]
        $o = $otherStats[$name]
        $spotLabel = if ($markDirty) { $name + ' !' } else { $name }
        foreach ($metric in $metrics) {
            $bv = if ($b) { $b.($metric.Key) } else { $null }
            $ov = if ($o) { $o.($metric.Key) } else { $null }
            $rows.Add([PSCustomObject]@{
                Spot  = $spotLabel
                Metric = $metric.Label
                Base  = Format-BenchNumber $bv
                Other = Format-BenchNumber $ov
                Delta = Format-BenchDelta $bv $ov
            })
        }
    }
    $rows | Format-Table -AutoSize | Out-Host
    if ($markDirty) {
        Write-Host "! = a lap translated shaders during the spots (or lost the device): its numbers are not comparable." -ForegroundColor Yellow
    }
    Write-Host "Delta = other - base (positive is better for fps, worse for ms)." -ForegroundColor DarkGray
    return 0
}

# Where the shader cache and the pipeline book live: VICTORY_CACHE_DIR / the
# config's [paths].cache_dir if given, else %LOCALAPPDATA%\revictory\cache.
function Get-BenchCacheDir {
    param([hashtable]$Overrides)
    if ($Overrides -and $Overrides.ContainsKey('VICTORY_CACHE_DIR') -and $Overrides['VICTORY_CACHE_DIR']) {
        return [string]$Overrides['VICTORY_CACHE_DIR']
    }
    if ($env:VICTORY_CACHE_DIR) { return $env:VICTORY_CACHE_DIR }
    $toml = if ($env:VICTORY_CONFIG) { $env:VICTORY_CONFIG } else { Join-Path (Split-Path -Parent $PSScriptRoot) 'victory.toml' }
    if (Test-Path -LiteralPath $toml) {
        $hit = Select-String -Path $toml -Pattern '^\s*cache_dir\s*=\s*[''"](.+?)[''"]' -ErrorAction SilentlyContinue | Select-Object -Last 1
        if ($hit) { return $hit.Matches[0].Groups[1].Value }
    }
    return (Join-Path $env:LOCALAPPDATA 'revictory\cache')
}

function Invoke-BenchPreflight {
    param([hashtable]$Overrides, [switch]$Warm)
    $warnings = [System.Collections.Generic.List[string]]::new()

    $running = @(Get-Process -Name 'game_scarlett_master', 'victory' -ErrorAction SilentlyContinue)
    if ($running.Count -gt 0) {
        $names = ($running | ForEach-Object { '{0} ({1})' -f $_.ProcessName, $_.Id }) -join ', '
        $warnings.Add(('a title/victory process is already running ({0}); stop it first: the lap would measure next to it and the title may write over the log' -f $names))
    }

    $plan = $null
    try { $plan = ((& powercfg /getactivescheme 2>$null) -join ' ').Trim() } catch { $plan = $null }
    if ($plan) {
        $guid = ''
        if ($plan -match 'GUID:\s*([0-9a-fA-F-]{36})') { $guid = $Matches[1].ToLowerInvariant() }
        $high = @('8c5e7fda-e8bf-4a96-9a85-a6e23a8c635c', 'e9a42b02-d5df-448d-aa00-03f14749eb61')
        $isHigh = ($high -contains $guid) -or ($plan -match 'high performance|ultimate')
        if (-not $isHigh) {
            $warnings.Add(('the active power plan is not High performance/Ultimate ({0}); frame times may be higher and less steady - "powercfg /setactive SCHEME_MIN" selects High performance' -f $plan))
        }
    }

    if ($Warm) {
        $cacheDir = Get-BenchCacheDir -Overrides $Overrides
        $book = Join-Path $cacheDir 'pipelines\known-pipelines.bin'
        if (-not (Test-Path -LiteralPath $book)) {
            $warnings.Add(('no pipeline book at {0}: -Warm''s pipeline step (victory warm --used) may do nothing until a run with VICTORY_PIPELINE_BOOK=1 has written it (play.ps1 -Fast sets it)' -f $book))
        }
    }

    if ($Overrides -and $Overrides.ContainsKey('VICTORY_SHADER_OPT')) {
        $warnings.Add(('VICTORY_SHADER_OPT is passed with -More, so it replaces -GpuOpt''s 255 entirely; include the bits you want (255 + the pass), not only the pass (now: {0})' -f $Overrides['VICTORY_SHADER_OPT']))
    }

    if ($warnings.Count -gt 0) {
        Write-Host ""
        Write-Host "Preflight (warnings only; continuing):" -ForegroundColor Cyan
        foreach ($w in $warnings) { Write-Host ("WARNING: " + $w) -ForegroundColor Yellow }
    }
}

function ConvertTo-BenchPsString {
    param([string]$Text)
    return "'" + $Text.Replace("'", "''") + "'"
}

# The measured lap runs in a child pwsh (so the watchdog can kill its whole tree):
# play.ps1 gets the exact same switches and -More hashtable this script would pass.
function New-BenchChildScript {
    param([string]$PlayScript, [hashtable]$PlayArgs)
    $invoke = [System.Collections.Generic.List[string]]::new()
    $invoke.Add('& ' + (ConvertTo-BenchPsString $PlayScript))
    $invoke.Add('-Exe ' + (ConvertTo-BenchPsString ([string]$PlayArgs.Exe)))
    $invoke.Add('-Build ' + [string]$PlayArgs.Build)
    if ($PlayArgs.SkipIntro) { $invoke.Add('-SkipIntro') }
    if ($PlayArgs.Log) { $invoke.Add('-Log') }
    foreach ($name in @('RayTracing', 'Safe', 'Nvidia', 'NoNvidia')) {
        if ($PlayArgs.ContainsKey($name) -and $PlayArgs[$name]) { $invoke.Add('-' + $name) }
    }
    $pairs = @()
    if ($PlayArgs.ContainsKey('More') -and $PlayArgs.More) {
        foreach ($k in ($PlayArgs.More.Keys | Sort-Object)) {
            $pairs += ((ConvertTo-BenchPsString $k) + ' = ' + (ConvertTo-BenchPsString ([string]$PlayArgs.More[$k])))
        }
    }
    $invoke.Add($(if ($pairs.Count -gt 0) { '-More @{ ' + ($pairs -join '; ') + ' }' } else { '-More @{}' }))
    $body = @(
        '# Temporary child script of scripts\bench.ps1: one measured lap (deleted after the lap).'
        '$ErrorActionPreference = ''Continue'''
        ($invoke -join ' ')
        ''
        '# play.ps1 exits on its own usage errors; a normal lap ends with victory.exe''s code.'
        '# Either way the summary judges the lap from its log; the code is only a diagnostic.'
        'exit $LASTEXITCODE'
    )
    return ($body -join "`r`n")
}

function Stop-BenchProcessTree {
    param([int]$TreeId)
    try { & taskkill /T /F /PID $TreeId *> $null } catch { }
    # The title and the layer can outlive the tree (the layer starts the title, and a
    # crashed host leaves it behind): stop them by name too.
    foreach ($name in @('game_scarlett_master', 'victory')) {
        Get-Process -Name $name -ErrorAction SilentlyContinue |
            ForEach-Object { try { Stop-Process -Id $_.Id -Force -ErrorAction Stop } catch { } }
    }
}

# Runs play.ps1 in a child pwsh with a real watchdog. Wait-Process with the timeout;
# on expiry the process tree is killed (taskkill /T /F) plus any title/victory left.
function Invoke-BenchChild {
    param([hashtable]$PlayArgs, [double]$TimeoutMin, [string]$Label = '')
    $result = [PSCustomObject]@{
        TimedOut = $false
        ExitCode = $null
        Script   = $null
        Seconds  = 0.0
    }
    $child = Join-Path ([System.IO.Path]::GetTempPath()) ('revictory-bench-' + [guid]::NewGuid().ToString('N') + '.ps1')
    $result.Script = $child
    Set-Content -LiteralPath $child -Value (New-BenchChildScript -PlayScript $playScript -PlayArgs $PlayArgs) -Encoding utf8
    $started = Get-Date
    try {
        $pwshPath = $null
        $pwshCmd = Get-Command pwsh -ErrorAction SilentlyContinue
        if ($pwshCmd) { $pwshPath = $pwshCmd.Source }
        if (-not $pwshPath) { try { $pwshPath = (Get-Process -Id $PID).Path } catch { $pwshPath = $null } }
        if (-not $pwshPath) { $pwshPath = 'pwsh' }
        $childArg = if ($child -match '\s') { '"' + $child + '"' } else { $child }
        $proc = Start-Process -FilePath $pwshPath -ArgumentList @('-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', $childArg) -PassThru -NoNewWindow
        # Wait-Process takes its -Timeout in seconds (at most 32767): wait in chunks
        # against a deadline, so any -TimeoutMin value works and a quick exit is not
        # mistaken for a timeout.
        $deadline = (Get-Date).AddMinutes($TimeoutMin)
        while ($true) {
            if ($proc.HasExited) { break }
            $remaining = [int][Math]::Ceiling(($deadline - (Get-Date)).TotalSeconds)
            if ($remaining -le 0) { $result.TimedOut = $true; break }
            $chunk = [Math]::Min($remaining, 3600)
            try {
                Wait-Process -Id $proc.Id -Timeout $chunk -ErrorAction Stop
                break
            } catch {
                if ($proc.HasExited) { break }
                # Wait-Process also errors when the process ended between the check and
                # the wait: that is an exit, not a timeout. Give the Process object a
                # moment to record it.
                if ($_.Exception.Message -match 'Cannot find a process with the process identifier') {
                    try { $proc.WaitForExit(2000) | Out-Null } catch { }
                    if ($proc.HasExited) { break }
                }
                # A chunk shorter than the remaining time just loops; past the
                # deadline it is a real timeout.
                if ((Get-Date) -ge $deadline) { $result.TimedOut = $true; break }
            }
        }
        if ($result.TimedOut) {
            Write-Host ("Watchdog: {0} overran {1:N1} min - killing the process tree and the title." -f $(if ($Label) { $Label } else { 'the measured lap' }), $TimeoutMin) -ForegroundColor Red
            Stop-BenchProcessTree -TreeId $proc.Id
            # Let the log writer flush what it has before the file is read.
            Start-Sleep -Milliseconds 1500
        } else {
            try { $proc.WaitForExit() } catch { }
            $proc.Refresh()
            $result.ExitCode = $proc.ExitCode
        }
    } finally {
        $result.Seconds = [Math]::Round(((Get-Date) - $started).TotalSeconds, 1)
        Remove-Item -LiteralPath $child -Force -ErrorAction SilentlyContinue
    }
    return $result
}

function Invoke-BenchWarm {
    param([hashtable]$Pre)
    Write-Host "Warm-up: translating every shader for these settings (play.ps1 -Shaders) ..." -ForegroundColor Cyan
    & $playScript @Pre -Shaders
    Write-Host "Warm-up: making the pipelines earlier runs drew with (play.ps1 -Warm) ..." -ForegroundColor Cyan
    & $playScript @Pre -Warm
}

# One measured lap: the child run, the log it leaves behind, and that log parsed.
function Get-BenchLap {
    param([hashtable]$PlayArgs, [double]$TimeoutMin, [int]$Index, [int]$Total, [string]$Label)
    $before = @{}
    Get-ChildItem -Path $logsDir -Filter 'play-*.log' -ErrorAction SilentlyContinue |
        ForEach-Object { $before[$_.FullName] = $true }
    $run = Invoke-BenchChild -PlayArgs $PlayArgs -TimeoutMin $TimeoutMin -Label $Label
    $after = Get-ChildItem -Path $logsDir -Filter 'play-*.log' -ErrorAction SilentlyContinue |
        Where-Object { -not $before.ContainsKey($_.FullName) } |
        Sort-Object LastWriteTime -Descending | Select-Object -First 1
    $parse = if ($after) { Get-BenchSpots -Path $after.FullName } else { $null }
    $lap = [PSCustomObject]@{
        Index    = $Index
        Total    = $Total
        Label    = $Label
        TimedOut = $run.TimedOut
        ExitCode = $run.ExitCode
        Seconds  = $run.Seconds
        LogPath  = if ($after) { $after.FullName } else { $null }
        Parse    = $parse
        Code     = 0
    }
    return $lap
}

# -Repeats: the per-lap values and the median across the laps that are comparable
# (a lap that translated shaders during the spots or lost the device is excluded).
function Write-BenchAggregate {
    param($Laps, [int]$Repeats)
    if ($Laps.Count -le 1) { return }

    $excluded = [System.Collections.Generic.List[string]]::new()
    $valid = @{}
    foreach ($lap in $Laps) {
        $reason = $null
        if ($lap.TimedOut) { $reason = 'timed out' }
        elseif ($null -eq $lap.Parse -or -not $lap.Parse.Exists) { $reason = 'no log' }
        elseif ($lap.Parse.Spots.Count -eq 0) { $reason = 'no spots parsed' }
        elseif ($lap.Parse.TranslationsDuringSpots -gt 0) { $reason = ('translated {0} shaders during the spots' -f $lap.Parse.TranslationsDuringSpots) }
        elseif ($lap.Parse.DeviceRemoved) { $reason = 'device removed' }
        if ($reason) { $excluded.Add(('lap {0}: {1}' -f $lap.Index, $reason)) } else { $valid[$lap.Index] = $true }
    }

    Write-Host ""
    Write-Host ('Aggregate of {0} measured laps:' -f $Repeats) -ForegroundColor Cyan
    if ($excluded.Count -gt 0) {
        Write-Host ('Excluded from the median: ' + ($excluded -join '; ')) -ForegroundColor Yellow
    }
    if ($valid.Count -eq 0) {
        Write-Host "No lap was clean enough to aggregate (see above)." -ForegroundColor Yellow
        return
    }
    Write-Host ('Median across {0} clean lap(s); the Lap columns are each log''s own values (excluded laps are shown but not counted).' -f $valid.Count) -ForegroundColor DarkGray

    $names = [System.Collections.Generic.List[string]]::new()
    foreach ($lap in $Laps) {
        if ($lap.Parse) {
            foreach ($s in $lap.Parse.Spots) {
                if (-not $names.Contains($s.Spot)) { $names.Add($s.Spot) }
            }
        }
    }
    $metrics = @(
        [PSCustomObject]@{ Key = 'AvgFps'; Label = 'avg fps' }
        [PSCustomObject]@{ Key = 'P95ms'; Label = 'p95 ms' }
        [PSCustomObject]@{ Key = 'P99ms'; Label = 'p99 ms' }
        [PSCustomObject]@{ Key = 'Low1Fps'; Label = '1%-low fps' }
        [PSCustomObject]@{ Key = 'FrameMs'; Label = 'frame ms' }
        [PSCustomObject]@{ Key = 'PrepMs'; Label = 'prep ms' }
    )
    $rows = [System.Collections.Generic.List[object]]::new()
    foreach ($name in $names) {
        $statsPerLap = [object[]]::new($Laps.Count)
        for ($j = 0; $j -lt $Laps.Count; $j++) {
            $lap = $Laps[$j]
            if (-not $lap.Parse) { continue }
            $spot = $lap.Parse.Spots | Where-Object { $_.Spot -eq $name } | Select-Object -First 1
            if ($spot) { $statsPerLap[$j] = Get-BenchSpotStats $spot }
        }
        foreach ($metric in $metrics) {
            $row = [ordered]@{ Spot = $name; Metric = $metric.Label }
            for ($j = 0; $j -lt $Laps.Count; $j++) {
                $value = if ($statsPerLap[$j]) { $statsPerLap[$j].($metric.Key) } else { $null }
                $row['Lap ' + ($j + 1)] = Format-BenchNumber $value
            }
            $values = [System.Collections.Generic.List[double]]::new()
            for ($j = 0; $j -lt $Laps.Count; $j++) {
                if (-not $valid.ContainsKey($Laps[$j].Index)) { continue }
                if (-not $statsPerLap[$j]) { continue }
                $value = $statsPerLap[$j].($metric.Key)
                if ($null -ne $value) { $values.Add([double]$value) }
            }
            $row['Median'] = Format-BenchNumber (Get-BenchMedian $values)
            $rows.Add([PSCustomObject]$row)
        }
    }
    $rows | Format-Table -AutoSize | Out-Host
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
        $rows | Format-Table -AutoSize | Out-Host
    }
    exit 0
}

if ($Compare) {
    # `-Compare <base.log> <other.log>` (the two positional parameters are -Exe and
    # -Config) or the named spelling -Compare -Exe base.log -Config other.log.
    $baseLog = $Exe
    $otherLog = $Config
    if (-not $baseLog -or -not $otherLog) {
        Write-Host "-Compare needs two logs: scripts\bench.ps1 -Compare <base.log> <other.log>" -ForegroundColor Red
        exit 1
    }
    exit (Show-BenchComparison -BasePath $baseLog -OtherPath $otherLog)
}

if ($ParseLog -or $LogPath) {
    if (-not $LogPath -and $Exe -and (Test-Path -LiteralPath $Exe) -and $Exe -like '*.log') {
        # `-ParseLog <file>` binds <file> to -Exe (first positional); accept that spelling.
        $LogPath = $Exe
        $Exe = $null
    }
    if (-not $LogPath) {
        $latest = Get-ChildItem -Path $logsDir -Filter 'play-*.log' -ErrorAction SilentlyContinue |
            Sort-Object LastWriteTime -Descending | Select-Object -First 1
        if (-not $latest) {
            Write-Host "No play-*.log files found under $logsDir" -ForegroundColor Red
            exit 1
        }
        $LogPath = $latest.FullName
    }
    $parse = Get-BenchSpots -Path $LogPath
    Set-BenchExitCode (Write-BenchSummary -Parse $parse)
    Write-BenchReport -Parse $parse
    exit $script:exitCode
}

if (-not $Exe) {
    Write-Host "-Exe <path to game_scarlett_master.exe> is required (or pass -ParseLog, -Compare)." -ForegroundColor Red
    exit 1
}

$envOverrides = @{}
foreach ($k in $More.Keys) { $envOverrides[$k] = $More[$k] }
if ($Recomp -and -not $envOverrides.ContainsKey('VICTORY_RECOMP')) {
    $envOverrides['VICTORY_RECOMP'] = $Recomp
}

if ($Bookmark) {
    $envOverrides['VICTORY_BENCH_COORDS'] = '1'
    Write-Host "Bookmark mode: walk/drive to benchmark spots and press F9." -ForegroundColor Green
    Write-Host "Bookmarks append to: $defaultBookmarks" -ForegroundColor Green
    if ($Repeats -gt 1) {
        Write-Host "Note: -Repeats applies to measured laps; bookmark mode launches once." -ForegroundColor Yellow
    }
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

# The -Warm pre-steps: play.ps1's own -Shaders and -Warm with the same settings
# (also used by -WarmRetry when a measured lap translated shaders during the spots).
$warmPre = @{
    Exe   = $Exe
    Build = $Build
    More  = $envOverrides
}
if ($RayTracing) { $warmPre['RayTracing'] = $true }
if ($Safe) { $warmPre['Safe'] = $true }
if ($Nvidia) { $warmPre['Nvidia'] = $true }
if ($NoNvidia) { $warmPre['NoNvidia'] = $true }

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

$laps = [System.Collections.Generic.List[object]]::new()
try {
    Invoke-BenchPreflight -Overrides $envOverrides -Warm:(($Warm -or $WarmRetry) -and -not $Bookmark)

    if ($Warm -and -not $Bookmark) {
        Invoke-BenchWarm -Pre $warmPre
    }

    if ($Bookmark) {
        # Interactive: no measured lap, so no watchdog and no repeats.
        & $playScript @playArgs
    } else {
        for ($i = 1; $i -le $Repeats; $i++) {
            $label = if ($Repeats -gt 1) { 'lap ' + $i + '/' + $Repeats } else { 'lap' }
            if ($Repeats -gt 1) {
                Write-Host ""
                Write-Host ("Measured lap {0} of {1} ..." -f $i, $Repeats) -ForegroundColor Cyan
            }
            $lap = Get-BenchLap -PlayArgs $playArgs -TimeoutMin $TimeoutMin -Index $i -Total $Repeats -Label $label
            if ($lap.TimedOut) {
                Write-Host ("Watchdog: {0} timed out after {1:N1} min; the process tree and the title were killed, the partial log (if any) is parsed (exit code 5)." -f $label, $TimeoutMin) -ForegroundColor Red
            }
            if ($lap.Parse) {
                $lap.Code = Write-BenchSummary -Parse $lap.Parse -LapLabel $label
            } elseif (-not $lap.TimedOut) {
                if ($Repeats -gt 1) {
                    Write-Host ("No new play-*.log was found for {0}." -f $label) -ForegroundColor Yellow
                } elseif ($null -ne $lap.ExitCode -and $lap.ExitCode -ne 0) {
                    Write-Host ("No new play-*.log was found for {0} (play.ps1 exited with code {1})." -f $label, $lap.ExitCode) -ForegroundColor Yellow
                }
            }

            # -WarmRetry: a lap that translated shaders during the spots is repeated once,
            # after the -Warm pre-steps, and a clean repeat replaces it.
            if ($WarmRetry -and -not $lap.TimedOut -and $lap.Parse -and $lap.Parse.TranslationsDuringSpots -gt 0) {
                Write-Host ("Warm retry: {0} translated {1} shaders during the spots; running the -Warm pre-steps once and repeating this lap." -f $label, $lap.Parse.TranslationsDuringSpots) -ForegroundColor Yellow
                Invoke-BenchWarm -Pre $warmPre
                $retryLabel = if ($Repeats -gt 1) { $label + ' (warm retry)' } else { 'warm retry' }
                $retry = Get-BenchLap -PlayArgs $playArgs -TimeoutMin $TimeoutMin -Index $i -Total $Repeats -Label $retryLabel
                if ($retry.TimedOut) {
                    # The attempt timed out even after the warm-up: still a timed-out lap (exit 5).
                    $lap.TimedOut = $true
                    Write-Host ("Warm retry: the repeated {0} timed out (exit code 5); the original lap stays." -f $label) -ForegroundColor Red
                }
                if ($retry.Parse) {
                    $retry.Code = Write-BenchSummary -Parse $retry.Parse -LapLabel $retryLabel
                }
                $retryClean = (-not $retry.TimedOut) -and $retry.Parse -and $retry.Parse.Spots.Count -gt 0 -and
                    $retry.Parse.TranslationsDuringSpots -eq 0 -and -not $retry.Parse.DeviceRemoved
                if ($retryClean) {
                    Write-Host ("Warm retry: the repeated lap translated 0 shaders during the spots; it replaces {0}." -f $label) -ForegroundColor Green
                    $lap = $retry
                } elseif ($retry.Parse -and $retry.Parse.Spots.Count -gt 0) {
                    Write-Host ("Warm retry: the repeated lap still translated {0} shaders during the spots; {1} stays excluded." -f $retry.Parse.TranslationsDuringSpots, $label) -ForegroundColor Yellow
                } else {
                    Write-Host ("Warm retry: the repeated lap produced no usable log; {0} stays excluded." -f $label) -ForegroundColor Yellow
                }
            }
            $laps.Add($lap)
        }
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

if (-not $Bookmark) {
    foreach ($lap in $laps) {
        Set-BenchExitCode $lap.Code
        if ($lap.TimedOut) { Set-BenchExitCode 5 }
    }
    if ($Repeats -gt 1) { Write-BenchAggregate -Laps $laps -Repeats $Repeats }
    foreach ($lap in $laps) {
        if ($lap.Parse) { Write-BenchReport -Parse $lap.Parse }
    }
}

exit $script:exitCode
