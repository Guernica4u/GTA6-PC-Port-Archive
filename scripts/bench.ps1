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

      A measured lap is only comparable if it did not translate shaders or make pipelines
      while it ran: a new VICTORY_* switch (or a new build) changes the shader cache key,
      so the first lap with it does that work during loading (black frames, compile stalls).
      The summary warns when shaders were translated while the spots were measured. Pass
      -Warm to translate every shader for these settings (play.ps1 -Shaders) and make the
      pipelines earlier runs drew with (play.ps1 -Warm) before the measured lap.

      Note: play.ps1 turns on -GpuOpt by default, which sets VICTORY_SHADER_OPT=255.
      Passing -More @{VICTORY_SHADER_OPT='...'} replaces that value entirely, so include
      the bits you want (255 + the pass) rather than the bare translator default.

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
    [hashtable]$More = @{}
)

$ErrorActionPreference = 'Stop'
$script:exitCode = 0   # 0 clean, 2 no spots parsed, 3 shaders translated during spots, 4 device removed
$script:gpuAsked = $Gpu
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
    $lineNo = 0
    $firstSpotLine = $null
    $lastSpotEndLine = $null
    $cacheSamples = [System.Collections.Generic.List[object]]::new()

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
            $script:exitCode = 4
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
        if ($script:exitCode -eq 0) { $script:exitCode = 2 }
        return
    }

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
    if ($translationsDuringSpots -gt 0) {
        if ($script:exitCode -eq 0) { $script:exitCode = 3 }
        Write-Host ""
        Write-Host ("WARNING: {0} shaders were translated while the spots ran - this lap's numbers are not comparable. " -f $translationsDuringSpots) -ForegroundColor Yellow
        Write-Host "A new VICTORY_* switch (or a new build) changes the shader cache key; re-run, or pass -Warm." -ForegroundColor Yellow
    }

    $avg = {
        param($list)
        if ($list.Count -eq 0) { return '-' }
        return ('{0:N1}' -f (($list | Measure-Object -Average).Average))
    }

    Write-Host ""
    Write-Host "Benchmark summary: $Path" -ForegroundColor Cyan
    $median = {
        param($list)
        if ($null -eq $list -or $list.Count -eq 0) { return '-' }
        $v = @($list | Sort-Object)
        $n = $v.Count
        $x = if ($n % 2 -eq 1) { $v[($n - 1) / 2] } else { ($v[$n / 2 - 1] + $v[$n / 2]) / 2.0 }
        return ('{0:N1}' -f $x)
    }
    $rows = foreach ($s in $spots) {
        [PSCustomObject]@{
            Spot        = $s.Spot
            Sec         = if ($null -ne $s.DurationS) { '{0:N1}' -f $s.DurationS } else { '-' }
            AvgFPS      = if ($null -ne $s.AvgFpsEnd) { '{0:N1}' -f $s.AvgFpsEnd } else { & $avg $s.Fps }
            FrameMs     = & $avg $s.FrameMs
            PrepMs      = & $avg $s.PrepMs
            ThinStallMs = & $avg $s.ThinStallMs
            WatchMs     = & $avg $s.WatchMs
            RefreshMs   = & $avg $s.RefreshMs
            Draws       = if ($s.Draws.Count -gt 0) { '{0:N0}' -f (($s.Draws | Measure-Object -Average).Average) } else { '-' }
            P95ms       = & $median ($s.Pacing | ForEach-Object { $_.p95 })
            P99ms       = & $median ($s.Pacing | ForEach-Object { $_.p99 })
            Low1Fps     = & $median ($s.Pacing | ForEach-Object { $_.low1 })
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
    Parse-BenchLog -Path $LogPath
    exit $script:exitCode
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

# -Warm: use play.ps1's own pre-steps so the measured lap does not translate shaders
# or make pipelines while loading (the first lap after a switch change would).
if ($Warm -and -not $Bookmark) {
    $pre = @{
        Exe   = $Exe
        Build = $Build
        More  = $envOverrides
    }
    if ($RayTracing) { $pre['RayTracing'] = $true }
    if ($Safe) { $pre['Safe'] = $true }
    if ($Nvidia) { $pre['Nvidia'] = $true }
    if ($NoNvidia) { $pre['NoNvidia'] = $true }
    Write-Host "Warm-up: translating every shader for these settings (play.ps1 -Shaders) ..." -ForegroundColor Cyan
    & $playScript @pre -Shaders
    Write-Host "Warm-up: making the pipelines earlier runs drew with (play.ps1 -Warm) ..." -ForegroundColor Cyan
    & $playScript @pre -Warm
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

exit $script:exitCode
