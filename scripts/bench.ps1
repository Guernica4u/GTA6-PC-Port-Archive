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

      In-world guard: the spot markers alone do not prove the spots were measured in the
      world - the pause/MAP menu can be measured just as easily (an incident lap measured
      it at 121 fps with 200-314 draws, where the world ran 41-49 fps and drew 2,150-10,300).
      A lap is rejected when every spot's draw count is menu-level (< 1,000 draws), or when
      the log shows the title was not focused for the spots and carries no draw counts to
      prove the world. Such a lap prints a loud warning, exits 6, and is left out of the
      -Repeats median and the -Compare delta (-Compare also exits 6). A focused=false alone
      does not reject a lap: most real world laps ran unfocused, so draw counts decide when
      they are present.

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
         markers and prints the per-spot summary table without launching the game. A log
         that was not taken in the world is flagged the same way and exits 6.

      4. Log comparison (-Compare <base.log> <other.log>):
         Parses two logs (the same parser as the summary), matches the spots by name and
         prints base / other / delta for avg fps, p95, p99 and 1%-low. A spot is marked
         when a lap translated shaders while the spots ran (or lost the device), since
         its numbers are then not comparable; a log that was not taken in the world is
         marked the same way and -Compare exits 6. No game is launched.

    Exit codes: 0 clean; 1 usage error; 2 no spots parsed; 3 shaders translated during
    the spots; 4 device removed; 5 a measured lap timed out; 6 the title was not in the
    world (a pause/MAP menu or other non-world screen was measured).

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
    # Check the in-world guard offline against a menu/pause log and a world log
    # (no game run; exits 0 when every check passes):
    scripts\bench.ps1 -SelfTest -Exe menu.log -Config world.log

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
    [switch]$SelfTest,
    [ValidateSet('diag', 'release')][string]$Build = 'diag',
    # Run this victory.exe instead of ..\target\<build>\victory.exe (play.ps1 -Victory).
    # Needed when the build has to live outside the source tree, or to compare two builds.
    [string]$Victory,
    [switch]$FrameGen,
    [switch]$DlssFrameGen,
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
    # Warming is the default: a bench that measures a cold configuration measures
    # compilation, not the game. -NoWarm skips both the throwaway warm-up lap and
    # the warm retry; -Warm still runs play.ps1's own -Shaders/-Warm pre-steps.
    [switch]$NoWarm,
    # Keep the title window in the foreground during the laps (a background title
    # throttles, and the layer logs focused=false). -NoFocus leaves the desktop as
    # it is, for a lap whose numbers do not depend on it.
    [switch]$NoFocus,
    # Leave the Windows power plan as it is (by default the laps run on High
    # performance and the previous plan is restored afterwards).
    # A storm of pipelines built during the spots means the lap measured the
    # driver's compiler; the layer's steady lazy re-creations (about 50-90 a
    # lap, mostly answered from the driver's cache) are not a storm. 0 refuses
    # any compile (the strictest reading).
    [int]$MaxPipelineCompiles = 200,
    [switch]$NoPowerPlan,
    [ValidateRange(1, 100)][int]$Repeats = 1,
    [double]$TimeoutMin = 20,
    [hashtable]$More = @{}
)

$ErrorActionPreference = 'Stop'
$script:exitCode = 0   # 0 clean, 2 no spots parsed, 3 shaders translated or pipelines built during spots, 4 device removed, 5 timed out, 6 not in the world
$script:autoWarm = -not $NoWarm
$script:doWarmRetry = (-not $NoWarm) -or [bool]$WarmRetry
$script:gpuAsked = $Gpu
$logsDir = Join-Path $env:LOCALAPPDATA 'ReVIctory\logs'
$defaultBookmarks = Join-Path $env:LOCALAPPDATA 'ReVIctory\bench_bookmarks.toml'
$playScript = Join-Path $PSScriptRoot 'play.ps1'

if ($TimeoutMin -le 0) {
    Write-Host "-TimeoutMin must be a positive number of minutes (fractional allowed)." -ForegroundColor Red
    exit 1
}

# Exit codes only ever grow: 6 (not in the world) > 5 (timed out) > 4 (device removed)
# > 3 (shaders translated during the spots) > 2 (no spots parsed) > 0.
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

# Was this lap measured in the world, or on the pause/MAP menu (or another screen)?
# Pure decision, so -SelfTest can check it without a log or a game run.
#
# The trap we hit: the bench's spot markers are written whatever the title shows, so a
# lap taken with the pause/MAP menu open measured 121 fps and 200-314 draws where the
# world ran 41-49 fps and drew 2,150-10,300. When every spot has draw samples, the
# draw counts decide: a menu lap drew far fewer primitives than a world view ever does.
#
# The log's focused=true/false state (the title window had the OS focus) is only a
# fallback: most real world laps in data\logs ran unfocused (the script's console had
# the focus) and still drew 7,100-8,000, so focused=false alone must not reject a lap.
# It decides only when the log carries no draw counts at all to prove the world.
function Test-BenchInWorld {
    param(
        [int]$Spots = 0,
        [int]$SpotsWithDraws = 0,
        [object]$MaxSpotDraws = $null,
        [int]$FocusFalseBeforeSpots = 0,
        [int]$FocusFalseDuringSpots = 0,
        [double]$MinWorldDraws = 1000
    )
    $reasons = [System.Collections.Generic.List[string]]::new()
    $menuDraws = ($Spots -gt 0 -and $SpotsWithDraws -eq $Spots -and $null -ne $MaxSpotDraws -and [double]$MaxSpotDraws -lt $MinWorldDraws)
    $worldDraws = ($SpotsWithDraws -gt 0 -and $null -ne $MaxSpotDraws -and [double]$MaxSpotDraws -ge $MinWorldDraws)
    $focusFalse = $FocusFalseBeforeSpots + $FocusFalseDuringSpots
    if ($menuDraws) {
        $reasons.Add(('every spot drew menu-level counts (highest spot average {0:N0} draws < {1:N0}; a world view draws thousands)' -f [double]$MaxSpotDraws, $MinWorldDraws))
    } elseif (-not $worldDraws -and $focusFalse -gt 0) {
        $reasons.Add(('the title was not focused before or while the spots were recorded ({0} focused=false line(s)) and the log has no draw counts that prove the world' -f $focusFalse))
    }
    [PSCustomObject]@{
        InWorld               = ($reasons.Count -eq 0)
        Reasons               = @($reasons)
        MenuDraws             = $menuDraws
        WorldDraws            = $worldDraws
        MaxSpotDraws          = $MaxSpotDraws
        MinWorldDraws         = $MinWorldDraws
        FocusFalseBeforeSpots = $FocusFalseBeforeSpots
        FocusFalseDuringSpots = $FocusFalseDuringSpots
    }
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
        # Pipeline compiles between the first spot start and the last spot end: a
        # lap that builds host pipelines while it is being measured is measuring
        # the driver's compiler, not the game (a new switch or build re-translates
        # every shader, and each new shader needs its pipelines made).
        PipelineCompilesDuringSpots = 0
        DeviceRemoved           = $false
        # In-world guard: the title's focused=... state and the spots' draw counts
        # tell a world lap from a pause/MAP-menu lap (see Test-BenchInWorld).
        TitleInWorld            = $true
        OutOfWorldReasons       = @()
        FocusFalseBeforeSpots   = 0
        FocusFalseDuringSpots   = 0
        MaxSpotDraws            = $null
        SpotsWithDraws          = 0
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
    $compileLines = [System.Collections.Generic.List[int]]::new()
    $focusFalseLines = [System.Collections.Generic.List[int]]::new()
    $deviceRemoved = $false

    foreach ($line in $lines) {
        $lineNo++
        if ($line -match 'shaders from the cache and translated so far.*misses=(\d+)') {
            $cacheSamples.Add([PSCustomObject]@{ Line = $lineNo; Misses = [int]$Matches[1] })
        }
        if ($line -match 'focused=false') { $focusFalseLines.Add($lineNo) }
        if ($line -match '\[pipe\].*host (mesh|pixel|compute) pipeline shaders=') { $compileLines.Add($lineNo) }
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
    # Pipeline compiles inside the same window: the driver's compiler running
    # under the spots is as incomparable as a shader translation (and is what a
    # cold configuration actually costs: thousands of pipelines, CPU pegged).
    $compilesDuringSpots = 0
    if ($null -ne $firstSpotLine -and $null -ne $lastSpotEndLine) {
        $compilesDuringSpots = @($compileLines | Where-Object { $_ -ge $firstSpotLine -and $_ -le $lastSpotEndLine }).Count
    }
    # In-world guard (Test-BenchInWorld): count the title's focused=false lines before
    # the first spot and inside the measured window, and the highest per-spot average
    # draw count, then let the pure decision say whether this was the world or a menu.
    $focusFalseBefore = @($focusFalseLines | Where-Object { $_ -lt $firstSpotLine }).Count
    $focusFalseDuring = @($focusFalseLines | Where-Object { $_ -ge $firstSpotLine -and $_ -le $lastSpotEndLine }).Count
    $spotsWithDraws = 0
    $maxSpotDraws = $null
    foreach ($s in $spots) {
        if ($s.Draws.Count -eq 0) { continue }
        $spotsWithDraws++
        $avgDraws = [double](($s.Draws | Measure-Object -Average).Average)
        if ($null -eq $maxSpotDraws -or $avgDraws -gt $maxSpotDraws) { $maxSpotDraws = $avgDraws }
    }
    $inWorld = Test-BenchInWorld -Spots $spots.Count -SpotsWithDraws $spotsWithDraws -MaxSpotDraws $maxSpotDraws -FocusFalseBeforeSpots $focusFalseBefore -FocusFalseDuringSpots $focusFalseDuring

    $result.Spots = @($spots)
    $result.DeviceRemoved = $deviceRemoved
    $result.TranslationsDuringSpots = $translationsDuringSpots
    $result.PipelineCompilesDuringSpots = $compilesDuringSpots
    $result.TitleInWorld = $inWorld.InWorld
    $result.OutOfWorldReasons = @($inWorld.Reasons)
    $result.FocusFalseBeforeSpots = $focusFalseBefore
    $result.FocusFalseDuringSpots = $focusFalseDuring
    $result.MaxSpotDraws = $maxSpotDraws
    $result.SpotsWithDraws = $spotsWithDraws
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

# The exit code a parsed lap stands for, without printing anything (the self-test asks
# it too): 2 no spots, 3 shaders translated during the spots, 4 device removed, 6 the
# title was not in the world, else 0.
function Get-BenchLapCode {
    param($Parse)
    if ($null -eq $Parse -or -not $Parse.Exists) { return 0 }
    if ($Parse.Spots.Count -eq 0) { return 2 }
    if (-not $Parse.TitleInWorld) { return 6 }
    if ($Parse.DeviceRemoved) { return 4 }
    if ($Parse.TranslationsDuringSpots -gt 0) { return 3 }
    if ($Parse.PipelineCompilesDuringSpots -gt $MaxPipelineCompiles) { return 3 }
    return 0
}

# The one-lap table. Returns the exit code this lap alone stands for (Get-BenchLapCode):
# 2 no spots, 3 shaders translated during the spots, 4 device removed, 6 the title was
# not in the world, else 0. The numbers are still printed for a rejected lap, but with a
# loud warning so they are not mistaken for a score.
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

    $code = Get-BenchLapCode -Parse $Parse
    if (-not $Parse.TitleInWorld) {
        Write-Host ""
        Write-Host "WARNING: this lap was not taken in the world - the pause/MAP menu (or another non-world screen) was measured, so these are not gameplay numbers (exit code 6)." -ForegroundColor Red
        foreach ($reason in $Parse.OutOfWorldReasons) { Write-Host ("WARNING: " + $reason) -ForegroundColor Red }
        Write-Host "A pause/MAP-menu lap renders at ~120 fps with a few hundred draws, where the world draws thousands; re-run and keep the title in the world through the spots." -ForegroundColor Yellow
    }
    if ($Parse.TranslationsDuringSpots -gt 0) {
        Write-Host ""
        Write-Host ("WARNING: {0} shaders were translated while the spots ran - this lap's numbers are not comparable. " -f $Parse.TranslationsDuringSpots) -ForegroundColor Yellow
        Write-Host "A new VICTORY_* switch (or a new build) changes the shader cache key; re-run, or pass -Warm." -ForegroundColor Yellow
    }
    if ($Parse.PipelineCompilesDuringSpots -gt $MaxPipelineCompiles) {
        Write-Host ""
        Write-Host ("WARNING: {0} host pipelines were compiled while the spots ran (limit {1}) - this lap measured the driver's compiler, not the game (exit code 3)." -f $Parse.PipelineCompilesDuringSpots, $MaxPipelineCompiles) -ForegroundColor Yellow
        Write-Host "The first lap of a new configuration always does this: the bench runs a throwaway warm-up lap for it (drop -NoWarm), then measures." -ForegroundColor Yellow
    }

    $summaryLabel = if (-not $LapLabel) { $null } elseif ($Parse.TitleInWorld) { $LapLabel } else { $LapLabel + ', NOT IN WORLD' }
    $title = if ($summaryLabel) { "Benchmark summary ($summaryLabel): " } else { "Benchmark summary: " }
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
        title_in_world            = $Parse.TitleInWorld
        out_of_world_reasons      = @($Parse.OutOfWorldReasons)
        translations_during_spots = $translationsDuringSpots
        exit_code                 = $script:exitCode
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
    $notInWorld = $false
    foreach ($side in @(
        [PSCustomObject]@{ Name = 'base'; Parse = $base }
        [PSCustomObject]@{ Name = 'other'; Parse = $other }
    )) {
        if (-not $side.Parse.TitleInWorld) {
            Write-Host ("WARNING: the {0} lap was not taken in the world - its numbers are not gameplay ({1})." -f $side.Name, (($side.Parse.OutOfWorldReasons) -join '; ')) -ForegroundColor Red
            $notInWorld = $true
        }
    }
    $markDirty = $dirty -or $base.DeviceRemoved -or $other.DeviceRemoved -or $notInWorld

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
        Write-Host "! = a lap translated shaders during the spots, lost the device or was not taken in the world: its numbers are not comparable." -ForegroundColor Yellow
    }
    Write-Host "Delta = other - base (positive is better for fps, worse for ms)." -ForegroundColor DarkGray
    if ($notInWorld) { return 6 }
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
    param([string]$PlayScript, [hashtable]$PlayArgs, [bool]$Focus = $true)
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
    if ($PlayArgs.ContainsKey('Victory') -and $PlayArgs['Victory']) { $invoke.Add('-Victory ' + (ConvertTo-BenchPsString ([string]$PlayArgs['Victory']))) }
    foreach ($name in @('FrameGen', 'DlssFrameGen')) {
        if ($PlayArgs.ContainsKey($name) -and $PlayArgs[$name]) { $invoke.Add('-' + $name) }
    }
    if ($PlayArgs.ContainsKey('More') -and $PlayArgs.More) {
        foreach ($k in ($PlayArgs.More.Keys | Sort-Object)) {
            $pairs += ((ConvertTo-BenchPsString $k) + ' = ' + (ConvertTo-BenchPsString ([string]$PlayArgs.More[$k])))
        }
    }
    $invoke.Add($(if ($pairs.Count -gt 0) { '-More @{ ' + ($pairs -join '; ') + ' }' } else { '-More @{}' }))
    $body = @(
        '# Temporary child script of scripts\bench.ps1: one measured lap (deleted after the lap).'
        '$ErrorActionPreference = ''Continue'''
    )
    if ($Focus) {
        # A title whose window is not in the foreground throttles and logs
        # focused=false, which is a measurement error, not a result. Bring it to
        # the front as soon as its window exists (best effort: Windows may refuse
        # a background process the foreground, and the lap then reports it).
        $body += @(
            '# Keep the title window in the foreground for this lap (bench.ps1 -NoFocus skips it).'
            '# The job reports what happened to a file the bench prints, so "did it focus?" is answered.'
            '$focusReport = Join-Path $env:TEMP ''revictory-bench-focus.txt'''
            'Remove-Item -LiteralPath $focusReport -ErrorAction SilentlyContinue'
            '$focusJob = Start-Job -ScriptBlock {'
            '    param($Report)'
            '    Add-Type -Namespace Bench -Name Focus -MemberDefinition ''[DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr hWnd); [DllImport("user32.dll")] public static extern bool ShowWindow(IntPtr hWnd, int nCmdShow); [DllImport("user32.dll")] public static extern bool IsIconic(IntPtr hWnd); [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow(); [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr hWnd, out uint pid); [DllImport("user32.dll")] public static extern bool AttachThreadInput(uint attach, uint attachTo, bool on); [DllImport("user32.dll")] public static extern void SwitchToThisWindow(IntPtr hWnd, bool alt); [DllImport("user32.dll")] public static extern void keybd_event(byte vk, byte scan, uint flags, System.UIntPtr extra); [DllImport("kernel32.dll")] public static extern uint GetCurrentThreadId();'''
            '    for ($i = 0; $i -lt 600; $i++) {'
            '        $p = Get-Process -Name victory,game_scarlett_master -ErrorAction SilentlyContinue |'
            '            Where-Object { $_.MainWindowHandle -ne 0 } | Select-Object -First 1'
            '        if ($p) {'
            '            $h = $p.MainWindowHandle'
            '            if ([Bench.Focus]::IsIconic($h)) { [void][Bench.Focus]::ShowWindow($h, 9) }'
            '            $method = "plain"'
            '            $fgPid = 0'
            '            $fg = [Bench.Focus]::GetForegroundWindow()'
            '            $fgThread = [Bench.Focus]::GetWindowThreadProcessId($fg, [ref]$fgPid)'
            '            $us = [Bench.Focus]::GetCurrentThreadId()'
            '            [void][Bench.Focus]::AttachThreadInput($us, $fgThread, $true)'
            '            [void][Bench.Focus]::SetForegroundWindow($h)'
            '            [void][Bench.Focus]::AttachThreadInput($us, $fgThread, $false)'
            '            Start-Sleep -Milliseconds 300'
            '            if ([Bench.Focus]::GetForegroundWindow() -ne $h) {'
            '                $method = "alt+attach"'
            '                [Bench.Focus]::keybd_event(0x12, 0, 0, [UIntPtr]::Zero)'
            '                [Bench.Focus]::keybd_event(0x12, 0, 2, [UIntPtr]::Zero)'
            '                [void][Bench.Focus]::SwitchToThisWindow($h, $true)'
            '                [void][Bench.Focus]::SetForegroundWindow($h)'
            '                Start-Sleep -Milliseconds 300'
            '            }'
            '            if ([Bench.Focus]::GetForegroundWindow() -ne $h) {'
            '                $method = "switch"'
            '                [Bench.Focus]::SwitchToThisWindow($h, $true)'
            '                Start-Sleep -Milliseconds 300'
            '            }'
            '            $now = [Bench.Focus]::GetForegroundWindow()'
            '            $state = if ($now -eq $h) { "foreground" } else { "refused" }'
            '            Set-Content -LiteralPath $Report -Value ("{0} ({1}) hwnd=0x{2:x} asked=0x{3:x}" -f $state, $method, $h, $now) -Encoding utf8'
            '            break'
            '        }'
            '        Start-Sleep -Milliseconds 250'
            '    }'
            '    if (-not (Test-Path -LiteralPath $Report)) { Set-Content -LiteralPath $Report -Value "no-window" -Encoding utf8 }'
            '} -ArgumentList $focusReport'
        )
    }
    $body += ($invoke -join ' ')
    $body += @(
        ''
        '# play.ps1 exits on its own usage errors; a normal lap ends with victory.exe''s code.'
        '# Either way the summary judges the lap from its log; the code is only a diagnostic.'
    )
    if ($Focus) {
        $body += @(
            'Stop-Job $focusJob -ErrorAction SilentlyContinue'
            'Remove-Job $focusJob -Force -ErrorAction SilentlyContinue'
        )
    }
    $body += 'exit $LASTEXITCODE'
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
    Set-Content -LiteralPath $child -Value (New-BenchChildScript -PlayScript $playScript -PlayArgs $PlayArgs -Focus (-not $NoFocus)) -Encoding utf8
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
    # Not play.ps1 -Shaders: translation happens inside a run for the settings it
    # is given (the warm-up lap does it), while -Shaders needs a configured title
    # path this bench does not own. Only the pipelines are made ahead here, from
    # what the runs so far drew (play.ps1 -Warm reads that book).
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
    # What the lap's focus job made of the title window (see New-BenchChildScript).
    $focus = $null
    if (-not $NoFocus) {
        $focusFile = Join-Path $env:TEMP 'revictory-bench-focus.txt'
        if (Test-Path -LiteralPath $focusFile) {
            $focus = (Get-Content -LiteralPath $focusFile -Raw).Trim()
            Remove-Item -LiteralPath $focusFile -ErrorAction SilentlyContinue
        }
    }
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
        Focus    = $focus
        Code     = 0
    }
    return $lap
}

# -Repeats: the per-lap values and the median across the laps that are comparable
# (a lap that translated shaders during the spots, lost the device or was not taken in
# the world is excluded).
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
        elseif (-not $lap.Parse.TitleInWorld) { $reason = 'the title was not in the world (pause/menu lap)' }
        elseif ($lap.Parse.TranslationsDuringSpots -gt 0) { $reason = ('translated {0} shaders during the spots' -f $lap.Parse.TranslationsDuringSpots) }
        elseif ($lap.Parse.PipelineCompilesDuringSpots -gt $MaxPipelineCompiles) { $reason = ('built {0} pipelines during the spots (limit {1})' -f $lap.Parse.PipelineCompilesDuringSpots, $MaxPipelineCompiles) }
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

# -SelfTest: offline unit-ish checks for the in-world guard (no game run). The pure
# decision gets menu-like and world-like inputs; pass the two real logs as
# `-SelfTest -Exe <menu.log> -Config <world.log>` to assert on captures too. The first
# positional log must be flagged as not in the world (exit code 6), the second must be
# clean. Exits 0 when every check passes, 1 otherwise.
if ($SelfTest) {
    $failures = [System.Collections.Generic.List[string]]::new()
    $assert = {
        param([string]$Name, [bool]$Pass, [string]$Detail = '')
        if ($Pass) {
            Write-Host ("PASS  " + $Name) -ForegroundColor Green
        } else {
            Write-Host ("FAIL  " + $Name + $(if ($Detail) { ' - ' + $Detail } else { '' })) -ForegroundColor Red
            $failures.Add($Name)
        }
    }

    # The incident shape: a pause/MAP-menu lap measured 121 fps and 200-314 draws.
    $menuLap = Test-BenchInWorld -Spots 3 -SpotsWithDraws 3 -MaxSpotDraws 313 -FocusFalseBeforeSpots 5
    & $assert 'menu-level draws reject the lap' (-not $menuLap.InWorld) ($menuLap.Reasons -join '; ')
    $worldLap = Test-BenchInWorld -Spots 3 -SpotsWithDraws 3 -MaxSpotDraws 3824
    & $assert 'world-level draws pass' $worldLap.InWorld ($worldLap.Reasons -join '; ')
    # Real world laps ran unfocused (focused=false) and still drew the world.
    $unfocusedWorld = Test-BenchInWorld -Spots 3 -SpotsWithDraws 3 -MaxSpotDraws 7100 -FocusFalseBeforeSpots 8 -FocusFalseDuringSpots 8
    & $assert 'focused=false with world draws is still a world lap' $unfocusedWorld.InWorld ($unfocusedWorld.Reasons -join '; ')
    # Without draw counts the focus state is the only evidence left.
    $unfocusedNoDraws = Test-BenchInWorld -Spots 3 -MaxSpotDraws $null -FocusFalseBeforeSpots 1
    & $assert 'focused=false without draw counts rejects the lap' (-not $unfocusedNoDraws.InWorld) ($unfocusedNoDraws.Reasons -join '; ')
    $unknown = Test-BenchInWorld -Spots 3
    & $assert 'a log with no focus or draw data does not reject the lap' $unknown.InWorld ($unknown.Reasons -join '; ')

    # Real captures: the first positional log must be the pause/menu one.
    foreach ($case in @(
        [PSCustomObject]@{ Path = $Exe; WantInWorld = $false; Label = 'menu/pause log is flagged' }
        [PSCustomObject]@{ Path = $Config; WantInWorld = $true; Label = 'world log is clean' }
    )) {
        if (-not $case.Path) { continue }
        $parse = Get-BenchSpots -Path $case.Path
        $code = Get-BenchLapCode -Parse $parse
        $draws = if ($null -ne $parse.MaxSpotDraws) { [Math]::Round([double]$parse.MaxSpotDraws) } else { '-' }
        $detail = 'title_in_world={0} exit={1} spots={2} max_spot_draws={3} reasons={4}' -f $parse.TitleInWorld, $code, $parse.Spots.Count, $draws, ($parse.OutOfWorldReasons -join '; ')
        $pass = $parse.Exists -and $parse.Spots.Count -gt 0 -and ($parse.TitleInWorld -eq $case.WantInWorld)
        if ($case.WantInWorld) { $pass = $pass -and ($code -ne 6) } else { $pass = $pass -and ($code -eq 6) }
        & $assert ($case.Label + ': ' + $case.Path) $pass $detail
    }

    if ($failures.Count -gt 0) {
        Write-Host ("Self-test failed: {0} check(s)." -f $failures.Count) -ForegroundColor Red
        exit 1
    }
    Write-Host 'Self-test passed.' -ForegroundColor Green
    exit 0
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
    # Record the pipelines each lap creates, so the warm-up lap's own set can be
    # made ahead by play.ps1 -Warm: without the book, -Warm only knows what some
    # earlier -Fast run drew and every lap compiles 60-80 pipelines of its own.
    if (-not $envOverrides.ContainsKey('VICTORY_PIPELINE_BOOK')) {
        $envOverrides['VICTORY_PIPELINE_BOOK'] = '1'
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
if ($Victory) { $playArgs['Victory'] = $Victory }
if ($FrameGen) { $playArgs['FrameGen'] = $true }
if ($DlssFrameGen) { $playArgs['DlssFrameGen'] = $true }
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
if ($Victory) { $warmPre['Victory'] = $Victory }
if ($FrameGen) { $warmPre['FrameGen'] = $true }
if ($DlssFrameGen) { $warmPre['DlssFrameGen'] = $true }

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
$prevPowerPlan = $null
try {
    # A power plan that parks cores or caps the clock moves the numbers more than
    # the code under test: select High performance for the laps and put the user's
    # plan back afterwards (-NoPowerPlan leaves it alone). Before the preflight,
    # so its power-plan warning has nothing to say.
    if (-not $NoPowerPlan -and -not $Bookmark) {
        $active = (& powercfg /getactivescheme 2>$null | Out-String)
        if ($active -match '([0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12})') {
            $prevPowerPlan = $Matches[1]
            if ($prevPowerPlan -ne '8c5e7fda-e8bf-4a96-9a85-a6e23a8c635c') {
                & powercfg /setactive SCHEME_MIN 2>$null | Out-Null
                Write-Host "Power plan: High performance for the laps (was $prevPowerPlan; restored afterwards)." -ForegroundColor Cyan
            }
        }
    }

    Invoke-BenchPreflight -Overrides $envOverrides -Warm:(($Warm -or $WarmRetry) -and -not $Bookmark)

    if ($Warm -and -not $Bookmark) {
        Invoke-BenchWarm -Pre $warmPre
    }

    # Warming on by default: one throwaway lap for this exact configuration, so
    # every measured lap starts with its shaders translated and the pipelines the
    # route asks for already made. Its numbers are never reported: a cold first
    # lap is the driver's compiler at 100 % CPU with the pipeline banner climbing,
    # which reads as a huge regression if it is mistaken for a measurement.
    if ($script:autoWarm -and -not $Bookmark) {
        Write-Host ""
        Write-Host "Warm-up: throwaway laps until one compiles nothing during its spots ..." -ForegroundColor Cyan
        $warmClean = $false
        for ($w = 1; $w -le 3; $w++) {
            $warmLap = Get-BenchLap -PlayArgs $playArgs -TimeoutMin $TimeoutMin -Index 0 -Total $Repeats -Label ("warm-up {0}" -f $w)
            if ($warmLap.TimedOut) {
                Write-Host ("Warm-up lap {0}: timed out; the measured laps follow and are flagged if they compile." -f $w) -ForegroundColor Yellow
                break
            }
            if (-not $warmLap.Parse -or $warmLap.Parse.Spots.Count -eq 0) {
                Write-Host ("Warm-up lap {0}: no usable log; the measured laps follow." -f $w) -ForegroundColor Yellow
                break
            }
            Write-Host ("Warm-up lap {0}: {1} shaders translated, {2} pipelines built during its spots." -f $w, $warmLap.Parse.TranslationsDuringSpots, $warmLap.Parse.PipelineCompilesDuringSpots) -ForegroundColor DarkGray
            if ($warmLap.Parse.TranslationsDuringSpots -eq 0 -and $warmLap.Parse.PipelineCompilesDuringSpots -le $MaxPipelineCompiles) {
                $warmClean = $true
                break
            }
            # The lap drew pipelines no earlier run had: make those from the book
            # it just wrote, then try again.
            Invoke-BenchWarm -Pre $warmPre
        }
        if (-not $warmClean) {
            Write-Host "Warm-up: still compiling after the warm-up laps; the measured laps are checked and refused (exit code 3) if they compile too." -ForegroundColor Yellow
        }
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
            if ($lap.Focus) {
                $colour = if ($lap.Focus -like 'foreground*') { 'Green' } else { 'Yellow' }
                Write-Host ("Window: {0}" -f $lap.Focus) -ForegroundColor $colour
            }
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
            if ($script:doWarmRetry -and -not $lap.TimedOut -and $lap.Parse -and ($lap.Parse.TranslationsDuringSpots -gt 0 -or $lap.Parse.PipelineCompilesDuringSpots -gt $MaxPipelineCompiles)) {
                Write-Host ("Warm retry: {0} translated {1} shaders and built {2} pipelines during the spots; running the warm pre-steps once and repeating this lap." -f $label, $lap.Parse.TranslationsDuringSpots, $lap.Parse.PipelineCompilesDuringSpots) -ForegroundColor Yellow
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
                    $retry.Parse.TitleInWorld -and $retry.Parse.TranslationsDuringSpots -eq 0 -and
                    $retry.Parse.PipelineCompilesDuringSpots -le $MaxPipelineCompiles -and -not $retry.Parse.DeviceRemoved
                if ($retryClean) {
                    Write-Host ("Warm retry: the repeated lap translated 0 shaders during the spots; it replaces {0}." -f $label) -ForegroundColor Green
                    $lap = $retry
                } elseif ($retry.Parse -and $retry.Parse.Spots.Count -gt 0 -and -not $retry.Parse.TitleInWorld) {
                    Write-Host ("Warm retry: the repeated lap was not taken in the world (pause/menu); {0} stays excluded." -f $label) -ForegroundColor Yellow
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
    if ($prevPowerPlan) {
        & powercfg /setactive $prevPowerPlan 2>$null | Out-Null
        Write-Host "Power plan: restored $prevPowerPlan." -ForegroundColor DarkGray
    }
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
