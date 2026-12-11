# Automatic A/B of one route and two settings sets, scored hygienically.
#
# Runs scripts\bench.ps1 (which launches the title and measures the route):
# first warm-up runs until no run is still building host pipelines, then the
# measured runs of A and B in alternating order, and prints the per-spot
# averages and their difference.
#
# Runs that are still building host pipelines are not measurements: their
# frames carry pipeline compile waits (the "which stage owns the hitch" of a
# route, not the cost of A or B). This script leaves such runs out of the
# table instead of averaging them in:
#
#   * warm-up runs before the measured ones, repeated until the log shows no
#     pipeline building (at least -WarmMinRuns of them, the first runs after
#     the start always being cold);
#   * a measured run whose log still shows a pipeline being built
#     (`pipe_making=...` above zero, a "pipeline compile wait stalled frame",
#     a "host pipeline took long to make", or more than -FreshPipelines host
#     pipelines "compiled fresh") is marked and left out of the averages, and
#     a warning says why;
#   * the decision is taken on the unrounded means: the table shows 2-3
#     decimals only after the difference has been computed from the full
#     values, so a 0.01 % difference is not rounded into a tie before it is
#     compared (Darner forge #855/#857);
#   * the run order is checked too: with one pair, or an odd number of pairs,
#     the arm that ran first cannot be told from the arm that is faster, and
#     a warning says so (the loops alternate A/B, B/A so even pair counts
#     balance the order).
#
#   scripts\ab.ps1 -Exe D:\Games\GTAVI\Game\game_scarlett_master.exe -Gpu 9070 `
#       -A @{VICTORY_SECTION_MB='64'} -B @{VICTORY_SECTION_MB='2'} -Runs 2
#
# No -Config: bench.ps1's own default route. The game's cache/data/log dirs can
# be kept in the tree (so runs work from a sandboxed shell):
#   -CacheDir D:\...\runs\bench-data\revictory\cache
#   -DataDir  D:\...\runs\bench-data\revictory\data
#   -LogDir   D:\...\runs\bench-data\revictory\logs
#
# -SelfTest runs the decision/warm-up checks on sample logs and rows only (no
# title, no route), and exits nonzero if one of them fails: the scorer's rules
# are tested without a benchmark run.
param(
    [string]$Exe,
    [string]$Config,
    [string]$Gpu,
    [ValidateSet('diag', 'release')][string]$Build = 'diag',
    [hashtable]$A = @{},
    [hashtable]$B = @{},
    [int]$Runs = 2,
    [int]$WarmTries = 4,
    [int]$WarmMinRuns = 1,
    [int]$FreshPipelines = 5,
    [double]$NoisePct = 0.5,
    [switch]$SelfTest,
    [switch]$ParseOnly,
    [string]$RequireEngagement,
    [ValidateSet('A', 'B')][string]$TreatmentArm = 'B',
    [ValidateRange(0, 100)][Nullable[double]]$MaxDrawDeltaPct,
    [string]$CacheDir,
    [string]$DataDir,
    [string]$LogDir,
    [string]$Tag = 'ab'
)
$ErrorActionPreference = 'Stop'

# ------------------------------------------------------------ scorer rules --
# These are pure functions over logs and rows: the run does the I/O, -SelfTest
# checks the rules against sample logs without launching anything.

# What a run's log says about pipelines: a run that made some is not a
# measurement of A or B. When BENCH_SPOT_START markers are present, transient
# hitch signs (pipe_making, compile waits, slow pipelines, screen waits) are
# scoped to the measured spot windows so boot/loading compiles do not falsely
# disqualify warm runs.
function Get-RunHealth([string]$Text) {
    $scoped = $Text
    if ($Text -match 'BENCH_SPOT_START') {
        $inSpot = $false
        $kept = [System.Collections.Generic.List[string]]::new()
        foreach ($line in ($Text -split "`r?`n")) {
            if ($line -match 'BENCH_SPOT_START') {
                $inSpot = $true
            }
            if ($inSpot) {
                $kept.Add($line)
            }
            if ($line -match 'BENCH_SPOT_END') {
                $inSpot = $false
            }
        }
        $scoped = $kept -join "`n"
    }
    $pipeMaking = 0
    foreach ($m in [regex]::Matches($scoped, '\b(?:pipe_making=(\d+)|pipe=(\d+) making)\b')) {
        $pipeMaking += [int]($m.Groups[1].Value + $m.Groups[2].Value)
    }
    $fresh = [regex]::Matches($Text, '(\d+) compiled fresh')
    [PSCustomObject]@{
        # -1: the log does not say (an older build; the other signs decide).
        Fresh         = if ($fresh.Count -gt 0) { [int]$fresh[$fresh.Count - 1].Groups[1].Value } else { -1 }
        PipeMaking    = $pipeMaking
        MeasuredFresh = ([regex]::Matches($scoped, 'BENCH_SPOT_END.*\bfresh_compiles=[1-9]\d*\b')).Count
        InvalidSpots  = ([regex]::Matches($Text, '\bBENCH_(?:SPOT_INVALID|ERROR)\b')).Count
        CompileWaits  = ([regex]::Matches($scoped, 'pipeline compile wait stalled frame')).Count
        SlowPipelines = ([regex]::Matches($scoped, 'host pipeline took long to make')).Count
        ScreenWaits   = ([regex]::Matches($scoped, 'a pass over the screen was waited for')).Count
    }
}

# Keep only complete windows. Engagement in the title menu or during settling
# cannot qualify a measured spot. A repeated spot name is ambiguous.
function Get-SpotEvidence([string]$Text, [regex]$Engagement) {
    $spots = @{}
    $seen = @{}
    $name = $null
    foreach ($line in ($Text -split "`r?`n")) {
        if ($line -match 'BENCH_SPOT_START.*?\bspot=(\S+)') {
            $name = $Matches[1].Trim('"')
            $engaged = $false
            $draws = [System.Collections.Generic.List[double]]::new()
            continue
        }
        if ($line -match 'BENCH_SPOT_END.*?\bspot=(\S+)') {
            $end = $Matches[1].Trim('"')
            if ($name -and $name -eq $end) {
                if ($seen.ContainsKey($name)) {
                    $spots.Remove($name)
                } else {
                    $seen[$name] = $true
                    $spots[$name] = [PSCustomObject]@{
                        Engaged = $engaged
                        P95Ms = if ($line -match '\bp95_ms=([0-9.]+)') { [double]$Matches[1] }
                        DrawSamples = $draws.Count
                        MeanDraws = if ($draws.Count) { ($draws | Measure-Object -Average).Average } else { $null }
                    }
                }
            }
            $name = $null
            continue
        }
        if (-not $name) { continue }
        if ($Engagement -and $Engagement.IsMatch($line)) { $engaged = $true }
        if ($line -match '\bfps\s*\|.*\bdraws=(\d+)') { $draws.Add([double]$Matches[1]) }
    }
    return $spots
}

function Test-SpotPair($A, $B, [string]$Treatment, [bool]$RequireActivity, [Nullable[double]]$DrawLimit) {
    $why = @()
    $drawDelta = $null
    if ($null -eq $A -or $null -eq $B) {
        $why += 'missing or ambiguous measured spot in one arm'
    } else {
        $candidate = if ($Treatment -eq 'A') { $A } else { $B }
        if ($RequireActivity -and -not $candidate.Engaged) {
            $why += "arm $Treatment had no matching engagement line in this spot"
        }
        if ($null -ne $DrawLimit) {
            if ($A.MeanDraws -le 0 -or $B.MeanDraws -le 0) {
                $why += 'missing positive draw samples in one arm'
            } else {
                $drawDelta = 100.0 * [math]::Abs($B.MeanDraws - $A.MeanDraws) / $A.MeanDraws
                if ($drawDelta -gt $DrawLimit) {
                    $why += ('draw counts differ by {0:F2}% (limit {1}%)' -f $drawDelta, $DrawLimit)
                }
            }
        }
    }
    [PSCustomObject]@{ Ok = ($why.Count -eq 0); Reason = ($why -join '; '); DrawDeltaPct = $drawDelta }
}

function Get-PairChecks($Results, [string]$Treatment, [bool]$RequireActivity, [Nullable[double]]$DrawLimit) {
    $runs = @($Results.A) + @($Results.B)
    foreach ($pair in ($runs | Group-Object Pair)) {
        $a = @($pair.Group | Where-Object Arm -eq 'A')
        $b = @($pair.Group | Where-Object Arm -eq 'B')
        if ([int]$pair.Name -lt 1 -or $a.Count -ne 1 -or $b.Count -ne 1 -or -not $a[0].Usable -or -not $b[0].Usable) {
            $reason = 'missing, ambiguous, or unusable run in one arm'
            $details = @($pair.Group | Where-Object Reason | ForEach-Object { "$($_.Arm): $($_.Reason)" })
            if ($details.Count) { $reason += ' (' + ($details -join '; ') + ')' }
            [PSCustomObject]@{ Pair = [int]$pair.Name; Spot = $null; Ok = $false; Reason = $reason }
            continue
        }
        $aSpots = @($a[0].Scorecard.spots | ForEach-Object spot)
        $bSpots = @($b[0].Scorecard.spots | ForEach-Object spot)
        $names = @(($aSpots + $bSpots) | Where-Object { $_ } | Sort-Object -Unique)
        if (-not $names.Count) {
            [PSCustomObject]@{ Pair = [int]$pair.Name; Spot = $null; Ok = $false; Reason = 'scorecards contain no spots' }
            continue
        }
        foreach ($name in $names) {
            $aLog = if (@($aSpots | Where-Object { $_ -eq $name }).Count -eq 1) { $a[0].Evidence[$name] }
            $bLog = if (@($bSpots | Where-Object { $_ -eq $name }).Count -eq 1) { $b[0].Evidence[$name] }
            $check = Test-SpotPair $aLog $bLog $Treatment $RequireActivity $DrawLimit
            [PSCustomObject]@{
                Pair = [int]$pair.Name
                Spot = $name
                Ok = $check.Ok
                Reason = $check.Reason
                DrawDeltaPct = $check.DrawDeltaPct
                A = $aLog
                B = $bLog
            }
        }
    }
}

# Whether a run's log is free of pipeline building, and why not when it is not.
function Test-RunMeasurable($Health, [int]$FreshLimit) {
    $freshOk = ($Health.Fresh -lt 0) -or ($Health.Fresh -le $FreshLimit)
    $why = @()
    if (-not $freshOk) { $why += "$($Health.Fresh) host pipelines compiled fresh (limit $FreshLimit)" }
    if ($Health.MeasuredFresh -gt 0) { $why += 'pipeline compiles during measured spots' }
    if ($Health.InvalidSpots -gt 0) { $why += 'benchmark reported an invalid spot or route error' }
    if ($Health.PipeMaking -gt 0) { $why += "pipe_making=$($Health.PipeMaking) in the log" }
    if ($Health.CompileWaits -gt 0) { $why += "$($Health.CompileWaits) pipeline compile wait(s)" }
    if ($Health.SlowPipelines -gt 0) { $why += "$($Health.SlowPipelines) slow host pipelines made" }
    if ($Health.ScreenWaits -gt 0) { $why += "$($Health.ScreenWaits) pass(es) over the screen waited for a pipeline" }
    [PSCustomObject]@{
        Ok     = ($why.Count -eq 0)
        Reason = ($why -join ', ')
    }
}

# The mean of `Field` over the usable runs, unrounded: the decision takes the
# full value, rounding is only for the table.
function Get-RunMean([object[]]$Runs, [string]$Field) {
    $values = @($Runs | Where-Object { $_.Usable -and $null -ne $_.Scorecard } | ForEach-Object { [double]$_.Scorecard.$Field })
    if ($values.Count -eq 0) { return $null }
    return ($values | Measure-Object -Average).Average
}

# The difference between two unrounded means: positive means B is better for
# fps, and is compared to the noise floor before anything is rounded.
function Get-Decision([double]$AMean, [double]$BMean, [double]$NoisePct) {
    if ($AMean -le 0) {
        return [PSCustomObject]@{ DeltaPct = $null; Verdict = 'no baseline' }
    }
    $delta = (($BMean - $AMean) / $AMean) * 100.0
    $verdict = if ([math]::Abs($delta) -lt $NoisePct) {
        "within the $NoisePct% noise floor: not separable"
    } elseif ($delta -gt 0) {
        'B is faster'
    } else {
        'B is slower'
    }
    [PSCustomObject]@{ DeltaPct = $delta; Verdict = $verdict }
}

# What the run order does not let the A/B difference say: a warning per
# confound. `$Runs` are objects with Arm (A/B), Pair (1-based pair number),
# First (ran before the other arm of its pair) and Usable.
function Get-OrderWarning([object[]]$Runs) {
    $warnings = @()
    $usable = @($Runs | Where-Object { $_.Usable })
    if ($usable.Count -eq 0) {
        return @('no usable runs: nothing to compare')
    }
    $pairs = @($Runs | ForEach-Object { $_.Pair } | Sort-Object -Unique).Count
    if ($pairs -le 1) {
        $warnings += 'only one pair of runs: the arm that ran first cannot be told apart from the arm that is faster'
    } elseif ($pairs % 2 -ne 0) {
        $warnings += "an odd number of pairs ($pairs): the order alternates per pair, and the last pair leaves one arm with one more first run"
    }
    foreach ($arm in @('A', 'B')) {
        $armRuns = @($Runs | Where-Object { $_.Arm -eq $arm })
        $armUsable = @($armRuns | Where-Object { $_.Usable })
        if ($armUsable.Count -eq 0) {
            $warnings += "arm ${arm}: no usable run left"
        } elseif ($armUsable.Count -lt $armRuns.Count) {
            $left = $armRuns.Count - $armUsable.Count
            $warnings += "arm ${arm}: $left of $($armRuns.Count) run(s) left out (pipeline building or no scorecard)"
        }
    }
    $aFirst = @($usable | Where-Object { $_.Arm -eq 'A' -and $_.First }).Count
    $bFirst = @($usable | Where-Object { $_.Arm -eq 'B' -and $_.First }).Count
    if ($aFirst -eq $bFirst + 1) {
        $warnings += 'A ran first one more time than B in the usable runs: part of the difference may be the order (later runs are warmer)'
    } elseif ($bFirst -eq $aFirst + 1) {
        $warnings += 'B ran first one more time than A in the usable runs: part of the difference may be the order (later runs are warmer)'
    }
    return $warnings
}

# --------------------------------------------------------------- -SelfTest --

function Add-SelfCheck([System.Collections.Generic.List[object]]$Checks, [string]$Name, [scriptblock]$Body) {
    try {
        $ok = [bool](& $Body)
        $Checks.Add([PSCustomObject]@{ Name = $Name; Ok = $ok; Error = $null })
    } catch {
        $Checks.Add([PSCustomObject]@{ Name = $Name; Ok = $false; Error = $_.Exception.Message })
    }
}

function Invoke-SelfTest {
    $checks = [System.Collections.Generic.List[object]]::new()
    $clean = @'
12.3 fps | 81.2ms (prep 4.1ms, gpu 30.2ms, present 1.0ms, idle 2.0ms) | draws=1200
host pipelines since the start, by where their code came from: 900 loaded from our library; 0; 4 created from the driver's cache; 2 compiled fresh
'@
    $warm = @'
stutter: frame=214.0ms (prep 9.1ms, gpu_wait 190.0ms, present 1.2ms) | draws=3 | pipe_making=12 | token=129
pipeline compile wait stalled frame
host pipeline took long to make (VICTORY_PIPELINE_SLOW_LOG_MS)
host pipelines since the start: 3 compiled fresh
'@
    $manyFresh = "host pipelines since the start, by where their code came from: 9 compiled fresh"

    Add-SelfCheck $checks 'spot engagement and draws exclude startup, stutters and unfinished windows' {
        $log = @"
MPMC_PUSH_SPIN queue_full=99
BENCH_SPOT_START spot=idle
52.0 fps | 19ms | draws=1000
stutter: frame=90ms | draws=7000
MPMC_PUSH_SPIN queue_full=0
BENCH_SPOT_END spot=idle
BENCH_SPOT_START spot=walk
MPMC_PUSH_SPIN queue_full=12
48.0 fps | 20ms | draws=2000
BENCH_SPOT_END spot=walk
BENCH_SPOT_START spot=incomplete
MPMC_PUSH_SPIN queue_full=12
"@
        $evidence = Get-SpotEvidence $log ([regex]'MPMC_PUSH_SPIN.*\bqueue_full=[1-9]\d*\b')
        $evidence.Count -eq 2 -and -not $evidence.idle.Engaged -and $evidence.idle.MeanDraws -eq 1000 -and
            $evidence.walk.Engaged -and $evidence.walk.DrawSamples -eq 1
    }
    Add-SelfCheck $checks 'duplicate completed spot names are ambiguous' {
        $spot = "BENCH_SPOT_START spot=idle`nBENCH_SPOT_END spot=idle"
        (Get-SpotEvidence "$spot`n$spot").Count -eq 0
    }
    Add-SelfCheck $checks 'only the requested arm can prove treatment engagement' {
        $off = [PSCustomObject]@{ Engaged = $false; MeanDraws = 1000 }
        $on = [PSCustomObject]@{ Engaged = $true; MeanDraws = 1050 }
        (Test-SpotPair $on $off A $true 10).Ok -and
            -not (Test-SpotPair $on $off B $true 10).Ok
    }
    Add-SelfCheck $checks 'draw tolerance rejects divergent or missing samples' {
        $a = [PSCustomObject]@{ MeanDraws = 1000 }
        $b = [PSCustomObject]@{ MeanDraws = 1100 }
        $missing = [PSCustomObject]@{ MeanDraws = $null }
        (Test-SpotPair $a $b B $false 10).Ok -and
            -not (Test-SpotPair $a $b B $false 9.9).Ok -and
            -not (Test-SpotPair $a $missing B $false 10).Ok
    }
    Add-SelfCheck $checks 'validation never borrows a control from another pair' {
        $spot = [PSCustomObject]@{ spot = 'idle' }
        $evidence = @{ idle = [PSCustomObject]@{ Engaged = $true; MeanDraws = 1000 } }
        $a = [PSCustomObject]@{ Pair = 1; Arm = 'A'; Usable = $true; Scorecard = @{ spots = @($spot) }; Evidence = $evidence }
        $b = [PSCustomObject]@{ Pair = 2; Arm = 'B'; Usable = $true; Scorecard = @{ spots = @($spot) }; Evidence = $evidence }
        $results = @{ A = @($a); B = @($b) }
        $leftOut = @(Get-PairChecks $results B $true 10)
        $b.Pair = 1
        $passed = @(Get-PairChecks $results B $true 10)
        $leftOut.Count -eq 2 -and @($leftOut | Where-Object Ok).Count -eq 0 -and
            $passed.Count -eq 1 -and $passed[0].Ok
    }
    Add-SelfCheck $checks 'frame-line pipe making, measured fresh compiles and invalid spots reject timing' {
        $frame = Get-RunHealth "BENCH_SPOT_START spot=idle`nfps | pipe=2 making`nBENCH_SPOT_END spot=idle"
        $fresh = Get-RunHealth "BENCH_SPOT_START spot=idle`nBENCH_SPOT_END spot=idle fresh_compiles=1"
        $invalid = Get-RunHealth 'BENCH_SPOT_INVALID spot=idle'
        $frame.PipeMaking -eq 2 -and -not (Test-RunMeasurable $fresh 5).Ok -and
            -not (Test-RunMeasurable $invalid 5).Ok
    }

    Add-SelfCheck $checks 'a clean run is measurable' {
        (Test-RunMeasurable (Get-RunHealth $clean) 5).Ok
    }
    Add-SelfCheck $checks 'a run with pipe_making is left out' {
        -not (Test-RunMeasurable (Get-RunHealth $warm) 5).Ok
    }
    Add-SelfCheck $checks 'the left-out reason names the pipelines' {
        $m = Test-RunMeasurable (Get-RunHealth $warm) 5
        (-not $m.Ok) -and ($m.Reason -match 'pipe_making=12') -and ($m.Reason -match 'pipeline compile wait')
    }
    Add-SelfCheck $checks 'a run over the fresh-pipeline limit is left out' {
        -not (Test-RunMeasurable (Get-RunHealth $manyFresh) 5).Ok
    }
    Add-SelfCheck $checks 'the last fresh count in the log is the run''s' {
        (Get-RunHealth '7 compiled fresh ... 2 compiled fresh').Fresh -eq 2
    }
    Add-SelfCheck $checks 'a log without fresh counts still decides on the other signs' {
        (Test-RunMeasurable (Get-RunHealth 'nothing about pipelines') 5).Ok
    }
    Add-SelfCheck $checks 'a run that only waited on the screen for a pipeline is left out' {
        $m = Test-RunMeasurable (Get-RunHealth 'a pass over the screen was waited for') 5
        -not $m.Ok
    }
    Add-SelfCheck $checks 'boot-time pipe_making before BENCH_SPOT_START does not disqualify a clean measured spot' {
        $bootOnly = @'
stutter: frame=120.0ms | pipe_making=12
BENCH_SPOT_START spot=cruise
50.0 fps | 20.0ms | draws=1200
BENCH_SPOT_END spot=cruise avg_fps=50.0
host pipelines since the start: 1 compiled fresh
'@
        $inSpot = @'
BENCH_SPOT_START spot=cruise
stutter: frame=120.0ms | pipe_making=3
BENCH_SPOT_END spot=cruise avg_fps=45.0
host pipelines since the start: 1 compiled fresh
'@
        (Test-RunMeasurable (Get-RunHealth $bootOnly) 5).Ok -and (-not (Test-RunMeasurable (Get-RunHealth $inSpot) 5).Ok)
    }
    Add-SelfCheck $checks 'the decision does not round the baseline' {
        # 59.996 rounded to a whole fps is 60, and 60 against 60.0 is a tie:
        # the unrounded baseline must still show B as faster (by 0.0067 %).
        $d = Get-Decision 59.996 60.0 0.5
        ($null -ne $d.DeltaPct) -and ($d.DeltaPct -gt 0) -and ([math]::Abs($d.DeltaPct - 0.006667) -lt 0.0001)
    }
    Add-SelfCheck $checks 'a difference under the noise floor is not separable' {
        (Get-Decision 100.0 100.2 0.5).Verdict -eq 'within the 0.5% noise floor: not separable'
    }
    Add-SelfCheck $checks 'a difference over the noise floor has a direction' {
        (Get-Decision 100.0 101.0 0.5).Verdict -eq 'B is faster' -and (Get-Decision 101.0 100.0 0.5).Verdict -eq 'B is slower'
    }
    Add-SelfCheck $checks 'the means are computed unrounded' {
        $runs = @(
            [PSCustomObject]@{ Usable = $true; Scorecard = [PSCustomObject]@{ fps = 59.9 } },
            [PSCustomObject]@{ Usable = $true; Scorecard = [PSCustomObject]@{ fps = 60.1 } },
            [PSCustomObject]@{ Usable = $false; Scorecard = [PSCustomObject]@{ fps = 100.0 } }
        )
        $mean = Get-RunMean $runs 'fps'
        ([math]::Abs($mean - 60.0) -lt 1e-12)
    }
    Add-SelfCheck $checks 'one pair warns that order cannot be told' {
        $runs = @(
            [PSCustomObject]@{ Arm = 'A'; Pair = 1; First = $true; Usable = $true },
            [PSCustomObject]@{ Arm = 'B'; Pair = 1; First = $false; Usable = $true }
        )
        @(Get-OrderWarning $runs) -contains 'only one pair of runs: the arm that ran first cannot be told apart from the arm that is faster'
    }
    Add-SelfCheck $checks 'two balanced pairs warn about nothing' {
        $runs = @(
            [PSCustomObject]@{ Arm = 'A'; Pair = 1; First = $true; Usable = $true },
            [PSCustomObject]@{ Arm = 'B'; Pair = 1; First = $false; Usable = $true },
            [PSCustomObject]@{ Arm = 'B'; Pair = 2; First = $true; Usable = $true },
            [PSCustomObject]@{ Arm = 'A'; Pair = 2; First = $false; Usable = $true }
        )
        @(Get-OrderWarning $runs).Count -eq 0
    }
    Add-SelfCheck $checks 'an odd pair count warns about the order' {
        $runs = @(
            [PSCustomObject]@{ Arm = 'A'; Pair = 1; First = $true; Usable = $true },
            [PSCustomObject]@{ Arm = 'B'; Pair = 1; First = $false; Usable = $true },
            [PSCustomObject]@{ Arm = 'A'; Pair = 2; First = $true; Usable = $true },
            [PSCustomObject]@{ Arm = 'B'; Pair = 2; First = $false; Usable = $true },
            [PSCustomObject]@{ Arm = 'A'; Pair = 3; First = $true; Usable = $true },
            [PSCustomObject]@{ Arm = 'B'; Pair = 3; First = $false; Usable = $true }
        )
        @(Get-OrderWarning $runs | Where-Object { $_ -match 'odd number of pairs' }).Count -eq 1
    }
    Add-SelfCheck $checks 'a left-out run is reported per arm' {
        $runs = @(
            [PSCustomObject]@{ Arm = 'A'; Pair = 1; First = $true; Usable = $true },
            [PSCustomObject]@{ Arm = 'B'; Pair = 1; First = $false; Usable = $true },
            [PSCustomObject]@{ Arm = 'A'; Pair = 2; First = $true; Usable = $false },
            [PSCustomObject]@{ Arm = 'B'; Pair = 2; First = $false; Usable = $true }
        )
        @(Get-OrderWarning $runs | Where-Object { $_ -match 'arm A: 1 of 2' }).Count -eq 1
    }

    $failed = 0
    foreach ($check in $checks) {
        if ($check.Ok) {
            Write-Host "PASS $($check.Name)" -ForegroundColor Green
        } else {
            $failed++
            $detail = if ($check.Error) { " ($($check.Error))" } else { '' }
            Write-Host "FAIL $($check.Name)$detail" -ForegroundColor Red
        }
    }
    Write-Host "SelfTest: $($checks.Count) checks, $failed failed"
    return $failed
}

if ($SelfTest) {
    exit (Invoke-SelfTest)
}
if (-not $ParseOnly -and -not $Exe) {
    throw '-Exe <path to game_scarlett_master.exe> is required (or pass -SelfTest / -ParseOnly).'
}

# ------------------------------------------------------------------- the run --

$repo = Split-Path $PSScriptRoot -Parent
$outDir = Join-Path $repo "runs\$Tag"
New-Item -ItemType Directory -Force -Path $outDir | Out-Null
$bench = Join-Path $PSScriptRoot 'bench.ps1'
$engagement = if ($RequireEngagement) { [regex]::new($RequireEngagement, [Text.RegularExpressions.RegexOptions]::CultureInvariant, [TimeSpan]::FromSeconds(1)) }
$validateSpots = $null -ne $engagement -or $null -ne $MaxDrawDeltaPct
$common = @{}
if ($validateSpots -and -not $ParseOnly) {
    if (-not $LogDir) { $LogDir = Join-Path $outDir 'logs' }
    New-Item -ItemType Directory -Force -Path $LogDir | Out-Null
    $LogDir = (Resolve-Path -LiteralPath $LogDir).Path
    $common['RUST_LOG'] = 'info'
}
if ($CacheDir) { $common['VICTORY_CACHE_DIR'] = $CacheDir }
if ($DataDir) { $common['VICTORY_DATA_DIR'] = $DataDir }
if ($LogDir) { $common['VICTORY_LOG_FILE'] = Join-Path $LogDir 'play-ab.log' }

function Invoke-Bench([hashtable]$more, [string]$name) {
    $all = @{}
    foreach ($k in $common.Keys) { $all[$k] = $common[$k] }
    foreach ($k in $more.Keys) { $all[$k] = $more[$k] }
    $logFile = if ($LogDir) { Join-Path $LogDir "play-ab-$name.log" } else { $null }
    if ($logFile) {
        if ($validateSpots -and (Test-Path -LiteralPath $logFile)) {
            throw "Log already exists: $logFile. Use a new -Tag or -LogDir."
        }
        $all['VICTORY_LOG_FILE'] = $logFile
    }
    $out = Join-Path $outDir "$name.txt"
    $params = @{ Exe = $Exe; Build = $Build; Report = $true; More = $all }
    if ($Config) { $params['Config'] = $Config }
    if ($Gpu) { $params['Gpu'] = $Gpu }
    & $bench @params *>&1 | Tee-Object -FilePath $out | Out-Host
    $text = Get-Content -Raw -LiteralPath $out
    $log = $null
    $score = $null
    if ($logFile -and (Test-Path -LiteralPath $logFile)) {
        # The bench's own post-run parse looks in LOCALAPPDATA; with -LogDir the
        # log is elsewhere, so parse the log we named here and take its scorecard.
        $log = $logFile
        $parse = & $bench -LogPath $log -Report *>&1 | Tee-Object -FilePath (Join-Path $outDir "$name-parse.txt")
        $parseText = ($parse | Out-String)
        if ($parseText -match 'Scorecard:\s*(.+\.json)') { $score = $Matches[1].Trim() }
    } elseif ($text -match 'Scorecard:\s*(.+\.json)') {
        $score = $Matches[1].Trim()
        if ($text -match 'Benchmark summary:\s*(.+\.log)') { $log = $Matches[1].Trim() }
    }
    $logText = if ($log -and (Test-Path -LiteralPath $log)) { Get-Content -Raw -LiteralPath $log } else { '' }
    $health = Get-RunHealth $logText
    $json = if ($score -and (Test-Path -LiteralPath $score)) { Get-Content -Raw -LiteralPath $score | ConvertFrom-Json } else { $null }
    if ($json) { $json | ConvertTo-Json -Depth 8 | Set-Content -LiteralPath (Join-Path $outDir "$name.scorecard.json") }
    $evidence = if ($validateSpots) { Get-SpotEvidence $logText $engagement }
    [PSCustomObject]@{ Name = $name; Fresh = $health.Fresh; Health = $health; Log = $log; Scorecard = $json; Evidence = $evidence }
}

$results = @{}
foreach ($arm in @('A', 'B')) {
    $results[$arm] = [System.Collections.Generic.List[object]]::new()
}

if (-not $ParseOnly) {
    # Warm up: the first runs of a route make its pipelines; measure only once
    # the logs show no pipeline building, and never before -WarmMinRuns runs
    # (the first runs after the start are cold whatever the log says).
    $warm = $null
    $settled = $false
    for ($i = 1; $i -le $WarmTries; $i++) {
        $before = if ($warm) { $warm.Fresh } else { '?' }
        Write-Host "Warm-up run $i/$WarmTries (fresh pipelines before it: $before)" -ForegroundColor Cyan
        $warm = Invoke-Bench @{} "warm$i"
        $measure = Test-RunMeasurable $warm.Health $FreshPipelines
        Write-Host "  fresh: $($warm.Fresh) | pipe_making: $($warm.Health.PipeMaking), compile waits: $($warm.Health.CompileWaits), slow pipelines: $($warm.Health.SlowPipelines)"
        if ($i -ge $WarmMinRuns -and $measure.Ok) {
            $settled = $true
            break
        }
    }
    if ($WarmTries -gt 0 -and -not $settled) {
        Write-Host "Warm-up did not settle after $WarmTries runs; measured runs still building pipelines are left out of the table (raise -WarmTries or -FreshPipelines)" -ForegroundColor Yellow
    }

    for ($i = 0; $i -lt $Runs; $i++) {
        $order = if ($i % 2 -eq 0) { @('A', 'B') } else { @('B', 'A') }
        foreach ($arm in $order) {
            $more = if ($arm -eq 'A') { $A } else { $B }
            Write-Host "Measured run $($i + 1)/$Runs, arm $arm" -ForegroundColor Cyan
            $r = Invoke-Bench $more "run$($i + 1)-$arm"
            $measure = Test-RunMeasurable $r.Health $FreshPipelines
            $r | Add-Member -NotePropertyName Arm -NotePropertyValue $arm
            $r | Add-Member -NotePropertyName Pair -NotePropertyValue ($i + 1)
            $r | Add-Member -NotePropertyName First -NotePropertyValue ($arm -eq $order[0])
            $r | Add-Member -NotePropertyName Usable -NotePropertyValue ($measure.Ok -and $null -ne $r.Scorecard)
            $r | Add-Member -NotePropertyName Reason -NotePropertyValue $(if (-not $measure.Ok) { $measure.Reason } elseif (-not $r.Scorecard) { 'no scorecard' })
            if (-not $r.Usable) {
                $why = if (-not $measure.Ok) { $measure.Reason } else { 'no scorecard' }
                Write-Host "  left out of the table: $why" -ForegroundColor Yellow
            } else {
                Write-Host "  usable"
            }
            $results[$arm].Add($r)
        }
    }
} else {
    # Re-run only the table from the scorecards a previous run left here.
    foreach ($arm in @('A', 'B')) {
        foreach ($file in Get-ChildItem $outDir -Filter "run*-$arm.scorecard.json" | Sort-Object Name) {
            $json = Get-Content -Raw -LiteralPath $file.FullName | ConvertFrom-Json
            # The scorecard names the log it was made from: a ParseOnly table can
            # still leave pipeline-building runs out.
            $log = if ($json.log) { [string]$json.log } else { $null }
            $logText = if ($log -and (Test-Path -LiteralPath $log)) { Get-Content -Raw -LiteralPath $log } else { '' }
            $health = Get-RunHealth $logText
            $measure = Test-RunMeasurable $health $FreshPipelines
            $name = $file.BaseName -replace '\.scorecard$', ''
            $pair = if ($name -match '^run(\d+)-[AB]$') { [int]$Matches[1] } else { 0 }
            $results[$arm].Add([PSCustomObject]@{
                Name      = $name
                Fresh     = $health.Fresh
                Health    = $health
                Evidence  = if ($validateSpots) { Get-SpotEvidence $logText $engagement }
                Log       = $log
                Scorecard = $json
                Arm       = $arm
                Pair      = $pair
                First     = $pair -gt 0 -and (($pair % 2 -eq 1 -and $arm -eq 'A') -or ($pair % 2 -eq 0 -and $arm -eq 'B'))
                Usable    = $measure.Ok
                Reason    = $measure.Reason
            })
            if (-not $measure.Ok) {
                Write-Host "  left out of the table: $name ($($measure.Reason))" -ForegroundColor Yellow
            }
        }
    }
}

$validatedSpots = @{}
if ($validateSpots) {
    $checks = @(Get-PairChecks $results $TreatmentArm ([bool]$engagement) $MaxDrawDeltaPct)
    $checksPath = Join-Path $outDir 'spot-validation.json'
    ConvertTo-Json -InputObject ([PSCustomObject]@{
        TreatmentArm = $TreatmentArm
        RequireEngagement = $RequireEngagement
        MaxDrawDeltaPct = $MaxDrawDeltaPct
        Checks = $checks
    }) -Depth 6 | Set-Content -LiteralPath $checksPath
    foreach ($check in $checks) {
        if ($check.Ok) {
            $validatedSpots["$($check.Pair)/$($check.Spot)"] = $true
        } else {
            Write-Host "Excluded pair $($check.Pair) $($check.Spot): $($check.Reason)" -ForegroundColor Yellow
        }
    }
    if ($validatedSpots.Count -eq 0) { Write-Host 'No spot pairs passed validation.' -ForegroundColor Yellow }
    Write-Host "Spot validation: $checksPath"
}

# Per spot: the mean fps and frame-time p95 of the usable runs of each arm,
# unrounded; the table rounds only for display.
$agg = @{ A = @{}; B = @{} }
foreach ($arm in @('A', 'B')) {
    foreach ($r in $results[$arm]) {
        if (-not $r.Usable -or -not $r.Scorecard) { continue }
        foreach ($spot in $r.Scorecard.spots) {
            $key = [string]$spot.spot
            if ($validateSpots -and -not $validatedSpots.ContainsKey("$($r.Pair)/$key")) { continue }
            if (-not $agg[$arm].ContainsKey($key)) {
                $agg[$arm][$key] = [PSCustomObject]@{
                    Fps = [System.Collections.Generic.List[double]]::new()
                    P95 = [System.Collections.Generic.List[double]]::new()
                }
            }
            $fpsVal = if ($null -ne $spot.avg_fps) { [double]$spot.avg_fps } else { [double]$spot.fps.avg }
            $agg[$arm][$key].Fps.Add($fpsVal)
            $p95 = $spot.p95_ms
            if ($null -eq $p95 -and $validateSpots) { $p95 = $r.Evidence[$key].P95Ms }
            if ($null -eq $p95) { $p95 = $spot.frame_ms.p95 }
            if ($null -ne $p95) { $agg[$arm][$key].P95.Add([double]$p95) }
        }
    }
}

$rows = @()
$raw = @()
foreach ($spot in ($agg['A'].Keys | Sort-Object)) {
    $aFps = ($agg['A'][$spot].Fps | Measure-Object -Average).Average
    $aP95 = ($agg['A'][$spot].P95 | Measure-Object -Average).Average
    $hasB = $agg['B'].ContainsKey($spot)
    $bFps = if ($hasB) { ($agg['B'][$spot].Fps | Measure-Object -Average).Average } else { $null }
    $bP95 = if ($hasB) { ($agg['B'][$spot].P95 | Measure-Object -Average).Average } else { $null }
    $d = if ($hasB) { Get-Decision $aFps $bFps $NoisePct } else { $null }
    $rows += [PSCustomObject]@{
        Spot     = $spot
        'A fps'  = [math]::Round($aFps, 2)
        'B fps'  = if ($hasB) { [math]::Round($bFps, 2) } else { '-' }
        'B-A %'  = if ($d) { '{0:+0.000;-0.000;0.000}' -f $d.DeltaPct } else { '-' }
        'A p95'  = if ($null -ne $aP95) { [math]::Round($aP95, 1) } else { '-' }
        'B p95'  = if ($null -ne $bP95) { [math]::Round($bP95, 1) } else { '-' }
        'runs A' = $results['A'].Count
        'runs B' = $results['B'].Count
        'used A' = $agg['A'][$spot].Fps.Count
        'used B' = if ($hasB) { $agg['B'][$spot].Fps.Count } else { 0 }
    }
    if ($d) { $raw += [PSCustomObject]@{ Spot = $spot; A = $aFps; B = $bFps; DeltaPct = $d.DeltaPct; Verdict = $d.Verdict } }
}
$rows | Format-Table -AutoSize

# The means and the difference at full precision: the table's decimals are
# display only, these are what the verdict was made from.
foreach ($r in $raw) {
    Write-Host ("raw {0}: A={1:F4} fps, B={2:F4} fps, B-A={3:+0.0000;-0.0000;0.0000} % -> {4}" -f $r.Spot, $r.A, $r.B, $r.DeltaPct, $r.Verdict)
}

$allRuns = @($results.A) + @($results.B)
$orderWarnings = if ($validateSpots) {
    foreach ($row in $raw) {
        $spotRuns = @($allRuns | Where-Object { $validatedSpots.ContainsKey("$($_.Pair)/$($row.Spot)") })
        Get-OrderWarning $spotRuns | ForEach-Object { "$($row.Spot): $_" }
    }
} else {
    Get-OrderWarning $allRuns
}
if ($orderWarnings.Count -gt 0) {
    Write-Host 'Run order / exclusions:' -ForegroundColor Yellow
    foreach ($w in $orderWarnings) { Write-Host "  $w" -ForegroundColor Yellow }
}

$failed = @(@($results['A']) + @($results['B']) | Where-Object { -not $_.Scorecard })
if ($failed.Count -gt 0) { Write-Host "Some runs produced no scorecard; see $outDir" -ForegroundColor Yellow }
Write-Host "Scorecards and logs: $outDir"
if ($validateSpots -and $raw.Count -eq 0) { exit 1 }
